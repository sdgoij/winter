//! The host half: accept viewers, assign names, and drive the stream.
//!
//! The host never parses a terminal. It stamps output with a sequence, asks the
//! frame loop for a keyframe at the current sequence, sends that keyframe, then
//! continues with the live tail. The caller owns the `Control` and produces the
//! keyframe at a parser boundary (ADR 094).

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::EndpointId;
use iroh::endpoint::{Connection, Endpoint, SendStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::protocol::{self, ClientMessage, Person, Role, ServerMessage};
use crate::ticket::Ticket;
use crate::{Error, Reach};

/// Something the host did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A viewer was accepted and needs a keyframe before its stream can start.
    Join {
        /// What [`Host::serve_keyframe`] or [`Host::refuse_join`] names.
        id: JoinId,
        /// The canonical name the host assigned.
        name: String,
        /// The authenticated endpoint's stable, full display key.
        endpoint: String,
        /// The sequence the keyframe must describe.
        at_seq: u64,
    },
    /// A viewer left.
    Left { name: String },
    /// The accept loop failed.
    Failed(String),
}

/// A pending viewer's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JoinId(u64);

struct Viewer {
    id: u64,
    name: String,
    endpoint: EndpointId,
    role: Role,
    connection: Connection,
    control: mpsc::UnboundedSender<ServerMessage>,
    output: mpsc::UnboundedSender<Vec<u8>>,
    /// Whether the keyframe has been served; before that, output is buffered.
    ready: bool,
    pending: VecDeque<Vec<u8>>,
    budget: InputBudget,
}

struct State {
    host: Person,
    token: [u8; 16],
    cols: u16,
    rows: u16,
    viewers: Vec<Viewer>,
    /// Endpoint identities refused for this host session only.
    bans: HashSet<EndpointId>,
    next_id: u64,
    seq: u64,
    /// Bytes a driver sent, for the tee to flush into the pty on the frame loop.
    input: Arc<Mutex<VecDeque<Vec<u8>>>>,
}

/// A rolling input budget, so one driver cannot flood the pty.
struct InputBudget {
    window: Instant,
    bytes: usize,
}

impl InputBudget {
    fn new() -> Self {
        Self {
            window: Instant::now(),
            bytes: 0,
        }
    }

    fn allows(&mut self, length: usize) -> bool {
        let now = Instant::now();
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            self.window = now;
            self.bytes = 0;
        }
        if self.bytes.saturating_add(length) > protocol::MAX_INPUT_BYTES_PER_SEC {
            return false;
        }
        self.bytes += length;
        true
    }
}

impl State {
    fn roster(&self) -> Vec<Person> {
        let mut people = Vec::with_capacity(self.viewers.len() + 1);
        people.push(self.host.clone());
        people.extend(self.viewers.iter().map(|viewer| Person {
            name: viewer.name.clone(),
            role: viewer.role,
            endpoint: viewer.endpoint.to_string(),
        }));
        people
    }

    fn taken_names(&self) -> Vec<String> {
        let mut names = Vec::with_capacity(self.viewers.len() + 1);
        names.push(self.host.name.clone());
        names.extend(self.viewers.iter().map(|viewer| viewer.name.clone()));
        names
    }
}

/// A session that viewers can attach to.
pub struct Host {
    endpoint: Endpoint,
    ticket: Ticket,
    state: Arc<Mutex<State>>,
    events: mpsc::UnboundedReceiver<Event>,
    event_sender: mpsc::UnboundedSender<Event>,
    accept: JoinHandle<()>,
}

impl Host {
    /// Binds on `reach` and starts accepting viewers.
    pub async fn start_on(reach: Reach, name: &str, columns: u16, rows: u16) -> Result<Host, Error> {
        Self::start_on_with(reach, name, columns, rows, Arc::new(Mutex::new(VecDeque::new()))).await
    }

    /// Binds on `reach`, sharing `input` with the tee that feeds it.
    pub async fn start_on_with(
        reach: Reach,
        name: &str,
        columns: u16,
        rows: u16,
        input: Arc<Mutex<VecDeque<Vec<u8>>>>,
    ) -> Result<Host, Error> {
        let endpoint = crate::node::bind(reach).await?;
        let ticket = Ticket::new(endpoint.addr());
        let host = Person {
            name: protocol::sanitize_name(name),
            role: Role::Host,
            endpoint: endpoint.id().to_string(),
        };
        let state = Arc::new(Mutex::new(State {
            host,
            token: ticket.token(),
            cols: columns.max(1),
            rows: rows.max(1),
            viewers: Vec::new(),
            bans: HashSet::new(),
            next_id: 1,
            seq: 0,
            input,
        }));

        let (sender, events) = mpsc::unbounded_channel();
        let accept = tokio::spawn(accept_loop(endpoint.clone(), state.clone(), sender.clone()));

        Ok(Host {
            endpoint,
            ticket,
            state,
            events,
            event_sender: sender,
            accept,
        })
    }

    /// Binds on the WAN and starts accepting viewers.
    pub async fn start(name: &str, columns: u16, rows: u16) -> Result<Host, Error> {
        Self::start_on(Reach::Wan, name, columns, rows).await
    }

    /// The copy-pasteable ticket a viewer joins with.
    pub fn ticket(&self) -> String {
        self.ticket.encode()
    }

    /// The host's canonical name.
    pub fn name(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .host
            .name
            .clone()
    }

    /// The roster as it stands.
    pub fn roster(&self) -> Vec<Person> {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).roster()
    }

    /// The shared size in cells.
    pub fn size(&self) -> (u16, u16) {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        (state.cols, state.rows)
    }

    /// Waits for the next thing the host did.
    pub async fn next_event(&mut self) -> Option<Event> {
        self.events.recv().await
    }

    /// Publishes output to every attached viewer.
    ///
    /// A viewer still waiting for its keyframe has the chunk buffered and gets
    /// it after the keyframe; the buffered chunks are the tail that arrived
    /// while the frame loop was taking the keyframe.
    pub fn publish(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.seq += 1;
        for viewer in &mut state.viewers {
            for chunk in bytes.chunks(protocol::MAX_OUTPUT_CHUNK) {
                let chunk = chunk.to_vec();
                if viewer.ready {
                    let _ = viewer.output.send(chunk);
                } else {
                    viewer.pending.push_back(chunk);
                }
            }
        }
    }

    /// Sends the keyframe a joining viewer is waiting for, then its live tail.
    ///
    /// The keyframe must describe the terminal as of this call, not as of the
    /// join: the frame loop drains the pty first, so every chunk published
    /// while the viewer was pending is already in the keyframe. Those chunks
    /// are dropped, and only what is published after this call is streamed.
    /// This call and [`publish`](Self::publish) share one command channel, so
    /// the order the frame loop sends them is the viewer's cut.
    pub fn serve_keyframe(&self, join: JoinId, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > protocol::MAX_KEYFRAME {
            return Err(Error::KeyframeTooLarge);
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(viewer) = state.viewers.iter_mut().find(|viewer| viewer.id == join.0) else {
            return Err(Error::Closed);
        };
        for chunk in bytes.chunks(protocol::MAX_OUTPUT_CHUNK) {
            let _ = viewer.output.send(chunk.to_vec());
        }
        // Already applied by the keyframe; replaying it would duplicate output.
        viewer.pending.clear();
        viewer.ready = true;
        Ok(())
    }

    /// Refuses a pending viewer, with a reason it can show.
    pub fn refuse_join(&self, join: JoinId, reason: &str) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(index) = state.viewers.iter().position(|viewer| viewer.id == join.0) else {
            return;
        };
        let viewer = state.viewers.remove(index);
        let _ = viewer.control.send(ServerMessage::Error {
            message: reason.to_string(),
        });
        let roster = state.roster();
        for other in &state.viewers {
            let _ = other.control.send(ServerMessage::Roster { people: roster.clone() });
        }
    }

    /// Kicks the viewer with the authenticated endpoint key.
    ///
    /// The viewer receives `Bye`; a dedicated task lets the peer read it before
    /// closing the connection, and the connection handler aborts the other tasks.
    pub fn kick(&self, endpoint: &str) -> bool {
        let Ok(endpoint) = endpoint.parse::<EndpointId>() else {
            return false;
        };
        self.kick_id(endpoint)
    }

    /// Bans the authenticated endpoint for this host session and kicks its
    /// current viewer, if one is attached.
    pub fn ban(&self, endpoint: &str) -> bool {
        let Ok(endpoint) = endpoint.parse::<EndpointId>() else {
            return false;
        };
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .bans
            .insert(endpoint);
        self.kick_id(endpoint);
        true
    }

    fn kick_id(&self, endpoint: EndpointId) -> bool {
        let viewer = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let Some(index) = state.viewers.iter().position(|viewer| viewer.endpoint == endpoint) else {
                return false;
            };
            let viewer = state.viewers.remove(index);
            let roster = state.roster();
            for other in &state.viewers {
                let _ = other.control.send(ServerMessage::Roster { people: roster.clone() });
            }
            viewer
        };
        let _ = self.event_sender.send(Event::Left {
            name: viewer.name.clone(),
        });
        let connection = viewer.connection.clone();
        tokio::spawn(async move {
            let _ = send_control(
                &connection,
                &ServerMessage::Bye {
                    reason: "kicked by the host".to_string(),
                },
            )
            .await;
            let _ = tokio::time::timeout(Duration::from_secs(2), connection.closed()).await;
            connection.close(0u8.into(), b"kicked by the host");
        });
        true
    }

    /// Grants or revokes the driver role, returning whether `name` is attached.
    ///
    /// At most one viewer drives; granting it takes the role from whoever held
    /// it. A viewer is read-only until this is called.
    pub fn set_role(&self, name: &str, role: Role) -> bool {
        self.set_role_matching(|viewer| viewer.name == name, role)
    }

    /// Grants or revokes the driver role for the authenticated endpoint key.
    pub fn set_role_endpoint(&self, endpoint: &str, role: Role) -> bool {
        let Ok(endpoint) = endpoint.parse::<EndpointId>() else {
            return false;
        };
        self.set_role_matching(|viewer| viewer.endpoint == endpoint, role)
    }

    fn set_role_matching(&self, matches: impl Fn(&Viewer) -> bool, role: Role) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if role == Role::Host {
            return false;
        }
        let Some(index) = state.viewers.iter().position(matches) else {
            return false;
        };
        if role == Role::Driver {
            for viewer in &mut state.viewers {
                if viewer.role == Role::Driver {
                    viewer.role = Role::Viewer;
                }
            }
        }
        state.viewers[index].role = role;
        let roster = state.roster();
        for viewer in &state.viewers {
            let _ = viewer.control.send(ServerMessage::Roster { people: roster.clone() });
        }
        true
    }

    /// Stops accepting and closes every connection.
    pub async fn close(self) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .bans
            .clear();
        self.accept.abort();
        self.endpoint.close().await;
    }
}

struct Registration {
    id: u64,
    name: String,
    seq: u64,
    welcome: ServerMessage,
    endpoint: String,
    control: mpsc::UnboundedReceiver<ServerMessage>,
    output: mpsc::UnboundedReceiver<Vec<u8>>,
}

async fn accept_loop(endpoint: Endpoint, state: Arc<Mutex<State>>, events: mpsc::UnboundedSender<Event>) {
    while let Some(incoming) = endpoint.accept().await {
        let Ok(connection) = incoming.await else {
            continue;
        };
        tokio::spawn(handle(connection, state.clone(), events.clone()));
    }
}

async fn handle(connection: Connection, state: Arc<Mutex<State>>, events: mpsc::UnboundedSender<Event>) {
    let Ok(mut recv) = connection.accept_uni().await else {
        return;
    };
    let hello: ClientMessage = match protocol::read_frame(&mut recv).await {
        Ok(message) => message,
        Err(error) => {
            refuse(&connection, &error.to_string()).await;
            return;
        }
    };

    let ClientMessage::Hello { version, token, name } = hello else {
        refuse(&connection, "the first message must be a hello").await;
        return;
    };
    if version != protocol::PROTOCOL_VERSION {
        refuse(&connection, &format!("protocol version {version} is not supported")).await;
        return;
    }

    let registration = match register(&state, &connection, token, &name) {
        Ok(registration) => registration,
        Err(reason) => {
            refuse(&connection, &reason).await;
            return;
        }
    };

    // The Welcome opens the control plane; the output stream opens next, before
    // any later control message can, so the viewer's second accepted stream is
    // always its screen.
    if send_control(&connection, &registration.welcome).await.is_err() {
        remove(&state, registration.id, &events);
        return;
    }
    let Ok(output) = connection.open_uni().await else {
        remove(&state, registration.id, &events);
        return;
    };

    let _ = events.send(Event::Join {
        id: JoinId(registration.id),
        name: registration.name.clone(),
        endpoint: registration.endpoint.clone(),
        at_seq: registration.seq,
    });

    let control_task = tokio::spawn(control_writer(connection.clone(), registration.control));
    let input_task = tokio::spawn(input_reader(connection.clone(), registration.id, state.clone()));
    let mut output_task = tokio::spawn(output_writer(output, registration.output));

    tokio::select! {
        _ = connection.closed() => {}
        _ = &mut output_task => {}
    }
    control_task.abort();
    input_task.abort();
    output_task.abort();

    remove(&state, registration.id, &events);
}

fn register(
    state: &Arc<Mutex<State>>,
    connection: &Connection,
    token: [u8; 16],
    desired: &str,
) -> Result<Registration, String> {
    let mut state = state.lock().unwrap_or_else(|error| error.into_inner());

    if token != state.token {
        return Err("this ticket is not valid for this session".to_string());
    }
    if state.viewers.len() >= protocol::MAX_VIEWERS {
        return Err("the session is full".to_string());
    }

    let endpoint = connection.remote_id();
    if state.bans.contains(&endpoint) {
        return Err("this endpoint is banned for this host session".to_string());
    }

    let assigned = protocol::unique_name(desired, &state.taken_names());
    let endpoint_key = endpoint.to_string();
    let (control_tx, control_rx) = mpsc::unbounded_channel();
    let (output_tx, output_rx) = mpsc::unbounded_channel();
    let id = state.next_id;
    state.next_id += 1;
    let seq = state.seq;

    state.viewers.push(Viewer {
        id,
        name: assigned.clone(),
        endpoint,
        role: Role::Viewer,
        connection: connection.clone(),
        control: control_tx,
        output: output_tx,
        ready: false,
        pending: VecDeque::new(),
        budget: InputBudget::new(),
    });

    let roster = state.roster();
    // The Welcome carries the roster to the joiner; everyone else gets the
    // update on their own control stream.
    for viewer in &state.viewers[..state.viewers.len() - 1] {
        let _ = viewer.control.send(ServerMessage::Roster { people: roster.clone() });
    }

    let welcome = ServerMessage::Welcome {
        version: protocol::PROTOCOL_VERSION,
        name: assigned.clone(),
        roster,
        role: Role::Viewer,
        cols: state.cols,
        rows: state.rows,
    };

    Ok(Registration {
        id,
        name: assigned,
        seq,
        welcome,
        endpoint: endpoint_key,
        control: control_rx,
        output: output_rx,
    })
}

fn remove(state: &Arc<Mutex<State>>, id: u64, events: &mpsc::UnboundedSender<Event>) {
    let name = {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(index) = state.viewers.iter().position(|viewer| viewer.id == id) else {
            return;
        };
        let removed = state.viewers.remove(index);
        let roster = state.roster();
        for viewer in &state.viewers {
            let _ = viewer.control.send(ServerMessage::Roster { people: roster.clone() });
        }
        removed.name
    };
    let _ = events.send(Event::Left { name });
}

async fn send_control(connection: &Connection, message: &ServerMessage) -> Result<(), Error> {
    let mut send = connection.open_uni().await.map_err(stream)?;
    protocol::write_frame(&mut send, message).await?;
    send.finish().map_err(stream)?;
    Ok(())
}

async fn control_writer(connection: Connection, mut messages: mpsc::UnboundedReceiver<ServerMessage>) {
    while let Some(message) = messages.recv().await {
        if send_control(&connection, &message).await.is_err() {
            break;
        }
    }
}

async fn output_writer(mut send: SendStream, mut chunks: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(chunk) = chunks.recv().await {
        if protocol::write_chunk(&mut send, &chunk).await.is_err() {
            break;
        }
    }
    let _ = send.finish();
}

/// Reads the driver's input chunks and queues them for the tee.
///
/// The client opens its input stream lazily on first keystroke, so this task
/// simply waits until it does. A stream may carry many chunks or one; the inner
/// loop handles either, because the chunk reader reports the end of a stream.
async fn input_reader(connection: Connection, id: u64, state: Arc<Mutex<State>>) {
    while let Ok(mut recv) = connection.accept_uni().await {
        while let Ok(chunk) = protocol::read_chunk(&mut recv).await {
            accept_input(&state, id, chunk);
        }
    }
}

/// Queues one input chunk if its sender is the driver and within budget.
fn accept_input(state: &Arc<Mutex<State>>, id: u64, chunk: Vec<u8>) {
    let input = {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(viewer) = state.viewers.iter_mut().find(|viewer| viewer.id == id) else {
            return;
        };
        if viewer.role != Role::Driver {
            return;
        }
        if !viewer.budget.allows(chunk.len()) {
            return;
        }
        Arc::clone(&state.input)
    };
    input.lock().unwrap_or_else(|error| error.into_inner()).push_back(chunk);
}

async fn refuse(connection: &Connection, message: &str) {
    let _ = send_control(
        connection,
        &ServerMessage::Error {
            message: message.to_string(),
        },
    )
    .await;
    // Let the peer read the refusal before the connection goes away.
    let _ = tokio::time::timeout(Duration::from_secs(2), connection.closed()).await;
}

fn stream(error: impl std::fmt::Display) -> Error {
    Error::Stream(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use winter::term_connection::Queue;
    use winter::term_control::Control;
    use winter::view::View;

    use super::*;
    use crate::client::{Client, ClientEvent};

    fn screen(control: &mut Control) -> String {
        let view = View::new();
        control
            .snapshot(&view)
            .rows
            .iter()
            .flat_map(|row| row.runs.iter())
            .map(|run| run.text.as_str())
            .collect()
    }

    async fn pump_until(control: &mut Control, needle: &str) {
        for _ in 0..500 {
            control.pump();
            if screen(control).contains(needle) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("never saw {needle:?}; the screen was {:?}", screen(control));
    }

    async fn attach(host: &mut Host, keyframe: &[u8], name: &str) -> Client {
        let endpoint = crate::node::bind(Reach::Direct).await.expect("an endpoint");
        attach_on_endpoint(host, keyframe, endpoint, name).await
    }

    async fn attach_on_endpoint(host: &mut Host, keyframe: &[u8], endpoint: Endpoint, name: &str) -> Client {
        let name = name.to_string();
        let ticket = host.ticket();
        let joining = tokio::spawn(async move { Client::join_on_endpoint(endpoint, &ticket, &name).await });
        let event = tokio::time::timeout(Duration::from_secs(10), host.next_event())
            .await
            .expect("a join event")
            .expect("an event");
        let Event::Join { id, .. } = event else {
            panic!("expected a join, got {event:?}");
        };
        host.serve_keyframe(id, keyframe).expect("a keyframe");
        tokio::time::timeout(Duration::from_secs(10), joining)
            .await
            .expect("the join future")
            .expect("the join task")
            .expect("the join")
    }

    #[tokio::test]
    async fn a_client_attaches_and_receives_the_keyframe() {
        let mut host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));
        queue.feed(b"\x1b[1;31mhello\x1b[0m world");
        host_control.pump();

        let keyframe = host_control.rehydration();
        let mut client = attach(&mut host, &keyframe, "viewer").await;
        assert_eq!(client.name(), "viewer");
        assert_eq!(client.roster().len(), 2);

        let remote = client.take_connection().expect("a connection");
        let mut viewer = Control::new(Box::new(remote), (20, 5));
        pump_until(&mut viewer, "hello world").await;

        assert_eq!(screen(&mut host_control), screen(&mut viewer));
    }

    #[tokio::test]
    async fn live_output_reaches_an_attached_client() {
        let mut host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));
        queue.feed(b"before");
        host_control.pump();

        let keyframe = host_control.rehydration();
        let mut client = attach(&mut host, &keyframe, "viewer").await;
        let remote = client.take_connection().expect("a connection");
        let mut viewer = Control::new(Box::new(remote), (20, 5));
        pump_until(&mut viewer, "before").await;

        queue.feed(b" after");
        host_control.pump();
        host.publish(b" after");

        pump_until(&mut viewer, "before after").await;
        assert_eq!(screen(&mut host_control), screen(&mut viewer));
    }

    #[tokio::test]
    async fn a_keyframe_taken_after_the_join_does_not_replay_bytes_it_covers() {
        let mut host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));

        let ticket = host.ticket();
        let joining = tokio::spawn(async move { Client::join_on(Reach::Direct, &ticket, "viewer").await });
        let event = tokio::time::timeout(Duration::from_secs(10), host.next_event())
            .await
            .expect("a join event")
            .expect("an event");
        let Event::Join { id, .. } = event else {
            panic!("expected a join, got {event:?}");
        };

        // The frame loop drained this output after the join was accepted but
        // before it took the keyframe, so the bytes are both buffered for the
        // viewer and part of the keyframe.
        queue.feed(b"one");
        host_control.pump();
        host.publish(b"one");
        let keyframe = host_control.rehydration();
        host.serve_keyframe(id, &keyframe).expect("a keyframe");

        let mut client = tokio::time::timeout(Duration::from_secs(10), joining)
            .await
            .expect("the join future")
            .expect("the join task")
            .expect("the join");
        let remote = client.take_connection().expect("a connection");
        let mut viewer = Control::new(Box::new(remote), (20, 5));
        pump_until(&mut viewer, "one").await;
        // Let anything the host queued arrive before comparing, so a replayed
        // chunk cannot slip in after the first screen check.
        for _ in 0..50 {
            viewer.pump();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(
            screen(&mut viewer),
            screen(&mut host_control),
            "the keyframe's own bytes must not be replayed"
        );

        queue.feed(b" two");
        host_control.pump();
        host.publish(b" two");
        pump_until(&mut viewer, "one two").await;
        assert_eq!(screen(&mut viewer), screen(&mut host_control));
    }

    #[tokio::test]
    async fn a_second_client_gets_a_unique_name_and_the_roster() {
        let mut host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));
        queue.feed(b"shared");
        host_control.pump();
        let keyframe = host_control.rehydration();

        let mut first = attach(&mut host, &keyframe, "viewer").await;
        assert_eq!(first.name(), "viewer");
        let second = attach(&mut host, &keyframe, "viewer").await;
        assert_eq!(second.name(), "viewer #2");

        let roster = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(ClientEvent::Roster(people)) = first.next_event().await {
                    break people;
                }
            }
        })
        .await
        .expect("a roster");

        assert_eq!(roster.len(), 3);
        assert!(
            roster
                .iter()
                .any(|person| person.role == Role::Host && person.name == "host")
        );
        assert!(roster.iter().any(|person| person.name == "viewer #2"));
    }

    #[tokio::test]
    async fn a_wrong_token_is_refused() {
        let host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let ticket = Ticket::decode(&host.ticket()).expect("a ticket");
        let bad = Ticket::with_token(ticket.endpoint(), [0u8; 16]).encode();

        let result = Client::join_on(Reach::Direct, &bad, "viewer").await;
        assert!(matches!(result, Err(Error::Refused(_))));
    }

    #[tokio::test]
    async fn a_client_that_leaves_updates_the_host() {
        let mut host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));
        queue.feed(b"bye");
        host_control.pump();
        let keyframe = host_control.rehydration();

        let mut client = attach(&mut host, &keyframe, "viewer").await;
        let remote = client.take_connection().expect("a connection");
        let mut viewer = Control::new(Box::new(remote), (20, 5));
        pump_until(&mut viewer, "bye").await;

        client.close().await;

        let event = tokio::time::timeout(Duration::from_secs(10), host.next_event())
            .await
            .expect("a left event");
        assert!(matches!(event, Some(Event::Left { name }) if name == "viewer"));
    }

    #[tokio::test]
    async fn a_kick_sends_bye_and_removes_the_viewer() {
        let mut host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));
        let keyframe = host_control.rehydration();
        let mut client = attach(&mut host, &keyframe, "viewer").await;
        let endpoint = client
            .roster()
            .iter()
            .find(|person| person.name == "viewer")
            .map(|person| person.endpoint.clone())
            .expect("the viewer endpoint");

        assert!(host.kick(&endpoint));
        assert_eq!(host.roster().len(), 1);
        let event = tokio::time::timeout(Duration::from_secs(10), host.next_event())
            .await
            .expect("a left event");
        assert!(matches!(event, Some(Event::Left { name }) if name == "viewer"));

        let events = tokio::time::timeout(Duration::from_secs(10), async {
            let mut events = Vec::new();
            while let Some(event) = client.next_event().await {
                events.push(event);
            }
            events
        })
        .await
        .expect("the kicked client to disconnect");
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ClientEvent::Notice(text) if text == "kicked by the host")),
            "events: {events:?}"
        );
        assert!(events.iter().any(|event| matches!(event, ClientEvent::Disconnected)));
        client.close().await;
    }

    #[tokio::test]
    async fn a_ban_refuses_the_same_endpoint_and_a_new_host_allows_it() {
        let mut host = Host::start_on(Reach::Direct, "host", 20, 5).await.expect("a host");
        let endpoint = crate::node::bind(Reach::Direct).await.expect("an endpoint");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));
        let keyframe = host_control.rehydration();
        let client = attach_on_endpoint(&mut host, &keyframe, endpoint.clone(), "viewer").await;
        let endpoint_key = client
            .roster()
            .iter()
            .find(|person| person.name == "viewer")
            .map(|person| person.endpoint.clone())
            .expect("the viewer endpoint");

        assert!(host.ban(&endpoint_key));
        let refusal = Client::join_on_endpoint(endpoint.clone(), &host.ticket(), "viewer").await;
        assert!(matches!(
            refusal,
            Err(Error::Refused(message)) if message == "this endpoint is banned for this host session"
        ));

        host.close().await;
        let mut restarted = Host::start_on(Reach::Direct, "host", 20, 5)
            .await
            .expect("a restarted host");
        let queue = Queue::default();
        let mut host_control = Control::new(Box::new(queue.clone()), (20, 5));
        let keyframe = host_control.rehydration();
        let rejoined = attach_on_endpoint(&mut restarted, &keyframe, endpoint.clone(), "viewer").await;
        assert_eq!(rejoined.name(), "viewer");
        rejoined.close().await;
        restarted.close().await;
    }
}
