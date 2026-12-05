//! Binding an endpoint: one socket that can host and dial.
//!
//! `Wan` is n0's relays plus DNS discovery, which is what makes a bare ticket
//! dial across networks. `Direct` carries direct addresses only, which is what
//! a test (and a LAN with tickets in hand) needs: no relay, no publishing, no
//! network beyond the link.
//!
//! Every endpoint uses one crypto provider, so the connection between a host and
//! a viewer prefers the hybrid post-quantum key exchange (ADR 094's amendment).

use std::sync::Arc;

use iroh::endpoint::{Endpoint, presets};
use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::{self, kx_group};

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
        .crypto_provider(crypto_provider())
        .alpns(vec![protocol::alpn()])
        .bind()
        .await
        .map_err(|error| Error::Bind(error.to_string()))
}

/// The key exchange groups every Winter endpoint offers, in order.
///
/// `X25519MLKEM768` is TLS 1.3's hybrid group: both sides run ML-KEM-768 and
/// X25519 and combine the secrets, so a recorded session stays confidential as
/// long as either half holds. Putting it first makes a Winter-to-Winter
/// connection negotiate it, which is the harvest-now-decrypt-later case the
/// NSA's CNSA 2.0 guidance names (ADR 094's amendment).
///
/// The classical groups stay, after it, because n0's relays and discovery do
/// not offer ML-KEM yet: the hybrid is preferred, not forced, and the same
/// provider serves the relay's TLS.
fn crypto_provider() -> Arc<CryptoProvider> {
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups = vec![
        kx_group::X25519MLKEM768,
        kx_group::X25519,
        kx_group::SECP256R1,
        kx_group::SECP384R1,
    ];
    Arc::new(provider)
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup;

    use super::*;

    #[test]
    fn the_endpoint_prefers_the_hybrid_post_quantum_group() {
        let provider = crypto_provider();
        let names: Vec<NamedGroup> = provider.kx_groups.iter().map(|group| group.name()).collect();

        assert_eq!(
            names.first().copied(),
            Some(NamedGroup::X25519MLKEM768),
            "the hybrid is offered first: {names:?}"
        );
        assert!(
            names.contains(&NamedGroup::X25519),
            "a classical group stays for peers and relays without ML-KEM: {names:?}"
        );
    }
}
