//! The wire: framing, messages and names.
//!
//! The control plane is JSON in a `u32` length-prefixed frame, as the sibling
//! `goats` project does; the screen plane is raw bytes in length-prefixed
//! chunks on its own reliable stream. Nothing here is a datagram, because a
//! terminal parser is not loss-tolerant.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use iroh::endpoint::{RecvStream, SendStream};

use crate::Error;

/// The wire version, also the ALPN suffix.
pub const PROTOCOL_VERSION: u16 = 1;

/// A frame's length prefix is a big-endian `u32`.
pub const LENGTH_PREFIX_BYTES: usize = 4;

/// The largest control frame either end accepts.
pub const MAX_CONTROL_FRAME: usize = 16 * 1024;

/// The largest chunk of screen bytes either end accepts.
pub const MAX_OUTPUT_CHUNK: usize = 16 * 1024;

/// The largest keyframe a host will send.
pub const MAX_KEYFRAME: usize = 2 * 1024 * 1024;

/// The most input bytes one driver may send in a second.
pub const MAX_INPUT_BYTES_PER_SEC: usize = 16 * 1024;

/// Names are truncated to this many bytes, on a character boundary.
pub const MAX_NAME_BYTES: usize = 24;

/// The most viewers one host accepts besides itself.
pub const MAX_VIEWERS: usize = 8;

/// The name a nameless viewer gets.
pub const DEFAULT_NAME: &str = "viewer";

/// The default name for a join when no custom name is supplied.
///
/// OS user and hostname variables produce `user@host`; if either value is
/// unavailable or empty, the viewer fallback is used. The host still sanitizes
/// the request and applies [`unique_name`] when assigning the canonical name.
pub fn default_join_name() -> String {
    let user = env_value("USER").or_else(|| env_value("USERNAME"));
    let host = env_value("HOSTNAME")
        .or_else(|| env_value("COMPUTERNAME"))
        .or_else(|| env_value("HOST"));
    default_join_name_from(user, host)
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn default_join_name_from(user: Option<String>, host: Option<String>) -> String {
    match (user, host) {
        (Some(user), Some(host)) if !user.trim().is_empty() && !host.trim().is_empty() => {
            format!("{}@{}", user.trim(), host.trim())
        }
        _ => DEFAULT_NAME.to_string(),
    }
}

// The caps are the transport's contract: a change that outgrows a read buffer
// fails the build rather than shipping.
const _: () = {
    assert!(MAX_CONTROL_FRAME < 64 * 1024);
    assert!(MAX_OUTPUT_CHUNK < MAX_KEYFRAME);
    assert!(MAX_NAME_BYTES <= 24);
};

/// The ALPN, carrying the major version so a peer built for another wire fails
/// the QUIC handshake instead of misreading a message.
pub fn alpn() -> Vec<u8> {
    format!("winter-tab/{PROTOCOL_VERSION}").into_bytes()
}

/// What a participant may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The one that owns the pty.
    Host,
    /// A viewer the host has allowed to type.
    Driver,
    /// Everyone else: output only.
    Viewer,
}

/// One person in the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// The canonical name the host assigned.
    pub name: String,
    /// What they may do.
    pub role: Role,
    /// The authenticated endpoint's stable, full display key.
    #[serde(default)]
    pub endpoint: String,
}

/// What a viewer sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientMessage {
    /// The first message: the wire version, the session token and the name the
    /// viewer would like. The name is a request; the host decides.
    Hello {
        version: u16,
        token: [u8; 16],
        name: String,
    },
    /// A request to change the shared size. The host may ignore it.
    Resize { cols: u16, rows: u16 },
    /// The viewer is leaving.
    Bye,
}

/// What the host sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMessage {
    /// The handshake succeeded, with the canonical name, the roster and the
    /// shared size. The output stream follows this message.
    Welcome {
        version: u16,
        name: String,
        roster: Vec<Person>,
        role: Role,
        cols: u16,
        rows: u16,
    },
    /// The roster changed.
    Roster { people: Vec<Person> },
    /// A system line for the console.
    Notice { text: String },
    /// The handshake or a later message was refused.
    Error { message: String },
    /// The host is ending the session.
    Bye { reason: String },
}

/// Writes one framed message.
pub async fn write_frame<T: Serialize>(send: &mut SendStream, message: &T) -> Result<(), Error> {
    let payload = serde_json::to_vec(message).map_err(|error| Error::Encode(error.to_string()))?;
    if payload.len() > MAX_CONTROL_FRAME {
        return Err(Error::FrameTooLarge {
            size: payload.len(),
            max: MAX_CONTROL_FRAME,
        });
    }
    let mut prefix = [0u8; LENGTH_PREFIX_BYTES];
    prefix.copy_from_slice(&(payload.len() as u32).to_be_bytes());
    send.write_all(&prefix).await.map_err(stream)?;
    send.write_all(&payload).await.map_err(stream)?;
    Ok(())
}

/// Reads one framed message, bounds-checking the length before sizing the read.
pub async fn read_frame<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T, Error> {
    let mut prefix = [0u8; LENGTH_PREFIX_BYTES];
    recv.read_exact(&mut prefix).await.map_err(stream)?;
    let length = frame_length(prefix)?;
    let mut payload = vec![0u8; length];
    recv.read_exact(&mut payload).await.map_err(stream)?;
    serde_json::from_slice(&payload).map_err(|error| Error::Decode(error.to_string()))
}

/// The length a frame's prefix names, refusing anything over the cap.
pub fn frame_length(prefix: [u8; LENGTH_PREFIX_BYTES]) -> Result<usize, Error> {
    let size = u32::from_be_bytes(prefix) as usize;
    if size > MAX_CONTROL_FRAME {
        return Err(Error::FrameTooLarge {
            size,
            max: MAX_CONTROL_FRAME,
        });
    }
    Ok(size)
}

/// Writes one chunk of screen bytes.
pub async fn write_chunk(send: &mut SendStream, bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() > MAX_OUTPUT_CHUNK {
        return Err(Error::FrameTooLarge {
            size: bytes.len(),
            max: MAX_OUTPUT_CHUNK,
        });
    }
    let mut prefix = [0u8; LENGTH_PREFIX_BYTES];
    prefix.copy_from_slice(&(bytes.len() as u32).to_be_bytes());
    send.write_all(&prefix).await.map_err(stream)?;
    send.write_all(bytes).await.map_err(stream)?;
    Ok(())
}

/// Reads one chunk of screen bytes.
pub async fn read_chunk(recv: &mut RecvStream) -> Result<Vec<u8>, Error> {
    let mut prefix = [0u8; LENGTH_PREFIX_BYTES];
    recv.read_exact(&mut prefix).await.map_err(stream)?;
    let length = u32::from_be_bytes(prefix) as usize;
    if length > MAX_OUTPUT_CHUNK {
        return Err(Error::FrameTooLarge {
            size: length,
            max: MAX_OUTPUT_CHUNK,
        });
    }
    let mut payload = vec![0u8; length];
    recv.read_exact(&mut payload).await.map_err(stream)?;
    Ok(payload)
}

fn stream(error: impl std::fmt::Display) -> Error {
    Error::Stream(error.to_string())
}

/// Cleans a requested name: control characters out, trimmed, truncated to
/// [`MAX_NAME_BYTES`] on a character boundary. An empty result becomes
/// [`DEFAULT_NAME`], so a viewer always has something to be called.
pub fn sanitize_name(desired: &str) -> String {
    let cleaned = sanitize_text(desired, MAX_NAME_BYTES);
    if cleaned.is_empty() {
        DEFAULT_NAME.to_string()
    } else {
        cleaned
    }
}

/// Cleans text a peer sent: control characters out, trimmed, truncated to `max`
/// bytes on a character boundary.
pub fn sanitize_text(text: &str, max: usize) -> String {
    let mut out = String::new();
    for character in text.trim().chars() {
        if character.is_control() {
            continue;
        }
        if out.len() + character.len_utf8() > max {
            break;
        }
        out.push(character);
    }
    out
}

/// A name no one in `taken` holds, suffixing ` #n` as needed.
pub fn unique_name(desired: &str, taken: &[String]) -> String {
    let base = sanitize_name(desired);
    if !taken.iter().any(|name| name == &base) {
        return base;
    }
    let mut n = 2u32;
    loop {
        let candidate = with_suffix(&base, n);
        if !taken.iter().any(|name| name == &candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn with_suffix(base: &str, n: u32) -> String {
    let suffix = format!(" #{n}");
    let room = MAX_NAME_BYTES.saturating_sub(suffix.len());
    let mut head = String::new();
    for character in base.chars() {
        if head.len() + character.len_utf8() > room {
            break;
        }
        head.push(character);
    }
    if head.is_empty() {
        format!("{DEFAULT_NAME}{suffix}")
    } else {
        format!("{head}{suffix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_trimmed_and_stripped_of_controls() {
        assert_eq!(sanitize_name("  bob  "), "bob");
        assert_eq!(sanitize_name("bo\x1b\x07b"), "bob");
        assert_eq!(sanitize_name("   "), DEFAULT_NAME);
    }

    #[test]
    fn a_name_is_truncated_on_a_character_boundary() {
        let long = "é".repeat(MAX_NAME_BYTES);
        let name = sanitize_name(&long);
        assert!(name.len() <= MAX_NAME_BYTES);
        assert!(name.chars().all(|character| character == 'é'));
    }

    #[test]
    fn a_duplicate_name_gets_a_suffix() {
        let taken = vec!["bob".to_string()];
        assert_eq!(unique_name("bob", &taken), "bob #2");

        let taken = vec!["bob".to_string(), "bob #2".to_string()];
        assert_eq!(unique_name("bob", &taken), "bob #3");
    }

    #[test]
    fn the_default_join_name_uses_the_os_user_and_host() {
        assert_eq!(
            default_join_name_from(Some("ada".to_string()), Some("host".to_string())),
            "ada@host"
        );
    }

    #[test]
    fn the_default_join_name_falls_back_when_os_values_are_missing() {
        assert_eq!(default_join_name_from(None, Some("host".to_string())), DEFAULT_NAME);
        assert_eq!(default_join_name_from(Some("ada".to_string()), None), DEFAULT_NAME);
        assert_eq!(
            default_join_name_from(Some(" ".to_string()), Some("host".to_string())),
            DEFAULT_NAME
        );
    }

    #[test]
    fn a_frame_over_the_cap_is_refused_before_it_is_read() {
        let header = u32::MAX.to_be_bytes();
        assert!(matches!(frame_length(header), Err(Error::FrameTooLarge { .. })));

        let header = 4u32.to_be_bytes();
        assert!(matches!(frame_length(header), Ok(4)));
    }

    #[test]
    fn the_alpn_carries_the_version() {
        assert_eq!(alpn(), format!("winter-tab/{PROTOCOL_VERSION}").into_bytes());
    }
}
