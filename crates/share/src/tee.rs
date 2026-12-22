//! The connection the host frame loop owns.
//!
//! [`Tee`] wraps a pane's real `Connection`. It is inert until sharing starts;
//! after that, `drain_into` flushes remote input into the wrapped connection and
//! tees output to the sharing task. Both happen on the frame-loop thread, so the
//! pty stays single-owner (ADR 094). A stop closes the current host but leaves
//! the command channel open, so a later start makes the tee publish again.
//!
//! The frame loop polls [`TeeHandle::try_event`] each frame. A `Join` means it
//! should take `Control::rehydration` at a parser boundary and call
//! [`TeeHandle::serve_keyframe`].

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot};

use winter::term_connection::Connection;

use crate::host::{Event, Host, JoinId};
use crate::protocol::Role;
use crate::{Error, Reach};

/// A command from the frame loop to the sharing task.
pub(crate) enum Command {
    Publish(Vec<u8>),
    ServeKeyframe(JoinId, Vec<u8>),
    Refuse(JoinId, String),
    SetRole(String, Role),
    SetRoleEndpoint(String, Role),
    Kick(String),
    Ban(String),
    Stop,
    /// Binds a new host on the tee's input queue and answers with its ticket.
    Start {
        reach: Reach,
        name: String,
        columns: u16,
        rows: u16,
        reply: oneshot::Sender<Result<String, Error>>,
    },
}

/// The connection the frame loop owns.
pub struct Tee {
    inner: Box<dyn Connection>,
    commands: mpsc::UnboundedSender<Command>,
    input: Arc<Mutex<VecDeque<Vec<u8>>>>,
    active: Arc<AtomicBool>,
}

/// The frame loop's handle to the sharing task.
pub struct TeeHandle {
    commands: mpsc::UnboundedSender<Command>,
    receiver: Option<mpsc::UnboundedReceiver<Command>>,
    events: mpsc::UnboundedReceiver<Event>,
    event_sender: mpsc::UnboundedSender<Event>,
    input: Arc<Mutex<VecDeque<Vec<u8>>>>,
    active: Arc<AtomicBool>,
}

impl Tee {
    /// Wraps `inner`, returning the connection and the handle that starts
    /// sharing. Calling `start` on the handle at any later point is what makes
    /// the tee publish; before that it is a plain pass-through. A start after a
    /// stop makes it publish again.
    pub fn new(inner: Box<dyn Connection>) -> (Tee, TeeHandle) {
        let (commands, receiver) = mpsc::unbounded_channel();
        let (event_sender, events) = mpsc::unbounded_channel();
        let input = Arc::new(Mutex::new(VecDeque::new()));
        let active = Arc::new(AtomicBool::new(false));

        let tee = Tee {
            inner,
            commands: commands.clone(),
            input: Arc::clone(&input),
            active: Arc::clone(&active),
        };
        let handle = TeeHandle {
            commands,
            receiver: Some(receiver),
            events,
            event_sender,
            input,
            active,
        };
        (tee, handle)
    }
}

impl Connection for Tee {
    fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
        // Remote input first, so its echo is in this drain.
        let queued: Vec<Vec<u8>> = {
            let mut input = self.input.lock().unwrap_or_else(|error| error.into_inner());
            input.drain(..).collect()
        };
        for chunk in queued {
            if self.inner.write(&chunk).is_err() {
                break;
            }
        }

        let mut bytes = Vec::new();
        let ended = self.inner.drain_into(&mut bytes);
        if !bytes.is_empty() && self.active.load(Ordering::Relaxed) {
            let _ = self.commands.send(Command::Publish(bytes.clone()));
        }
        out.extend_from_slice(&bytes);
        ended
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write(bytes)
    }

    fn write_reply(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write_reply(bytes)
    }

    fn resize(&mut self, columns: i32, rows: i32) -> io::Result<()> {
        self.inner.resize(columns, rows)
    }

    fn exited(&mut self) -> bool {
        self.inner.exited()
    }

    fn close(&mut self) {
        self.inner.close();
    }
}

impl TeeHandle {
    /// The first call spawns the command task; every call, including one after
    /// [`stop`](Self::stop), binds a new host on the same tee.
    pub async fn start(&mut self, reach: Reach, name: &str, columns: u16, rows: u16) -> Result<String, Error> {
        if let Some(receiver) = self.receiver.take() {
            tokio::spawn(run(
                receiver,
                self.event_sender.clone(),
                Arc::clone(&self.active),
                Arc::clone(&self.input),
            ));
        }
        let (reply, reply_rx) = oneshot::channel();
        self.commands
            .send(Command::Start {
                reach,
                name: name.to_string(),
                columns,
                rows,
                reply,
            })
            .map_err(|_| Error::Closed)?;
        reply_rx.await.map_err(|_| Error::Closed)?
    }

    /// The next host event, if one has arrived.
    pub fn try_event(&mut self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    /// Serves a keyframe the frame loop took from its `Control`.
    pub fn serve_keyframe(&self, join: JoinId, bytes: &[u8]) {
        let _ = self.commands.send(Command::ServeKeyframe(join, bytes.to_vec()));
    }

    /// Refuses a pending viewer.
    pub fn refuse_join(&self, join: JoinId, reason: &str) {
        let _ = self.commands.send(Command::Refuse(join, reason.to_string()));
    }

    /// Grants or revokes the driver role by display name.
    pub fn set_role(&self, name: &str, role: Role) {
        let _ = self.commands.send(Command::SetRole(name.to_string(), role));
    }

    /// Grants or revokes the driver role by authenticated endpoint key.
    pub fn set_role_endpoint(&self, endpoint: &str, role: Role) {
        let _ = self.commands.send(Command::SetRoleEndpoint(endpoint.to_string(), role));
    }

    /// Kicks the viewer with the authenticated endpoint key.
    pub fn kick(&self, endpoint: &str) {
        let _ = self.commands.send(Command::Kick(endpoint.to_string()));
    }

    /// Bans the authenticated endpoint for the current host session and kicks
    /// its current viewer.
    pub fn ban(&self, endpoint: &str) {
        let _ = self.commands.send(Command::Ban(endpoint.to_string()));
    }

    /// Stops the current host; the wrapped connection keeps running and the
    /// tee can [`start`](Self::start) a new one.
    pub fn stop(&self) {
        self.active.store(false, Ordering::Relaxed);
        let _ = self.commands.send(Command::Stop);
    }

    /// Whether a host is running.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

async fn run(
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<Event>,
    active: Arc<AtomicBool>,
    input: Arc<Mutex<VecDeque<Vec<u8>>>>,
) {
    while let Some(command) = commands.recv().await {
        let Command::Start {
            reach,
            name,
            columns,
            rows,
            reply,
        } = command
        else {
            // A publish or role change with no host: there is nothing to
            // deliver it to.
            continue;
        };

        let mut host = match Host::start_on_with(reach, &name, columns, rows, Arc::clone(&input)).await {
            Ok(host) => host,
            Err(error) => {
                let _ = reply.send(Err(error));
                continue;
            }
        };
        active.store(true, Ordering::Relaxed);
        let _ = reply.send(Ok(host.ticket()));

        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Publish(bytes)) => host.publish(&bytes),
                    Some(Command::ServeKeyframe(id, bytes)) => {
                        let _ = host.serve_keyframe(id, &bytes);
                    }
                    Some(Command::Refuse(id, reason)) => host.refuse_join(id, &reason),
                    Some(Command::SetRole(name, role)) => {
                        host.set_role(&name, role);
                    }
                    Some(Command::SetRoleEndpoint(endpoint, role)) => {
                        host.set_role_endpoint(&endpoint, role);
                    }
                    Some(Command::Kick(endpoint)) => {
                        host.kick(&endpoint);
                    }
                    Some(Command::Ban(endpoint)) => {
                        host.ban(&endpoint);
                    }
                    Some(Command::Start { reply, .. }) => {
                        // The UI starts one host at a time; a start that races a
                        // stop is refused rather than replacing the host.
                        let _ = reply.send(Err(Error::Closed));
                    }
                    Some(Command::Stop) | None => break,
                },
                event = host.next_event() => match event {
                    Some(event) => {
                        if events.send(event).is_err() {
                            host.close().await;
                            return;
                        }
                    }
                    None => break,
                },
            }
        }

        active.store(false, Ordering::Relaxed);
        host.close().await;
    }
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

    async fn attach(handle: &mut TeeHandle, keyframe: &[u8], ticket: &str) -> (Client, JoinId) {
        attach_named(handle, keyframe, ticket, "viewer").await
    }

    async fn attach_named(handle: &mut TeeHandle, keyframe: &[u8], ticket: &str, name: &str) -> (Client, JoinId) {
        let ticket = ticket.to_string();
        let name = name.to_string();
        let joining_name = name.clone();
        let joining = tokio::spawn(async move { Client::join_on(Reach::Direct, &ticket, &joining_name).await });
        let join = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(Event::Join { id, name, .. }) = handle.try_event() {
                    break (id, name);
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("a join event");
        assert_eq!(join.1, name);
        handle.serve_keyframe(join.0, keyframe);
        let client = tokio::time::timeout(Duration::from_secs(10), joining)
            .await
            .expect("the join future")
            .expect("the join task")
            .expect("the join");
        (client, join.0)
    }

    async fn wait_for_single_driver(client: &mut Client, previous: &str, current: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(ClientEvent::Roster(people)) = client.next_event().await
                    && people
                        .iter()
                        .any(|person| person.endpoint == previous && person.role == Role::Viewer)
                    && people
                        .iter()
                        .any(|person| person.endpoint == current && person.role == Role::Driver)
                {
                    break;
                }
            }
        })
        .await
        .expect("the single-driver roster");
    }

    #[tokio::test]
    async fn a_driver_types_into_the_host_pty() {
        let program = Queue::default();
        let (tee, mut handle) = Tee::new(Box::new(program.clone()));
        let mut host_control = Control::new(Box::new(tee), (20, 5));
        program.feed(b"prompt");
        host_control.pump();

        let ticket = handle.start(Reach::Direct, "host", 20, 5).await.expect("a ticket");
        let (mut client, _) = attach(&mut handle, &host_control.rehydration(), &ticket).await;
        // The Welcome carries the host's size, which is what a viewer's pane is
        // built at (ADR 094).
        assert_eq!(client.size(), (20, 5));

        let remote = client.take_connection().expect("a connection");
        let mut viewer = Control::new(Box::new(remote), (20, 5));
        viewer.set_answer_queries(false);
        pump_until(&mut viewer, "prompt").await;

        handle.set_role("viewer", Role::Driver);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(ClientEvent::Roster(people)) = client.next_event().await
                    && people
                        .iter()
                        .any(|person| person.name == "viewer" && person.role == Role::Driver)
                {
                    break;
                }
            }
        })
        .await
        .expect("the driver role");

        viewer.write("typed!");
        for _ in 0..500 {
            host_control.pump();
            if program.written().starts_with(b"typed!") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("the host pty never saw the typing: {:?}", program.written());
    }

    #[tokio::test]
    async fn endpoint_driver_changes_keep_one_input_writer() {
        let program = Queue::default();
        let (tee, mut handle) = Tee::new(Box::new(program.clone()));
        let mut host_control = Control::new(Box::new(tee), (20, 5));
        program.feed(b"prompt");
        host_control.pump();

        let ticket = handle.start(Reach::Direct, "host", 20, 5).await.expect("a ticket");
        let keyframe = host_control.rehydration();
        let (mut first, _) = attach(&mut handle, &keyframe, &ticket).await;
        let (mut second, _) = attach_named(&mut handle, &keyframe, &ticket, "viewer #2").await;
        let first_endpoint = first
            .roster()
            .iter()
            .find(|person| person.name == "viewer")
            .map(|person| person.endpoint.clone())
            .expect("the first endpoint");
        let second_endpoint = second
            .roster()
            .iter()
            .find(|person| person.name == "viewer #2")
            .map(|person| person.endpoint.clone())
            .expect("the second endpoint");

        let first_remote = first.take_connection().expect("the first connection");
        let mut first_viewer = Control::new(Box::new(first_remote), (20, 5));
        first_viewer.set_answer_queries(false);
        pump_until(&mut first_viewer, "prompt").await;
        let second_remote = second.take_connection().expect("the second connection");
        let mut second_viewer = Control::new(Box::new(second_remote), (20, 5));
        second_viewer.set_answer_queries(false);
        pump_until(&mut second_viewer, "prompt").await;

        handle.set_role_endpoint(&first_endpoint, Role::Driver);
        handle.set_role_endpoint(&second_endpoint, Role::Driver);
        wait_for_single_driver(&mut first, &first_endpoint, &second_endpoint).await;
        wait_for_single_driver(&mut second, &first_endpoint, &second_endpoint).await;

        first_viewer.write("nope");
        second_viewer.write("typed!");
        for _ in 0..500 {
            host_control.pump();
            if program.written().starts_with(b"typed!") {
                assert!(!program.written().starts_with(b"nope"));
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("the current driver never typed: {:?}", program.written());
    }

    #[tokio::test]
    async fn a_viewer_without_the_driver_role_cannot_type() {
        let program = Queue::default();
        let (tee, mut handle) = Tee::new(Box::new(program.clone()));
        let mut host_control = Control::new(Box::new(tee), (20, 5));
        program.feed(b"prompt");
        host_control.pump();

        let ticket = handle.start(Reach::Direct, "host", 20, 5).await.expect("a ticket");
        let (mut client, _) = attach(&mut handle, &host_control.rehydration(), &ticket).await;

        let remote = client.take_connection().expect("a connection");
        let mut viewer = Control::new(Box::new(remote), (20, 5));
        viewer.set_answer_queries(false);
        pump_until(&mut viewer, "prompt").await;

        viewer.write("nope");
        for _ in 0..50 {
            host_control.pump();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(!program.written().starts_with(b"nope"), "a viewer stayed silent");
    }

    #[tokio::test]
    async fn a_stopped_tee_starts_a_new_host() {
        let program = Queue::default();
        let (tee, mut handle) = Tee::new(Box::new(program.clone()));
        let mut host_control = Control::new(Box::new(tee), (20, 5));
        program.feed(b"first");
        host_control.pump();

        let first = handle.start(Reach::Direct, "host", 20, 5).await.expect("a ticket");
        handle.stop();

        // The stop is queued before the start, so the task closes the first host
        // and binds a new one: a stopped pane can share again.
        let second = handle
            .start(Reach::Direct, "host", 20, 5)
            .await
            .expect("a second ticket");
        assert_ne!(first, second);

        let (mut client, _) = attach(&mut handle, &host_control.rehydration(), &second).await;
        let remote = client.take_connection().expect("a connection");
        let mut viewer = Control::new(Box::new(remote), (20, 5));
        viewer.set_answer_queries(false);
        pump_until(&mut viewer, "first").await;
    }
}
