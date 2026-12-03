//! Exercise the ordinary reqwest configuration, including library-only provider selection.
use std::sync::Arc;
use rustls::{ServerConfig, NamedGroup, crypto::aws_lc_rs, pki_types::PrivatePkcs8KeyDer};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

async fn negotiate(classical_only: bool) -> String {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let mut provider = aws_lc_rs::default_provider();
    if classical_only {
        provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    }
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions().unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = tokio_rustls::TlsAcceptor::from(Arc::new(config)).accept(tcp).await.unwrap();
        let group = tls.get_ref().1.negotiated_key_exchange_group().unwrap().name();
        let mut request = [0; 4096];
        assert!(tls.read(&mut request).await.unwrap() > 0, "client closed before sending its request");
        let body = format!("{group:?}");
        tls.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        tls.shutdown().await.unwrap();
        group
    });
    // The shared builder installs the provider before reqwest looks up the process
    // default; it does not replace reqwest's TLS configuration or certificate roots.
    let client = fractal_tls::client_builder()
        .no_proxy()
        .add_root_certificate(reqwest::Certificate::from_der(cert.cert.der()).unwrap())
        .timeout(std::time::Duration::from_secs(10))
        .build().unwrap();
    assert_eq!(rustls::crypto::CryptoProvider::get_default().unwrap().kx_groups[0].name(), NamedGroup::X25519MLKEM768);
    let body = client.get(format!("https://localhost:{}/", address.port())).send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
    let expected = if classical_only { NamedGroup::X25519 } else { NamedGroup::X25519MLKEM768 };
    assert_eq!(server.await.unwrap(), expected);
    assert_eq!(body, format!("{expected:?}"));
    body
}

#[tokio::test]
async fn reqwest_negotiates_hybrid_and_classical_fallback() {
    println!("reqwest PQ handshake: {}", negotiate(false).await);
    println!("reqwest classical-only peer: {}", negotiate(true).await);
}
