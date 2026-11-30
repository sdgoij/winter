//! Binding an endpoint: one socket that can host and dial.
//!
//! `Wan` is n0's relays plus DNS discovery, which is what makes a bare ticket
//! dial across networks. `Direct` carries direct addresses only, which is what
//! a test (and a LAN with tickets in hand) needs: no relay, no publishing, no
//! network beyond the link.

use iroh::endpoint::{Endpoint, presets};

use crate::{Error, protocol};

/// How far an endpoint can reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// n0's public relays and DNS lookup.
    Wan,
    /// Direct addresses only.
    Direct,
}

/// Binds an endpoint that speaks the tab-sharing ALPN.
pub async fn bind(reach: Reach) -> Result<Endpoint, Error> {
    let builder = match reach {
        Reach::Wan => Endpoint::builder(presets::N0),
        Reach::Direct => Endpoint::builder(presets::Minimal),
    };
    builder
        .alpns(vec![protocol::alpn()])
        .bind()
        .await
        .map_err(|error| Error::Bind(error.to_string()))
}
