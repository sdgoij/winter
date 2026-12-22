//! Peer-to-peer tab sharing.
//!
//! The design is `docs/tab-sharing-scope.md` and the decision is ADR 094: the
//! host relays a pane's ordered pty bytes through Winter's `Connection` seam,
//! and a late joiner receives a `term::rehydrate` keyframe followed by the live
//! tail.
//!
//! The transport is behind the `transport` feature so the default workspace
//! build does not carry iroh and tokio. A host accepts viewers and asks the
//! frame loop for a keyframe; a viewer's [`RemoteConnection`] is a
//! `winter::term_connection::Connection`, so a `Control` over it is an ordinary
//! terminal. [`bridge`] is the toolkit-free half a shell's frame loop uses: the
//! sharing runtime, a pane's host state and its roster.
#![cfg(feature = "transport")]

pub mod bridge;
pub mod client;
pub mod error;
pub mod host;
pub mod node;
pub mod protocol;
pub mod tee;
pub mod ticket;

pub use client::{Client, ClientEvent, RemoteConnection};
pub use error::Error;
pub use host::{Event, Host, JoinId};
pub use node::Reach;
pub use protocol::{PROTOCOL_VERSION, Person, Role, alpn, default_join_name};
pub use tee::{Tee, TeeHandle};
pub use ticket::Ticket;
