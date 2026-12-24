//! Philips Hue output: CLIP v2 client, discovery, pairing and the lamp sink
//! (SPEC section 7).

pub mod client;
pub mod color;
pub mod discovery;
pub mod sink;

#[cfg(test)]
pub(crate) mod mock;

pub use client::{Bridge, Group, HueClient, HueError, Light, Pairing};
pub use sink::{Driver, HueHandle, HueSink, spawn_all};

/// reqwest is built without a bundled TLS provider; make ring the process default
/// for clients that use the platform's trust store (the discovery service).
pub(crate) fn ensure_crypto() {
    let _ = provider().install_default();
}

/// ring rather than aws-lc: it builds on Windows without CMake or NASM. Its
/// deprecation is about post-quantum key exchange, which no bridge offers.
#[allow(deprecated)]
pub(crate) fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
