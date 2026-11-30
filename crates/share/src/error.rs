//! What can go wrong binding, dialing or running a share.

use std::fmt;

/// A failure in the sharing transport.
#[derive(Debug)]
pub enum Error {
    /// The endpoint could not be bound.
    Bind(String),
    /// A ticket could not be dialed.
    Connect(String),
    /// A stream ended or a read or write failed.
    Stream(String),
    /// A message could not be encoded.
    Encode(String),
    /// A message could not be decoded.
    Decode(String),
    /// A ticket was not a `winter-tab` ticket.
    Ticket(String),
    /// A frame was larger than the receiver accepts.
    FrameTooLarge { size: usize, max: usize },
    /// The host refused the join, with its reason.
    Refused(String),
    /// The session already holds `MAX_VIEWERS`.
    TooManyViewers,
    /// The keyframe was larger than the receiver accepts.
    KeyframeTooLarge,
    /// The viewer is gone.
    Closed,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bind(reason) => write!(formatter, "binding the endpoint: {reason}"),
            Self::Connect(reason) => write!(formatter, "dialing the host: {reason}"),
            Self::Stream(reason) => write!(formatter, "the stream failed: {reason}"),
            Self::Encode(reason) => write!(formatter, "encoding a message: {reason}"),
            Self::Decode(reason) => write!(formatter, "decoding a message: {reason}"),
            Self::Ticket(reason) => write!(formatter, "the ticket is not usable: {reason}"),
            Self::FrameTooLarge { size, max } => {
                write!(formatter, "a frame of {size} bytes exceeds the {max}-byte cap")
            }
            Self::Refused(reason) => write!(formatter, "the host refused the join: {reason}"),
            Self::TooManyViewers => write!(formatter, "the session is full"),
            Self::KeyframeTooLarge => write!(formatter, "the keyframe is too large"),
            Self::Closed => write!(formatter, "the viewer is gone"),
        }
    }
}

impl std::error::Error for Error {}
