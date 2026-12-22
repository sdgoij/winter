//! The bridge between a shell's frame loop and the transport.
//!
//! A frame loop owns the pty and the [`Control`], so it can never await a
//! socket. This module is the seam: a [`Sharing`] owns one multi-threaded tokio
//! runtime for the whole window, and a pane keeps its [`TeeHandle`] so the
//! keyframe and the output it covers travel on one ordered channel.
//!
//! The shell polls in its tick. A pane's host reports a join through
//! [`TeeHandle::try_event`]; the shell then takes `Control::rehydration` at a
//! parser boundary and calls [`TeeHandle::serve_keyframe`] directly. Both that
//! and the tee's own publishes use the same channel, so the keyframe's cut is
//! exactly the bytes the frame loop had drained. The WinUI and GTK shells share
//! this module; only their widgets differ.

use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use winter::layout::PaneId;
use winter::term_connection::Connection;

use crate::client::RemoteConnection;
use crate::{Client, ClientEvent, Person, Reach, Role, Tee, TeeHandle};

/// Wraps a pane's connection in the tee the share action turns on later.
///
/// Every pane gets one while the feature is compiled in; it is a plain
/// pass-through until a host is started on it.
pub fn tee_session(inner: Box<dyn Connection>) -> (Box<dyn Connection>, TeeHandle) {
    let (tee, handle) = Tee::new(inner);
    (Box::new(tee), handle)
}

/// The people in one session, as the host's panel shows them.
///
/// The host enforces one driver at a time; this mirrors it so the panel never
/// shows two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    pub people: Vec<Person>,
}

impl Roster {
    /// A session with only its host in it.
    pub fn new(host: &str) -> Self {
        Self {
            people: vec![Person {
                name: host.to_string(),
                role: Role::Host,
                endpoint: String::new(),
            }],
        }
    }

    /// Adds a viewer, unless the name is already in the roster.
    pub fn joined(&mut self, name: &str) {
        self.joined_with_endpoint(name, "");
    }

    /// Adds a viewer with its authenticated endpoint key.
    pub fn joined_with_endpoint(&mut self, name: &str, endpoint: &str) {
        if self.people.iter().any(|person| person.name == name) {
            return;
        }
        self.people.push(Person {
            name: name.to_string(),
            role: Role::Viewer,
            endpoint: endpoint.to_string(),
        });
    }

    /// Removes whoever `name` names; the host is never removed.
    pub fn left(&mut self, name: &str) {
        self.people
            .retain(|person| person.name != name || person.role == Role::Host);
    }

    /// Removes the viewer with the authenticated endpoint key.
    pub fn left_endpoint(&mut self, endpoint: &str) {
        self.people
            .retain(|person| person.endpoint != endpoint || person.role == Role::Host);
    }

    /// Sets `name`'s role. Granting the driver takes it from whoever held it.
    pub fn set_role(&mut self, name: &str, role: Role) {
        if role == Role::Host {
            return;
        }
        for person in &mut self.people {
            if person.role == Role::Host {
                continue;
            }
            if person.name == name {
                person.role = role;
            } else if role == Role::Driver && person.role == Role::Driver {
                person.role = Role::Viewer;
            }
        }
    }

    /// Sets the role of the viewer with the authenticated endpoint key.
    pub fn set_role_endpoint(&mut self, endpoint: &str, role: Role) {
        let Some(name) = self
            .people
            .iter()
            .find(|person| person.endpoint == endpoint && person.role != Role::Host)
            .map(|person| person.name.clone())
        else {
            return;
        };
        self.set_role(&name, role);
    }

    /// The viewer who may type, if any.
    #[cfg(test)]
    pub fn driver(&self) -> Option<&str> {
        self.people
            .iter()
            .find(|person| person.role == Role::Driver)
            .map(|person| person.name.as_str())
    }
}

/// One pane's host, as the panel shows it.
pub struct Hosting {
    pub roster: Roster,
    /// The ticket, once the endpoint has bound.
    pub ticket: Option<String>,
    /// Why the host failed to start, if it did.
    pub error: Option<String>,
    /// Whether binding has finished (successfully or not).
    pub started: bool,
    /// Whether the user ended the session. A stopped session can start a new
    /// host on the same pane.
    pub stopped: bool,
}

impl Hosting {
    /// A session whose endpoint is still binding.
    pub fn starting() -> Self {
        Self {
            roster: Roster::new("host"),
            ticket: None,
            error: None,
            started: false,
            stopped: false,
        }
    }

    /// Ends the session. The pty keeps running.
    pub fn stop(&mut self) {
        self.stopped = true;
        self.ticket = None;
    }
}

/// A joined session, as the UI must build it.
pub struct Attached {
    /// The screen, for a `Control`.
    pub remote: RemoteConnection,
    /// The grid the host owns, in cells.
    pub size: (u16, u16),
    /// The host's own name, so the tab reads as whose session it is.
    pub host: String,
    /// Keeps the client alive; dropping it detaches.
    pub viewer: Viewer,
}

/// A remote pane's hold on its client task.
///
/// The client keeps the endpoint alive, so it lives on the runtime rather than
/// in the pane. Dropping this handle tells that task to close the endpoint.
pub struct Viewer {
    stop: Option<oneshot::Sender<()>>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// Something the sharing runtime told the UI.
pub enum ShareEvent {
    /// A pane's host finished binding.
    HostStarted {
        /// The pane that asked for it; it may have closed in the meantime.
        pane: PaneId,
        /// The handle comes back so the frame loop can serve keyframes on the
        /// same channel the tee publishes on.
        handle: TeeHandle,
        /// The ticket, or why the endpoint did not bind.
        result: Result<String, String>,
    },
    /// A viewer's handshake succeeded and the screen connection is ready.
    Attached(Attached),
    /// The ticket was refused, the endpoint could not bind, or the peer failed.
    AttachFailed(String),
    /// A system line from an attached session.
    Notice(String),
}

/// The window's sharing state: one runtime, and the events it sends back.
pub struct Sharing {
    runtime: Runtime,
    sender: mpsc::UnboundedSender<ShareEvent>,
    events: mpsc::UnboundedReceiver<ShareEvent>,
}

impl Sharing {
    /// Starts the runtime, or reports that it could not.
    pub fn new() -> Option<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .ok()?;
        let (sender, events) = mpsc::unbounded_channel();
        Some(Self {
            runtime,
            sender,
            events,
        })
    }

    /// Starts `handle` on `reach` in the background; the ticket or the error
    /// arrives as [`ShareEvent::HostStarted`], so the UI never waits on a
    /// socket.
    pub fn start_host(&self, pane: PaneId, handle: TeeHandle, reach: Reach, name: &str, columns: u16, rows: u16) {
        let sender = self.sender.clone();
        let name = name.to_string();
        self.runtime.spawn(async move {
            let mut handle = handle;
            let result = handle
                .start(reach, &name, columns, rows)
                .await
                .map_err(|error| error.to_string());
            let _ = sender.send(ShareEvent::HostStarted { pane, handle, result });
        });
    }

    /// Dials `ticket` in the background; the outcome arrives as a [`ShareEvent`].
    pub fn attach(&self, ticket: &str, name: &str) {
        let sender = self.sender.clone();
        let ticket = ticket.to_string();
        let name = name.to_string();
        self.runtime.spawn(async move {
            attach(ticket, name, sender).await;
        });
    }

    /// The next thing the runtime said, if anything.
    pub fn try_event(&mut self) -> Option<ShareEvent> {
        self.events.try_recv().ok()
    }
}

/// Dials, hands the screen to the UI, then pumps the session until stopped or
/// disconnected.
async fn attach(ticket: String, name: String, sender: mpsc::UnboundedSender<ShareEvent>) {
    let mut client = match Client::join_on(Reach::Wan, &ticket, &name).await {
        Ok(client) => client,
        Err(error) => {
            let _ = sender.send(ShareEvent::AttachFailed(error.to_string()));
            return;
        }
    };
    let size = client.size();
    let host = client
        .roster()
        .iter()
        .find(|person| person.role == Role::Host)
        .map_or_else(|| "shared".to_string(), |person| person.name.clone());
    let Some(remote) = client.take_connection() else {
        let _ = sender.send(ShareEvent::AttachFailed("the session ended while joining".to_string()));
        return;
    };

    let (stop, stopped) = oneshot::channel();
    let viewer = Viewer { stop: Some(stop) };
    if sender
        .send(ShareEvent::Attached(Attached {
            remote,
            size,
            host,
            viewer,
        }))
        .is_err()
    {
        client.close().await;
        return;
    }

    let mut stopped = stopped;
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            event = client.next_event() => match event {
                Some(ClientEvent::Notice(text)) => {
                    if sender.send(ShareEvent::Notice(text)).is_err() {
                        break;
                    }
                }
                Some(ClientEvent::Disconnected) | None => break,
                Some(ClientEvent::Roster(_)) => {}
            },
        }
    }
    client.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_is_first_and_never_a_viewer() {
        let roster = Roster::new("host");

        assert_eq!(roster.people.len(), 1);
        assert_eq!(roster.people[0].name, "host");
        assert_eq!(roster.people[0].role, Role::Host);

        // A join that reuses the host's name is ignored, and leaving cannot
        // remove the host.
        let mut roster = roster;
        roster.joined("host");
        roster.left("host");
        assert_eq!(roster.people.len(), 1);
        assert_eq!(roster.people[0].role, Role::Host);
    }

    #[test]
    fn joining_adds_one_viewer_and_leaving_removes_it() {
        let mut roster = Roster::new("host");
        roster.joined("ada");
        roster.joined("ada");
        roster.joined("bob");

        assert_eq!(roster.people.len(), 3);
        assert_eq!(roster.people[1].role, Role::Viewer);
        assert!(roster.driver().is_none());

        roster.left("ada");
        assert_eq!(roster.people.len(), 2);
        assert!(!roster.people.iter().any(|person| person.name == "ada"));
    }

    #[test]
    fn granting_the_driver_takes_it_from_whoever_held_it() {
        let mut roster = Roster::new("host");
        roster.joined("ada");
        roster.joined("bob");

        roster.set_role("ada", Role::Driver);
        assert_eq!(roster.driver(), Some("ada"));

        roster.set_role("bob", Role::Driver);
        assert_eq!(roster.driver(), Some("bob"));
        assert_eq!(
            roster
                .people
                .iter()
                .find(|person| person.name == "ada")
                .map(|person| person.role),
            Some(Role::Viewer)
        );

        // The host cannot be demoted and a revoke returns the viewer to normal.
        roster.set_role("host", Role::Viewer);
        assert_eq!(roster.people[0].role, Role::Host);
        roster.set_role("bob", Role::Viewer);
        assert!(roster.driver().is_none());
    }

    #[test]
    fn endpoint_targets_remove_and_choose_the_same_single_driver() {
        let mut roster = Roster::new("host");
        roster.joined_with_endpoint("ada", "endpoint-a");
        roster.joined_with_endpoint("bob", "endpoint-b");

        roster.set_role_endpoint("endpoint-a", Role::Driver);
        roster.set_role_endpoint("endpoint-b", Role::Driver);
        assert_eq!(roster.driver(), Some("bob"));
        assert_eq!(roster.people[1].role, Role::Viewer);

        roster.left_endpoint("endpoint-b");
        assert!(!roster.people.iter().any(|person| person.endpoint == "endpoint-b"));
        assert_eq!(roster.people[0].role, Role::Host);
    }
}
