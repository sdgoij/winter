//! The viewer half: dial a ticket, handshake, and expose the screen as a
//! Winter `Connection`.
//!
//! The transport runs on tokio tasks; the frame loop drains the screen through
//! [`RemoteConnection`] and reads roster and life-cycle news from
//! [`Client::next_event`]. A viewer is read-only until the host grants the
//! driver role; while it holds that role, `write` sends the bytes its own
//! `Control` encoded (keys, mouse and paste) on the input stream.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::endpoint::{Connection as IrohConnection, Endpoint, RecvStream};
use tokio::sync::mpsc;

use winter::term_connection::Connection as WinterConnection;

use crate::protocol::{self, ClientMessage, Person, Role, ServerMessage};
use crate::ticket::Ticket;
use crate::{Error, Reach};

/// Something the session told the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    /// The roster changed.
    Roster(Vec<Person>),
    /// A system line for the console.
    Notice(String),
    /// The host or the network ended the session.
    Disconnected,
}

/// An attached viewer.
pub struct Client {
    endpoint: Endpoint,
    name: String,
    size: (u16, u16),
    roster: Vec<Person>,
    events: mpsc::UnboundedReceiver<ClientEvent>,
    remote: Option<RemoteConnection>,
}

impl Client {
    /// Dials `ticket` on `reach`, presents `name`, and returns once the host has
    /// accepted the join and opened the screen stream.
    pub async fn join_on(reach: Reach, ticket: &str, name: &str) -> Result<Client, Error> {
        let ticket = Ticket::decode(ticket)?;
        let endpoint = crate::node::bind(reach).await?;
        Self::join_with_endpoint(endpoint, ticket, name).await
    }

    /// Dials `ticket` using an already bound endpoint.
    ///
    /// Keeping the same endpoint lets a banned identity attempt to rejoin and
    /// verifies that the host refuses it for the current session.
    pub async fn join_on_endpoint(endpoint: Endpoint, ticket: &str, name: &str) -> Result<Client, Error> {
        let ticket = Ticket::decode(ticket)?;
        Self::join_with_endpoint(endpoint, ticket, name).await
    }

    async fn join_with_endpoint(endpoint: Endpoint, ticket: Ticket, name: &str) -> Result<Client, Error> {
        let connection = endpoint
            .connect(ticket.endpoint(), &protocol::alpn())
            .await
            .map_err(|error| Error::Connect(error.to_string()))?;

        // The hello is its own stream and is finished at once, as every control
        // message is.
        let mut hello = connection.open_uni().await.map_err(stream)?;
        protocol::write_frame(
            &mut hello,
            &ClientMessage::Hello {
                version: protocol::PROTOCOL_VERSION,
                token: ticket.token(),
                name: name.to_string(),
            },
        )
        .await?;
        hello.finish().map_err(stream)?;

        // The first control stream carries the Welcome (or the refusal).
        let mut control = connection.accept_uni().await.map_err(stream)?;
        let welcome: ServerMessage = protocol::read_frame(&mut control).await?;
        let (canonical, roster, size) = match welcome {
            ServerMessage::Welcome {
                version,
                name,
                roster,
                cols,
                rows,
                ..
            } => {
                if version != protocol::PROTOCOL_VERSION {
                    return Err(Error::Refused(format!("protocol version {version} is not supported")));
                }
                (name, roster, (cols, rows))
            }
            ServerMessage::Error { message } => return Err(Error::Refused(message)),
            other => return Err(Error::Decode(format!("unexpected reply: {other:?}"))),
        };

        // The second accepted stream is the screen: the host opens it before any
        // later control message.
        let output = connection.accept_uni().await.map_err(stream)?;

        let (chunks, chunk_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let (input, input_rx) = mpsc::unbounded_channel();
        let writable = Arc::new(AtomicBool::new(false));

        tokio::spawn(read_output(output, chunks, events.clone()));
        tokio::spawn(read_control(
            connection.clone(),
            events,
            endpoint.id().to_string(),
            Arc::clone(&writable),
        ));
        tokio::spawn(write_input(connection, input_rx));

        Ok(Client {
            endpoint,
            name: canonical,
            size,
            roster,
            events: event_rx,
            remote: Some(RemoteConnection {
                chunks: chunk_rx,
                input,
                writable,
                ended: false,
            }),
        })
    }

    /// Dials `ticket` on the WAN.
    pub async fn join(ticket: &str, name: &str) -> Result<Client, Error> {
        Self::join_on(Reach::Wan, ticket, name).await
    }

    /// The canonical name the host assigned.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The grid the host shares, in cells.
    ///
    /// A viewer's `Control` is sized to this, not to its pane, because the pty
    /// has one size and the host owns it (ADR 094).
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// The roster as the Welcome carried it.
    pub fn roster(&self) -> &[Person] {
        &self.roster
    }

    /// Takes the screen connection to give to a `Control`.
    pub fn take_connection(&mut self) -> Option<RemoteConnection> {
        self.remote.take()
    }

    /// Waits for the next event from the session.
    pub async fn next_event(&mut self) -> Option<ClientEvent> {
        self.events.recv().await
    }

    /// Detaches and closes the endpoint.
    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

/// The screen, as a Winter connection.
pub struct RemoteConnection {
    chunks: mpsc::UnboundedReceiver<Vec<u8>>,
    input: mpsc::UnboundedSender<Vec<u8>>,
    writable: Arc<AtomicBool>,
    ended: bool,
}

impl WinterConnection for RemoteConnection {
    fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
        loop {
            match self.chunks.try_recv() {
                Ok(chunk) => out.extend_from_slice(&chunk),
                Err(mpsc::error::TryRecvError::Empty) => return self.ended,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    self.ended = true;
                    return true;
                }
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        // A viewer is read-only until the host grants the driver role. Dropping
        // here also drops a viewer's query responses; the host is the only
        // terminal that answers the program.
        if !self.writable.load(Ordering::Relaxed) {
            return Ok(());
        }
        for chunk in bytes.chunks(protocol::MAX_OUTPUT_CHUNK) {
            let _ = self.input.send(chunk.to_vec());
        }
        Ok(())
    }

    fn resize(&mut self, _columns: i32, _rows: i32) -> io::Result<()> {
        // The host owns the size; a request is M3.
        Ok(())
    }

    fn exited(&mut self) -> bool {
        self.ended
    }

    fn close(&mut self) {
        self.ended = true;
    }
}

async fn read_output(
    mut output: RecvStream,
    chunks: mpsc::UnboundedSender<Vec<u8>>,
    events: mpsc::UnboundedSender<ClientEvent>,
) {
    loop {
        match protocol::read_chunk(&mut output).await {
            Ok(chunk) => {
                if chunks.send(chunk).is_err() {
                    break;
                }
            }
            Err(_) => {
                let _ = events.send(ClientEvent::Disconnected);
                break;
            }
        }
    }
}

async fn read_control(
    connection: IrohConnection,
    events: mpsc::UnboundedSender<ClientEvent>,
    endpoint: String,
    writable: Arc<AtomicBool>,
) {
    loop {
        let Ok(mut recv) = connection.accept_uni().await else {
            let _ = events.send(ClientEvent::Disconnected);
            break;
        };
        match protocol::read_frame::<ServerMessage>(&mut recv).await {
            Ok(ServerMessage::Roster { people }) => {
                let driver = people
                    .iter()
                    .any(|person| person.endpoint == endpoint && person.role == Role::Driver);
                writable.store(driver, Ordering::Relaxed);
                if events.send(ClientEvent::Roster(people)).is_err() {
                    break;
                }
            }
            Ok(ServerMessage::Notice { text }) => {
                if events.send(ClientEvent::Notice(text)).is_err() {
                    break;
                }
            }
            Ok(ServerMessage::Bye { reason }) => {
                writable.store(false, Ordering::Relaxed);
                let _ = events.send(ClientEvent::Notice(reason));
                let _ = events.send(ClientEvent::Disconnected);
                connection.close(0u8.into(), b"bye");
                break;
            }
            Ok(ServerMessage::Error { message }) => {
                let _ = events.send(ClientEvent::Notice(message));
            }
            Ok(ServerMessage::Welcome { .. }) => {}
            Err(_) => {
                let _ = events.send(ClientEvent::Disconnected);
                break;
            }
        }
    }
}

/// Opens the input stream on the first keystroke and writes chunks after it.
async fn write_input(connection: IrohConnection, mut input: mpsc::UnboundedReceiver<Vec<u8>>) {
    let mut stream = None;
    while let Some(chunk) = input.recv().await {
        if stream.is_none() {
            match connection.open_uni().await {
                Ok(send) => stream = Some(send),
                Err(_) => break,
            }
        }
        if let Some(send) = stream.as_mut()
            && protocol::write_chunk(send, &chunk).await.is_err()
        {
            break;
        }
    }
    if let Some(mut send) = stream {
        let _ = send.finish();
    }
}

fn stream(error: impl std::fmt::Display) -> Error {
    Error::Stream(error.to_string())
}
