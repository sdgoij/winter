//! The connection the host frame loop owns.
//!
//! [`Tee`] wraps a pane's real `Connection`. It is inert until sharing starts;
//! after that, `drain_into` flushes remote input into the wrapped connection and
//! tees output to the sharing task. Both happen on the frame-loop thread, so the
//! pty stays single-owner (ADR 094).
//!
//! The frame loop polls [`TeeHandle::try_event`] each frame. A `Join` means it
//! should take `Control::rehydration` at a parser boundary and call
//! [`TeeHandle::serve_keyframe`].

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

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
    Stop,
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
    /// the tee publish; before that it is a plain pass-through.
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
    /// Starts a host on `reach` and returns its ticket.
    ///
    /// The first call takes the command channel; a second call has nothing to
    /// start and returns [`Error::Closed`].
    pub async fn start(&mut self, reach: Reach, name: &str, columns: u16, rows: u16) -> Result<String, Error> {
        let commands = self.receiver.take().ok_or(Error::Closed)?;
        let host = Host::start_on_with(reach, name, columns, rows, Arc::clone(&self.input)).await?;
        let ticket = host.ticket();
        self.active.store(true, Ordering::Relaxed);
        tokio::spawn(run(host, commands, self.event_sender.clone(), Arc::clone(&self.active)));
        Ok(ticket)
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

    /// Grants or revokes the driver role.
    pub fn set_role(&self, name: &str, role: Role) {
        let _ = self.commands.send(Command::SetRole(name.to_string(), role));
    }

    /// Stops sharing; the wrapped connection keeps running.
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
    mut host: Host,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<Event>,
    active: Arc<AtomicBool>,
) {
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
                Some(Command::Stop) | None => break,
            },
            event = host.next_event() => match event {
                Some(event) => {
                    if events.send(event).is_err() {
                        break;
                    }
                }
                None => break,
            },
        }
    }
    active.store(false, Ordering::Relaxed);
    host.close().await;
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
        let ticket = ticket.to_string();
        let joining = tokio::spawn(async move { Client::join_on(Reach::Direct, &ticket, "viewer").await });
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
        assert_eq!(join.1, "viewer");
        handle.serve_keyframe(join.0, keyframe);
        let client = tokio::time::timeout(Duration::from_secs(10), joining)
            .await
            .expect("the join future")
            .expect("the join task")
            .expect("the join");
        (client, join.0)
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
}
