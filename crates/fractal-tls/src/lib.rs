//! Select the same hybrid-capable TLS provider for executables and embedded clients.
use std::sync::Once;

/// Install before HTTP, WebSocket or telemetry clients are constructed.
///
/// reqwest 0.12's no-provider features require an installed provider even when
/// rustls has exactly one provider compiled in. Refuse a conflicting process default.
pub fn install_provider() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        }
        let provider = rustls::crypto::CryptoProvider::get_default()
            .expect("TLS provider installation must establish a default");
        assert_eq!(
            provider.kx_groups.first().map(|group| group.name()),
            Some(rustls::NamedGroup::X25519MLKEM768),
            "Fractal requires a TLS provider that prefers hybrid post-quantum key exchange"
        );
    });
}

/// The ordinary reqwest builder with explicit provider initialization, not a TLS override.
#[allow(clippy::disallowed_methods, reason = "This boundary installs the TLS provider before constructing reqwest clients.")]
pub fn client_builder() -> reqwest::ClientBuilder {
    install_provider();
    reqwest::Client::builder()
}

/// The ordinary reqwest client with explicit provider initialization.
#[allow(clippy::disallowed_methods, reason = "This boundary installs the TLS provider before constructing reqwest clients.")]
pub fn client() -> reqwest::Client {
    install_provider();
    reqwest::Client::new()
}
