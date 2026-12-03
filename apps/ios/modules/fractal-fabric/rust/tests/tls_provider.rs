use std::{sync::Arc, time::Duration};
use iroh::{Endpoint, EndpointAddr, endpoint::presets};
use rustls::{NamedGroup, crypto::aws_lc_rs};

async fn negotiate(classical_only: bool) -> anyhow::Result<()> {
    let mut server_provider = aws_lc_rs::default_provider();
    if classical_only {
        server_provider.kx_groups = vec![aws_lc_rs::kx_group::X25519];
    }
    let server = Endpoint::builder(presets::Minimal)
        .crypto_provider(Arc::new(server_provider))
        .alpns(vec![b"fractal-pq-proof/1".to_vec()])
        .bind().await?;
    let client = Endpoint::builder(presets::Minimal)
        .crypto_provider(Arc::new(aws_lc_rs::default_provider()))
        .bind().await?;
    let port = server.bound_sockets().into_iter().find(|a| a.is_ipv4()).unwrap().port();
    let address = EndpointAddr::new(server.id()).with_ip_addr(([127, 0, 0, 1], port).into());
    let (outgoing, incoming) = tokio::join!(
        client.connect(address, b"fractal-pq-proof/1"),
        async { server.accept().await.unwrap().await }
    );
    let outgoing = outgoing?;
    let incoming = incoming?;
    let expected = if classical_only { NamedGroup::X25519 } else { NamedGroup::X25519MLKEM768 };
    for connection in [&outgoing, &incoming] {
        let data = connection.handshake_data().unwrap().downcast::<noq_proto::crypto::rustls::HandshakeData>().unwrap();
        assert_eq!(data.negotiated_key_exchange_group, Some(expected));
    }
    println!("iroh classical_only={classical_only}: {expected:?}");
    outgoing.close(0u32.into(), b"proof complete");
    client.close().await;
    server.close().await;
    Ok(())
}

#[tokio::test]
async fn iroh_negotiates_hybrid_and_classical_fallback() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        negotiate(false).await?;
        negotiate(true).await
    }).await?
}
