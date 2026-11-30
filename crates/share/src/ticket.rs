//! A ticket: where a session is, and which session it is.
//!
//! The endpoint address is iroh's `EndpointTicket`; the token is a random
//! per-session capability the host checks in `Hello`, so a leaked ticket can be
//! revoked by rotating the token without moving the endpoint.

use iroh::{EndpointAddr, SecretKey};
use iroh_tickets::Ticket as _;
use iroh_tickets::endpoint::EndpointTicket;

use crate::Error;

/// The token's length in bytes.
pub const TOKEN_BYTES: usize = 16;

/// A session's address and its capability token.
#[derive(Debug, Clone)]
pub struct Ticket {
    endpoint: EndpointTicket,
    token: [u8; TOKEN_BYTES],
}

impl Ticket {
    /// A ticket for `endpoint` with a fresh random token.
    pub fn new(endpoint: EndpointAddr) -> Self {
        Self {
            endpoint: EndpointTicket::new(endpoint),
            token: random_token(),
        }
    }

    /// A ticket for `endpoint` with a named token. Tests use this to make a
    /// ticket the host will refuse.
    pub fn with_token(endpoint: EndpointAddr, token: [u8; TOKEN_BYTES]) -> Self {
        Self {
            endpoint: EndpointTicket::new(endpoint),
            token,
        }
    }

    /// The endpoint a viewer dials.
    pub fn endpoint(&self) -> EndpointAddr {
        self.endpoint.endpoint_addr().clone()
    }

    /// The capability token the viewer presents.
    pub fn token(&self) -> [u8; TOKEN_BYTES] {
        self.token
    }

    /// The copy-pasteable form: the endpoint ticket, `#`, and the token in hex.
    pub fn encode(&self) -> String {
        format!("{}#{}", self.endpoint.encode_string(), hex(&self.token))
    }

    /// Parses the form [`encode`](Self::encode) writes.
    pub fn decode(text: &str) -> Result<Self, Error> {
        let (endpoint, token) = text
            .rsplit_once('#')
            .ok_or_else(|| Error::Ticket("a ticket is <endpoint>#<token>".to_string()))?;
        let endpoint = EndpointTicket::decode_string(endpoint).map_err(|error| Error::Ticket(error.to_string()))?;
        let token = unhex(token).ok_or_else(|| Error::Ticket("the token is not 32 hex characters".to_string()))?;
        Ok(Self { endpoint, token })
    }
}

impl std::fmt::Display for Ticket {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.encode())
    }
}

/// Sixteen random bytes, taken from a freshly generated iroh secret.
///
/// The endpoint key is not used for the token itself; a new key is only a
/// convenient source of operating-system randomness already in the tree.
fn random_token() -> [u8; TOKEN_BYTES] {
    let bytes = SecretKey::generate().to_bytes();
    let mut token = [0u8; TOKEN_BYTES];
    token.copy_from_slice(&bytes[..TOKEN_BYTES]);
    token
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        text.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    text
}

fn unhex(text: &str) -> Option<[u8; TOKEN_BYTES]> {
    if text.len() != TOKEN_BYTES * 2 {
        return None;
    }
    let mut bytes = [0u8; TOKEN_BYTES];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let high = (text.as_bytes()[index * 2] as char).to_digit(16)?;
        let low = (text.as_bytes()[index * 2 + 1] as char).to_digit(16)?;
        *byte = ((high << 4) | low) as u8;
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address() -> EndpointAddr {
        EndpointAddr::new(SecretKey::generate().public())
    }

    #[test]
    fn a_ticket_round_trips() {
        let ticket = Ticket::new(address());
        let text = ticket.encode();
        let parsed = Ticket::decode(&text).expect("a ticket");

        assert_eq!(parsed.endpoint().id, ticket.endpoint().id);
        assert_eq!(parsed.token(), ticket.token());
    }

    #[test]
    fn a_short_token_is_refused() {
        let text = format!("{}#abc", EndpointTicket::new(address()).encode_string());
        assert!(matches!(Ticket::decode(&text), Err(Error::Ticket(_))));
    }

    #[test]
    fn a_ticket_without_a_token_is_refused() {
        assert!(matches!(Ticket::decode("not-a-ticket"), Err(Error::Ticket(_))));
    }
}
