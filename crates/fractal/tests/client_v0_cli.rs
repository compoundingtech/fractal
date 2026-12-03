#![cfg(unix)]

use fractal_daemon::MissionsStore;
use fractal_daemon::LimitsStore;
use fractal_daemon::SeatsStore;
use fractal_daemon::SeatsStoreCore;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Arc;

use serde_json::Value;
use sha2::{Digest as _, Sha256};
use fractal_daemon::api::AppState;
use fractal_daemon::model::{AttentionRequest, ClaimInput, IntentInput, MissionRunRequest};
use fractal_daemon::store::Store;
use tokio::sync::{Notify, watch};

fn test_state(root: &Path) -> AppState {
    AppState {
        browser_pairing_login: None,
        seat_admission: Default::default(),
        owning_person: None,
        store: Arc::new(Store::open_memory("client-v0-cli").unwrap()),
        notify: Arc::new(Notify::new()),
        event_notify: watch::channel(0_u64).0,
        node: "client-v0-cli".into(),
        api_socket: root.join("api.sock"),
        state_dir: root.to_path_buf(),
        pty_root: root.join("pty"),
        pty_binary: PathBuf::from("pty"),
        fleet_id: None,
        configured_peers: vec!["offline-peer".into()],
        client_relay: None,
        native_session_home: None,
        planner_default: fractal_daemon::model::PlannerSpec::default(),
        harness_question_sink: None,
        assistant_receipts: Default::default(),
        private_notes: Default::default(),
    }
}

#[tokio::test]
async fn sender_outcome_fixtures_render_raw_status_and_delivery_reason() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let cases: Value = serde_json::from_str(include_str!(
        "../../../docs/st3/client-v0/fixtures/message-sender-outcomes.json")).unwrap();
    let mut messages = cases["items"].as_array().unwrap().clone();
    messages.push(serde_json::json!({
        "id":"message/stopped-recipient", "from":"person/sender", "to":"agent/stopped-recipient",
        "content":"waiting for startup", "state":"sent", "status_from":null
    }));
    for message in &messages {
        let phase = message["state"].as_str().unwrap();
        let reason = match phase {
            "sent" => "recipient stopped; queued message will be delivered when it starts",
            "expired" => "cutoff-uncertain-attempt",
            "delivered" => "the native transport accepted the message; waiting for recipient read",
            "read" => "the recipient has read the message",
            _ => panic!("unexpected fixture state"),
        };
        let case = serde_json::json!({
            "id":message["id"], "subject":message["id"], "from":message["from"], "to":message["to"],
            "content":message["content"], "created_index":1, "status":phase, "status_from":message["status_from"],
            "delivery":{"phase":phase, "state":match phase { "sent" => "waiting", "delivered" => "pending", _ => phase }, "reason":reason}
        });
        for list in [false, true] {
            for json in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let socket = root.path().join("sender.sock");
                let listener = tokio::net::UnixListener::bind(&socket).unwrap();
                let response = if list {
                    serde_json::json!({"items":[case], "limit":100, "has_more":false, "next_cursor":null})
                } else { case.clone() };
                let response = serde_json::json!({"api_version":"fractal.v1", "value":response}).to_string();
                let server = tokio::spawn(async move {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                        let mut byte = [0];
                        assert_eq!(stream.read(&mut byte).await.unwrap(), 1);
                        request.push(byte[0]);
                    }
                    stream.write_all(format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        response.len(), response).as_bytes()).await.unwrap();
                });
                let args = if list { vec!["conversations", "ls", "agent/sender"] }
                    else { vec!["conversations", "status", case["id"].as_str().unwrap()] };
                let output = if json { run_cli(&socket, &args).await }
                    else { run_cli_human(&socket, &args).await };
                assert!(output.status.success(), "{}", failure(&output));
                if json {
                    let value = value(&output);
                    if list { assert_eq!(value[0]["status"], case["status"]); }
                    else { assert_eq!(value["delivery"], case["delivery"]); }
                } else {
                    let text = String::from_utf8(output.stdout).unwrap();
                    assert!(text.contains(case["status"].as_str().unwrap()), "{text}");
                    if !list {
                        assert!(text.contains(case["delivery"]["reason"].as_str().unwrap()), "{text}");
                    } else {
                        assert!(!text.contains("unknown"), "{text}");
                    }
                }
                server.await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn ordinary_agent_list_and_tree_cli_send_no_freshness_barrier() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    for (args, path) in [
        (vec!["agents", "ls", "--limit", "5"], "/v1/client/agents?limit=5"),
        (vec!["agents", "tree", "--limit", "5"], "/v1/client/agents?limit=5"),
        (vec!["agents", "ls", "--limit", "5", "--status", "running"],
            "/v1/client/agents?limit=5&status=running"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("roster.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut byte = [0];
                assert_eq!(stream.read(&mut byte).await.unwrap(), 1);
                request.push(byte[0]);
            }
            let response = serde_json::json!({
                "api_version":"st3.client.v0", "request_id":"request/plain-roster",
                "snapshot":{"id":"snapshot/old", "host_id":"host/fixture", "store_index":1,
                    "projection_version":"client-projection.v0", "created_at":"2026-10-16T00:00:00Z"},
                "value":{"kind":"page", "collection":"agents", "filters":{}, "items":[],
                    "page":{"limit":5, "has_more":false}}
            }).to_string();
            stream.write_all(format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                response.len(), response).as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap().lines().next().unwrap().to_owned()
        });
        let mut command = fractal_daemon::test_support::async_command(test_bin!("fractal-fixture"));
        command.kill_on_drop(true).env_remove("ST_AGENT").env_remove("ST_MISSION_RUN")
            .args(["--endpoint", socket.to_str().unwrap(), "--daemon-wait", "0", "--json"])
            .args(args);
        let output = tokio::time::timeout(std::time::Duration::from_secs(10), command.output())
            .await.expect("a plain listing must not wait for another publication").unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(server.await.unwrap(), format!("GET {path} HTTP/1.1"));
    }
}

#[tokio::test]
async fn devices_complete_needs_no_daemon_config_and_never_prints_or_loses_secrets() {
    use ring::{
        rand::SystemRandom,
        signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, Ed25519KeyPair},
    };
    use fractal_client::{Client, Fence, MessageSendParameters, PersonPairingBegin, device::Profile};
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Stdio;
    let root = tempfile::tempdir().unwrap();
    let state = test_state(root.path());
    state
        .store
        .bind_fleet("3c9a1f2e-8b7d-4e6c-a5f4-1d2e3c4b5a69")
        .unwrap();
    state
        .store
        .set_node_key(Arc::new(
            smallclaims::fleet::MemberKey::generate().unwrap().0,
        ))
        .unwrap();
    let socket = root.path().join("st3.sock");
    let served = socket.clone();
    let app = fractal_daemon::api::router(state.clone());
    let local_server = tokio::spawn(async move { fractal_daemon::api::serve_unix(&served, app).await });
    for _ in 0..200 {
        if tokio::net::UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let local = Client::unix_as(&socket, "person/avery");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = fractal_daemon::api::fabric_router(state.clone());
    let http_server = tokio::spawn(async move { axum::serve(listener, app).await });
    let config = root.path().join("config");
    std::fs::create_dir_all(config.join("st3")).unwrap();
    std::fs::set_permissions(config.join("st3"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(config.join("st3/config.toml"), "invalid local config [").unwrap();
    let profile = root.path().join("device/profile.json");
    let run = |args: Vec<String>, code: String| {
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            let mut command =
                fractal_daemon::test_support::command(test_bin!("fractal-fixture"));
            let mut child = command
                .env("XDG_CONFIG_HOME", config)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            writeln!(child.stdin.take().unwrap(), "{code}").unwrap();
            child.wait_with_output().unwrap()
        })
    };
    for algorithm in ["ed25519", "p256"] {
        for import in [false, true] {
            let challenge = local.pairing_begin_person(&PersonPairingBegin { api_version: fractal_client::API_VERSION.into(),
            device_name: "CLI device".into(),
            person_id: "person/avery".into(),
            full_control: Some(true),
            scopes: None, fabric_gateway: None, })
                .await
                .unwrap()
                .value;
            let mut args = vec![
                "--json".into(),
                "devices".into(),
                "complete".into(),
                base.clone(),
                challenge.pairing_id.clone(),
                "--profile".into(),
                profile.to_str().unwrap().into(),
                "--algorithm".into(),
                algorithm.into(),
                "--fingerprint".into(),
                challenge.person_root_fingerprint.clone().unwrap(),
            ];
            let key_file = root.path().join("import.der");
            let key_bytes = if import {
                let document = if algorithm == "ed25519" {
                    Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap()
                } else {
                    EcdsaKeyPair::generate_pkcs8(
                        &ECDSA_P256_SHA256_FIXED_SIGNING,
                        &SystemRandom::new(),
                    )
                    .unwrap()
                };
                std::fs::write(&key_file, document.as_ref()).unwrap();
                std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600))
                    .unwrap();
                args.extend(["--key-file".into(), key_file.to_str().unwrap().into()]);
                Some(document.as_ref().to_vec())
            } else {
                None
            };
            let previous = std::fs::read(&profile).ok();
            let mut missing_pin = args.clone();
            let pin_option = missing_pin.iter().position(|arg| arg == "--fingerprint").unwrap();
            missing_pin.drain(pin_option..pin_option + 2);
            let missing = run(missing_pin, challenge.code.clone()).await.unwrap();
            assert!(!missing.status.success());
            assert!(String::from_utf8_lossy(&missing.stderr).contains("fingerprint"));
            assert_eq!(std::fs::read(&profile).ok(), previous);
            let mut conflicting = args.clone();
            conflicting.push("--unpinned".into());
            let conflict = run(conflicting, challenge.code.clone()).await.unwrap();
            assert!(!conflict.status.success());
            assert_eq!(std::fs::read(&profile).ok(), previous);
            let mut blocked_args = args.clone();
            blocked_args[3] = "http://203.0.113.1".into();
            let blocked = run(blocked_args, challenge.code.clone()).await.unwrap();
            assert!(!blocked.status.success());
            assert!(String::from_utf8_lossy(&blocked.stderr).contains("--allow-public-http"));
            assert_eq!(std::fs::read(&profile).ok(), previous);
            if import {
                args.push("--allow-public-http".into());
            }
            let refused = run(args.clone(), "wrong-code".into()).await.unwrap();
            assert!(!refused.status.success());
            assert!(
                String::from_utf8_lossy(&refused.stderr)
                    .contains("invalid, expired, or already used")
            );
            assert_eq!(std::fs::read(&profile).ok(), previous);
            let output = run(args.clone(), challenge.code.clone()).await.unwrap();
            let receipt = value(&output);
            assert_eq!(receipt["kind"], "device-paired");
            assert_eq!(receipt["person_id"], "person/avery");
            assert_eq!(
                std::fs::metadata(&profile).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let loaded = Profile::load(&profile).unwrap().unwrap();
            assert_eq!(loaded.devices[0].allow_public_http, import);
            assert!(String::from_utf8_lossy(&output.stderr).contains("must already be an encrypted path"));
            assert_eq!(
                receipt["signing_key"],
                loaded.devices[0]
                    .signing_key
                    .as_ref()
                    .unwrap()
                    .public_key()
                    .unwrap()
            );
            for stream in [&output.stdout, &output.stderr] {
                assert!(
                    !String::from_utf8_lossy(stream)
                        .contains(&loaded.devices[0].session.credential)
                );
                assert!(!String::from_utf8_lossy(stream).contains("pkcs8"));
            }
            if let Some(bytes) = key_bytes {
                assert_eq!(std::fs::read(&key_file).unwrap(), bytes);
            }
            let saved = std::fs::read(&profile).unwrap();
            assert!(!run(args, challenge.code).await.unwrap().status.success());
            assert_eq!(std::fs::read(&profile).unwrap(), saved);
            let client = loaded.clients().unwrap().pop().unwrap();
            let snapshot = client.capabilities().await.unwrap().snapshot.id;
            let idem = format!("cli-device-proof-{algorithm}-{import}");
            let result = client
                .message_send(
                    format!("action/{idem}"),
                    idem,
                    Fence {
                        snapshot_id: snapshot,
                        ..Fence::default()
                    },
                    MessageSendParameters {
                        to: "agent/alder".into(),
                        content: "CLI signature proof".into(),
                        title: None,
                        in_reply_to: None,
                        session_id: None,
                        tags: vec![],
                        kind: fractal_client::MessageKind::Wake,
                        attachments: vec![],
                        signature: None,
                    },
                )
                .await
                .unwrap();
            let subject = result
                .value
                .affected_ids
                .iter()
                .find(|id| id.starts_with("message/"))
                .unwrap();
            let claim = state
                .store
                .latest_claim(subject, Some("message.sent"))
                .unwrap()
                .unwrap();
            state.store.replication_snapshot().unwrap();
            assert_eq!(
                state.store.claim_signature(&claim.id).unwrap().unwrap().key,
                receipt["signing_key"]
            );
            assert_eq!(
                state.store.claim_verdict(&claim.id).unwrap(),
                smallclaims::principal::Verdict::Verified
            );
        }
    }
    let tag_reader_scopes = vec!["read.projections".to_owned(), "read.glasses".to_owned(), "read.arrangements".to_owned()];
    for json in [false, true] {
        let challenge = local.pairing_begin_person(&PersonPairingBegin {
            api_version: fractal_client::API_VERSION.into(), device_name: "Tag reader".into(),
            person_id: "person/avery".into(), full_control: None,
            scopes: Some(tag_reader_scopes.clone()), fabric_gateway: None,
        }).await.unwrap().value;
        let mut args = vec![
            "devices".into(), "complete".into(), base.clone(), challenge.pairing_id,
            "--profile".into(), profile.to_str().unwrap().into(),
            "--fingerprint".into(), challenge.person_root_fingerprint.unwrap(),
        ];
        if json { args.push("--json".into()); }
        let output = run(args, challenge.code).await.unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        if json {
            assert_eq!(value(&output)["scopes"], serde_json::json!(tag_reader_scopes));
        } else {
            assert!(String::from_utf8_lossy(&output.stdout).contains(
                "Granted scopes: read.projections, read.glasses, read.arrangements"
            ));
            assert!(!String::from_utf8_lossy(&output.stdout).contains("terminal.read"));
        }
    }
    let challenge = local.pairing_begin_person(&PersonPairingBegin { api_version: fractal_client::API_VERSION.into(),
    device_name: "Display".into(),
    person_id: "person/avery".into(),
    full_control: None,
    scopes: None, fabric_gateway: None, })
        .await
        .unwrap()
        .value;
    let args = vec![
        "devices".into(),
        "complete".into(),
        base.replace("127.0.0.1", "localhost"),
        challenge.pairing_id,
        "--fingerprint".into(),
        challenge.person_root_fingerprint.unwrap(),
    ];
    let output = run(args, challenge.code).await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The default profile works beside non-secret configuration without chmod-ing its directory.
    let default_profile = config.join("st3/stui-devices.json");
    let loaded = Profile::load(&default_profile).unwrap().unwrap();
    assert_eq!(std::fs::metadata(&default_profile).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(config.join("st3")).unwrap().permissions().mode() & 0o777, 0o755);
    assert!(loaded.devices[0].signing_key.is_none());
    assert!(!loaded.devices[0].allow_public_http);
    assert!(loaded.devices[0].session.device_key_chain.is_empty());
    assert!(loaded.devices[0].person_root_fingerprint.is_some());
    let challenge = local.pairing_begin_person(&PersonPairingBegin { api_version: fractal_client::API_VERSION.into(), device_name: "Explicit unpinned CLI".into(),
    person_id: "person/avery".into(), full_control: Some(true), scopes: None, fabric_gateway: None, }).await.unwrap().value;
    let unpinned_profile = root.path().join("unpinned/devices.json");
    let output = run(vec!["devices".into(), "complete".into(), base.clone(), challenge.pairing_id,
        "--unpinned".into(), "--profile".into(), unpinned_profile.to_str().unwrap().into()], challenge.code).await.unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stderr).contains("UNPINNED PAIRING"));
    assert!(Profile::load(&unpinned_profile).unwrap().unwrap().devices[0].person_root_fingerprint.is_none());
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains(&loaded.devices[0].session.credential)
    );
    local_server.abort();
    http_server.abort();
}

async fn run_cli(socket: &Path, args: &[&str]) -> Output {
    run_cli_mode(socket, true, args).await
}

async fn run_cli_human(socket: &Path, args: &[&str]) -> Output {
    run_cli_mode(socket, false, args).await
}

async fn run_cli_mode(socket: &Path, json: bool, args: &[&str]) -> Output {
    let binary = test_bin!("fractal-fixture").to_path_buf();
    let socket = socket.to_path_buf();
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        let mut command = fractal_daemon::test_support::command(binary);
        // These are operator commands. A harness running the suite must not lend its own seat
        // identity, which scopes `work ls` and fences agent actors.
        command.env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
            .env_remove("ST_MISSION_RUN")
            .arg("--endpoint")
            .arg(socket);
        if json {
            command.arg("--json");
        }
        command.args(args).output().unwrap()
    })
    .await
    .unwrap()
}

async fn run_cli_with_agent_env(socket: &Path, agent: &str, args: &[&str]) -> Output {
    let binary = test_bin!("fractal-fixture").to_path_buf();
    let socket = socket.to_path_buf();
    let agent = agent.to_owned();
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        fractal_daemon::test_support::command(binary)
            .arg("--endpoint")
            .arg(socket)
            .arg("--json")
            .args(args)
            .env("ST_AGENT", agent)
            .output()
            .unwrap()
    })
    .await
    .unwrap()
}

/// Human detail output with each `UPDATED` age blanked. Two CLI runs render that age against
/// their own clocks, so it can read `now` in one and `1s ago` in the next.
fn without_ages(stdout: &[u8]) -> String {
    String::from_utf8_lossy(stdout)
        .lines()
        .map(|line| if line.starts_with("UPDATED ") { "UPDATED" } else { line })
        .collect::<Vec<_>>()
        .join("\n")
}

fn value(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "decode CLI JSON: {error}; stdout={}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[test]
fn person_admission_exception_is_local_reversible_and_never_spawns_the_producer() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let producer = root.path().join("omp");
    let marker = root.path().join("producer-called");
    std::fs::write(&producer, format!("#!/bin/sh\nprintf called > '{}'\nexit 1\n", marker.display())).unwrap();
    std::fs::set_permissions(&producer, std::fs::Permissions::from_mode(0o700)).unwrap();
    let run = |action: &str, agent: bool| {
        let mut command = std::process::Command::new(test_bin!("fractal-unstamped"));
        command.env_remove("ST_AGENT").env_remove("FRACTAL_AGENT").env_remove("ST_MISSION_RUN")
            .arg("--json").args(["admission", action, "omp", "--binary"])
            .arg(&producer).arg("--state-dir").arg(root.path().join("state"));
        if action == "override" { command.args(["--reason", "local offline probe exception"]); }
        if agent { command.env("ST_AGENT", "agent/fixture/worker"); }
        command.output().unwrap()
    };
    let refused = run("override", true);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("person's terminal"));
    assert!(!root.path().join("state").exists());
    let output = run("override", false);
    let result = value(&output);
    assert_eq!(result["overridden"], true);
    let record = PathBuf::from(result["record"].as_str().unwrap());
    assert!(record.starts_with(root.path().join("state/drivers/sessions/harness-admission")));
    let bytes = std::fs::read(&record).unwrap();
    let exception: Value = serde_json::from_slice(&bytes).unwrap();
    let (_, extension) = fractal_daemon::hooks::FILES.iter().find(|(name, _)| *name == "omp-channel.ts").unwrap();
    assert_eq!(exception["identity"]["adapterDigest"], format!("{:x}", Sha256::digest(extension)));
    assert!(exception.get("measurements").is_none());
    assert_eq!(std::fs::metadata(&record).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(value(&run("revoke", false))["overridden"], false);
    assert!(!record.exists());
    assert!(!marker.exists(), "the exception commands run neither --version nor the native probe");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_lane_cli_prints_the_slice_the_runtime_gives_the_seat() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let source = "version 2\nagent \"garden/builder\" { workspace \"/work/builder\"; command \"true\" }\n";
    let intent = fractal_daemon::graph::parse_intent(source, state.store.origin()).unwrap();
    state.store.apply_internal(&intent, source).unwrap();
    let (desired, _) = state.store.desired_subject_with_writer("agent/garden/builder").unwrap().unwrap();
    let slice = fractal_runtime::seat_slice(&desired.member.unwrap().runtime_id);
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state))
            .await
            .unwrap();
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let human = run_cli_human(&socket, &["agents", "lane", "garden/builder"]).await;
    assert!(human.status.success(), "{human:?}");
    assert_eq!(String::from_utf8_lossy(&human.stdout), format!("{slice}\n"));
    // The JSON st-test reads (scripts/st-test seat_lane): the slice at the top level.
    let json = value(&run_cli(&socket, &["agents", "lane", "agent/garden/builder"]).await);
    assert_eq!(json["slice"], slice.as_str(), "{json}");
    assert_eq!(json["agent"], "agent/garden/builder");
    // And the lane's sccache server, which st-test gives a check it puts in the lane.
    assert!(json.get("sccache_server_uds").is_some(), "{json}");
    let missing = run_cli_human(&socket, &["agents", "lane", "garden/nobody"]).await;
    assert!(!missing.status.success(), "{missing:?}");
    server.abort();
}

async fn serve_for_test(socket: &Path, router: axum::Router) -> tokio::task::JoinHandle<()> {
    let server_socket = socket.to_path_buf();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, router).await.unwrap();
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    server
}

#[tokio::test]
async fn bound_work_link_thread_cli_attaches_exact_pending_episode_without_reopening() {
    use fractal_daemon::store::thread_metadata::{self, Edit};

    let root = tempfile::tempdir().unwrap();
    let state = test_state(root.path());
    state.store.configure_thread_write_rollout([]);
    let person = "person/avery";
    let agent = "agent/garden/reviewer";
    let thread = "thread/worker";
    let source = "version 2\nagent \"garden/reviewer\" { workspace \"/work/garden\"; harness \"omp\" {} }\n";
    let intent = fractal_daemon::graph::parse_intent(source, state.store.origin()).unwrap();
    state.store.apply_internal(&intent, source).unwrap();
    thread_metadata::apply(
        &state.store, person, thread, "create-link-cli",
        Edit::Create { agent, title: "Worker tests" },
    ).unwrap();
    let observed_revision = thread_metadata::summary(&state.store, person, thread).unwrap().revision;
    let (closed, _) = thread_metadata::apply(
        &state.store, person, thread, "close-link-cli", Edit::Close { revision: &observed_revision },
    ).unwrap();
    let socket = root.path().join("thread-link.sock");
    let app = fractal_daemon::api::router(state.clone());
    #[cfg(target_os = "linux")]
    let server = {
        let listening = socket.clone();
        let discovery = root.path().join("discover.sock");
        let store = state.store.clone();
        let (ready, waiting) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            fractal_daemon::api::serve_unix_bound_with_ready(
                &listening, &discovery, app, store, move || { let _ = ready.send(()); },
            ).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting).await.unwrap().unwrap();
        server
    };
    #[cfg(not(target_os = "linux"))]
    let server = serve_for_test(
        &socket, app.layer(axum::Extension(fractal_daemon::api::BoundAgent(agent.into()))),
    ).await;
    let ask = value(&run_cli_with_agent_env(&socket, agent, &[
        "work", "ask", "--as", agent, "--for", person,
        "--title", "Check the latest result", "--reason", "Can we proceed?",
        "--idempotency-key", "link-cli-fresh-ask",
    ]).await);
    let ask_id = ask["subject"].as_str().unwrap();
    let trace = run_cli_with_agent_env(&socket, agent, &["trace", "show", ask_id]).await;
    assert!(trace.status.success(), "{trace:?}");
    let ask_claim = String::from_utf8(trace.stdout).unwrap().lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|claim| claim["kind"] == "work.person-asked").unwrap();
    let episode = ask_claim["id"].as_str().unwrap();
    let before = state.store.latest_claim_id(ask_id).unwrap();

    let link = |episode, actor| [
        "work", "link-thread", ask_id, "--thread", thread, "--episode", episode, "--as", actor,
    ];
    let wrong = run_cli_with_agent_env(&socket, agent, &link("claim/other-episode", agent)).await;
    assert!(!wrong.status.success(), "{wrong:?}");
    let wrong_actor = run_cli_with_agent_env(&socket, agent, &link(episode, "agent/garden/other")).await;
    assert!(!wrong_actor.status.success(), "{wrong_actor:?}");
    let first = value(&run_cli_with_agent_env(&socket, agent, &link(episode, agent)).await);
    let retry = value(&run_cli_with_agent_env(&socket, agent, &link(episode, agent)).await);
    assert_eq!(first["status"], "completed");
    assert_eq!(first["operation_id"], retry["operation_id"]);
    let link_id = fractal_daemon::store::thread_links::ask_link_subject(ask_id, episode).unwrap();
    let links = state.store.claims_for(&link_id, Some("thread.ask-linked")).unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].body["fields"]["ask_episode"], episode);
    assert_eq!(state.store.latest_claim_id(ask_id).unwrap(), before);
    assert_eq!(state.store.latest_claim_id(thread).unwrap().as_deref(), Some(closed.id.as_str()));
    let reply = value(&run_cli_with_agent_env(&socket, agent, &[
        "conversations", "reply-in-thread", thread, "--body", "Worker tests passed.",
        "--idempotency-key", "link-cli-thread-reply",
    ]).await);
    let message_id = reply["affected_ids"][1].as_str().unwrap();
    let sent = state.store.claims_for(message_id, Some("message.sent")).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].actor.as_deref(), Some(agent));
    assert_eq!(sent[0].body["fields"]["thread_id"], thread);
    assert_eq!(state.store.latest_claim_id(ask_id).unwrap(), before);
    assert_eq!(state.store.latest_claim_id(thread).unwrap().as_deref(),
        Some(closed.id.as_str()));
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clients_cli_reports_its_fractal_machine_version() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let server = serve_for_test(&socket, fractal_daemon::api::router(test_state(root.path()))).await;
    let listed = value(&run_cli(&socket, &["clients"]).await);
    let version = value(&run_cli(&socket, &["--version"]).await);
    let expected = format!("fractal {}", version["machine_version"].as_str().unwrap());
    let items = listed["value"]["items"].as_array().unwrap();
    assert!(
        items.iter().any(|item| item["client"].as_str() == Some(expected.as_str())),
        "{listed}"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_burst_cli_answers_none_where_the_agent_holds_no_lane_and_only_the_agent_asks() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let source = "version 2\nagent \"garden/builder\" { workspace \"/work/builder\"; command \"true\"; capacity cores=2 memory=\"4G\" }\n";
    let intent = fractal_daemon::graph::parse_intent(source, state.store.origin()).unwrap();
    state.store.apply_internal(&intent, source).unwrap();
    let server = serve_for_test(&socket, fractal_daemon::api::router(state)).await;
    let burst = |actor: &'static str| ["agents", "burst", "garden/builder", "--cores", "8", "--memory", "24G", "--reason", "st-test", "--as", actor];
    // The holder's protocol (scripts/st-test lane_burst): one line, and a host without lanes holds none.
    let none = run_cli_human(&socket, &burst("agent/garden/builder")).await;
    assert!(none.status.success(), "{none:?}");
    assert_eq!(String::from_utf8_lossy(&none.stdout), "none lanes are off on this host\n");
    let other = run_cli_human(&socket, &burst("agent/garden/other")).await;
    assert!(!other.status.success(), "{other:?}");
    assert!(String::from_utf8_lossy(&other.stderr).contains("only agent/garden/builder asks for its own lane burst"), "{other:?}");
    let person = run_cli_human(&socket, &burst("person/operator")).await;
    assert!(!person.status.success(), "{person:?}");
    assert!(String::from_utf8_lossy(&person.stderr).contains("only an agent acts here"), "{person:?}");
    server.abort();
    // A daemon from before bursts has no route: an empty 404, which the holder reads as none.
    let older = root.path().join("older.sock");
    let server = serve_for_test(&older, axum::Router::new()).await;
    let none = run_cli_human(&older, &burst("agent/garden/builder")).await;
    assert!(none.status.success(), "{none:?}");
    assert_eq!(String::from_utf8_lossy(&none.stdout), "none this host's daemon has no lane bursts\n");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_burst_cli_renews_as_held_and_says_lost_gives_back_and_fails_once_a_grant_is_not_renewed() {
    use std::sync::Mutex;
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    // A daemon that grants with a 3 s lease, then answers the holder's renewal as a new ask, as a
    // daemon that restarted and no longer finds the burst in the seat's slice does.
    let asks = Arc::new(Mutex::new(Vec::<Value>::new()));
    let released = Arc::new(Mutex::new(0));
    let (posted, deleted) = (asks.clone(), released.clone());
    let router = axum::Router::new().route("/v1/agents/lane/burst", axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
        let asks = posted.clone();
        async move {
            let mut asks = asks.lock().unwrap();
            asks.push(body);
            let value = if asks.len() == 1 {
                serde_json::json!({"state": "granted", "lease_secs": 3})
            } else {
                serde_json::json!({"state": "waiting", "why": "burst lane for agent/garden/builder waits behind agent/garden/other", "lease_secs": 3})
            };
            axum::Json(serde_json::json!({"api_version": "st3.v1", "value": value}))
        }
    }).delete(move || {
        let released = deleted.clone();
        async move {
            *released.lock().unwrap() += 1;
            axum::Json(serde_json::json!({"api_version": "st3.v1", "value": {"released": true}}))
        }
    }));
    let server = serve_for_test(&socket, router).await;
    let binary = test_bin!("fractal-fixture").to_path_buf();
    let holder = tokio::task::spawn_blocking(move || {
        let mut command = fractal_daemon::test_support::command(binary);
        command.env_remove("ST_AGENT").env_remove("FRACTAL_AGENT").env_remove("ST_MISSION_RUN")
            .arg("--endpoint").arg(&socket)
            .args(["agents", "burst", "garden/builder", "--cores", "8", "--memory", "24G", "--reason", "st-test", "--as", "agent/garden/builder"])
            // Its stdin stays open, as st-test's does while the run holds the burst.
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take();
        let output = child.wait_with_output().unwrap();
        drop(stdin);
        output
    });
    let output = tokio::time::timeout(std::time::Duration::from_secs(60), holder).await.expect("the holder ends by itself").unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout),
        "granted 8 24G\nlost burst lane for agent/garden/builder waits behind agent/garden/other\n", "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("lane burst lost"), "{output:?}");
    let asks = asks.lock().unwrap();
    assert_eq!(asks.iter().map(|ask| ask["held"].clone()).collect::<Vec<_>>(), [Value::Bool(false), Value::Bool(true)]);
    assert_eq!(*released.lock().unwrap(), 1);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_burst_cli_s_held_renewal_reaches_a_restarted_daemon_well_inside_the_lease_and_a_failed_one_is_retried_soon() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    // Each daemon records when each ask reached it. The first grants with a 30 s lease (a renewal
    // every 10 s); the one after the restart fails the first renewal it hears and grants the next.
    type Asks = Arc<Mutex<Vec<(Instant, Value)>>>;
    let daemon = |asks: Asks, released: Arc<Mutex<u32>>, fail_first: bool| {
        axum::Router::new().route("/v1/agents/lane/burst", axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let asks = asks.clone();
            async move {
                let mut asks = asks.lock().unwrap();
                asks.push((Instant::now(), body));
                if fail_first && asks.len() == 1 {
                    return (axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(serde_json::json!({"code": "fixture-starting", "message": "the daemon is still starting"})));
                }
                (axum::http::StatusCode::OK, axum::Json(serde_json::json!({"api_version": "st3.v1",
                    "value": {"state": "granted", "lease_secs": 30}})))
            }
        }).delete(move || {
            let released = released.clone();
            async move {
                *released.lock().unwrap() += 1;
                axum::Json(serde_json::json!({"api_version": "st3.v1", "value": {"released": true}}))
            }
        }))
    };
    let (before, after) = (Asks::default(), Asks::default());
    let released = Arc::new(Mutex::new(0));
    let first = serve_for_test(&socket, daemon(before.clone(), released.clone(), false)).await;
    let mut command = fractal_daemon::test_support::command(test_bin!("fractal-fixture"));
    command.env_remove("ST_AGENT").env_remove("FRACTAL_AGENT").env_remove("ST_MISSION_RUN")
        .arg("--endpoint").arg(&socket)
        .args(["agents", "burst", "garden/builder", "--cores", "8", "--memory", "24G", "--reason", "st-test", "--as", "agent/garden/builder"])
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let stdin = child.stdin.take();
    let until = |asks: Asks, count: usize| async move {
        tokio::time::timeout(Duration::from_secs(40), async {
            while asks.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("the holder asks");
    };
    until(before.clone(), 1).await;
    let granted_at = before.lock().unwrap()[0].0;
    // The daemon restarts: its socket goes away before the holder's first renewal is due and is
    // back two seconds after it, so that renewal meets a missing socket.
    first.abort();
    let _ = std::fs::remove_file(&socket);
    tokio::time::sleep((granted_at + Duration::from_secs(12)).saturating_duration_since(Instant::now())).await;
    let second = serve_for_test(&socket, daemon(after.clone(), released.clone(), true)).await;
    let listening = Instant::now();
    until(after.clone(), 2).await;
    drop(stdin);
    let output = tokio::task::spawn_blocking(move || child.wait_with_output().unwrap()).await.unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "granted 8 24G\n", "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("WARN renewing the lane burst"), "{output:?}");
    assert_eq!(before.lock().unwrap().len(), 1, "the first daemon heard only the ask");
    let after = after.lock().unwrap();
    assert!(after.iter().all(|(_, ask)| ask["held"] == Value::Bool(true)), "{after:?}");
    // The renewal that met the missing socket waits for it and reaches the new daemon at once.
    let reconnect = after[0].0.saturating_duration_since(listening);
    assert!(reconnect < Duration::from_secs(3), "the renewal reached the restarted daemon {reconnect:?} after it listened");
    // The failed renewal is tried again after the 5 s poll, not a whole 10 s renewal later.
    let retry = after[1].0 - after[0].0;
    assert!(retry < Duration::from_secs(8), "a failed held renewal was retried after {retry:?}");
    // Both land far inside the lease a restarted daemon keeps a raise found at start for.
    assert!(after[1].0 - listening < Duration::from_secs(30), "{:?}", after[1].0 - listening);
    assert_eq!(*released.lock().unwrap(), 1);
    second.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_workspace_cli_and_client_read_the_same_declaration_even_after_retirement() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let publish = |source: &str| {
        let intent = fractal_daemon::graph::parse_intent(source, store.origin()).unwrap();
        store.apply_internal(&intent, source).unwrap();
    };
    let declare = |workspace: &str| {
        format!(
            "version 2\nagent \"garden/interactive\" {{ host \"distant\"; workspace {workspace:?}; harness \"omp\" {{}}; one-shot; env {{ TOKEN \"private-example\" }} }}\n"
        )
    };
    publish(&declare("/work/interactive seat"));
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state))
            .await
            .unwrap();
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let client = fractal_client::Client::unix(&socket);
    for workspace in ["/work/interactive seat", "/work/changed seat"] {
        if workspace.ends_with("changed seat") {
            publish(&declare(workspace));
        }
        let human = run_cli_human(&socket, &["agents", "workspace", "garden/interactive"]).await;
        assert!(human.status.success(), "{human:?}");
        assert_eq!(
            String::from_utf8_lossy(&human.stdout),
            format!("{workspace}\n")
        );
        let json = value(
            &run_cli(
                &socket,
                &["agents", "workspace", "agent/garden/interactive"],
            )
            .await,
        );
        assert_eq!(json["value"]["workspace"], workspace);
        assert_eq!(json["value"]["host_id"], "host/distant");
        assert!(!json.to_string().contains("private-example"));
        let typed = client
            .agent_workspace_get("garden/interactive")
            .await
            .unwrap();
        assert_eq!(
            typed.value,
            serde_json::from_value(json["value"].clone()).unwrap()
        );
        assert_eq!(typed.value.desired_token, typed.value.declaration_token);
    }
    let before = client
        .agent_workspace_get("agent/garden/interactive")
        .await
        .unwrap();
    publish("version 2\nstop \"agent/garden/interactive\"\n");
    let stopped = client
        .agent_workspace_get("agent/garden/interactive")
        .await
        .unwrap();
    assert_eq!(stopped.value.workspace, before.value.workspace);
    assert_eq!(stopped.value.host_id, "host/distant");
    assert_eq!(
        stopped.value.declaration_token,
        before.value.declaration_token
    );
    assert_ne!(stopped.value.desired_token, before.value.desired_token);
    assert!(stopped.snapshot.store_index > before.snapshot.store_index);
    let stopped_cli =
        value(&run_cli(&socket, &["agents", "workspace", "garden/interactive"]).await);
    assert_eq!(stopped_cli["value"]["workspace"], "/work/changed seat");
    let unknown = run_cli_human(&socket, &["agents", "workspace", "garden/missing"]).await;
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("agent workspace not found"));
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_cli_and_client_keep_pricing_provenance_and_native_session_binding() {
    use serde_json::json;
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let subject = "agent/example.usage";
    let append = |kind: &str, fields: Value| {
        store
            .append_claim(&ClaimInput {
                subject: subject.into(),
                kind: kind.into(),
                actor: Some(subject.into()),
                fields: serde_json::from_value(fields).unwrap(),
                evidence: vec![],
                expected_subject: None,
                idempotency_key: None,
            })
            .unwrap()
    };
    append(
        "harness.observed",
        json!({"state":"working","driver":"codex","incarnation_id":"inc-one"}),
    );
    let respond = |entry: &str| {
        let observation = append(
            "harness.timeline",
            json!({
                "operation":"append","entry_id":entry,"revision":1,"role":"system",
                "entry_type":"usage","final":true,"driver":"codex",
                "incarnation_id":"inc-one","sequence":1,
                "body":{"semantics":"response","model":"gpt-6.1-sol",
                    "input_tokens":1000,"output_tokens":100,"cached_tokens":0,"cache_write_tokens":0,"total_tokens":1100}
            }),
        );
        let rollup = store
            .usage_rollup_for_timeline(&observation)
            .unwrap()
            .unwrap();
        store.append_client_claim(&rollup).unwrap();
    };
    respond("first-response");
    assert_eq!(
        store
            .claims_for(subject, Some("harness.usage"))
            .unwrap()
            .len(),
        1
    );
    // A single response already published has no pending token change. Its late native
    // binding must still be captured at stop, without publishing at binding time.
    // A driver's binding is accepted only while its incarnation is the running one.
    append(
        "runtime.observed",
        json!({"status":"running","incarnation_id":"inc-one"}),
    );
    append(
        "harness.session-file",
        json!({"harness":"codex","session_id":"native-example",
        "incarnation_id":"inc-one"}),
    );
    assert_eq!(
        store
            .claims_for(subject, Some("harness.usage"))
            .unwrap()
            .len(),
        1
    );
    append(
        "harness.observed",
        json!({"state":"idle","driver":"codex","incarnation_id":"inc-one"}),
    );
    assert_eq!(
        store
            .claims_for(subject, Some("harness.usage"))
            .unwrap()
            .len(),
        2
    );
    append(
        "harness.observed",
        json!({"state":"working","driver":"codex","incarnation_id":"inc-one"}),
    );
    respond("second-response");
    assert_eq!(
        store
            .claims_for(subject, Some("harness.usage"))
            .unwrap()
            .len(),
        2,
        "second response stays pending within its hour"
    );
    append(
        "harness.observed",
        json!({"state":"idle","driver":"codex","incarnation_id":"inc-one"}),
    );
    assert_eq!(
        store
            .claims_for(subject, Some("harness.usage"))
            .unwrap()
            .len(),
        2,
        "a turn end no longer replicates a rollup; this host's reads below still count it"
    );
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state))
            .await
            .unwrap();
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let cli = value(&run_cli(&socket, &["usage"]).await);
    let row = &cli["rows"][0];
    assert_eq!(row["native_session_id"], "native-example");
    assert_eq!(row["total_tokens"], 2200);
    assert_eq!(
        row["pricing_provenance"][0]["price_table_id"],
        fractal_daemon::pricing::PRICE_TABLE_ID
    );
    assert_eq!(
        row["pricing_provenance"][0]["price_table_version"],
        fractal_daemon::pricing::price_table_version()
    );
    assert_eq!(row["pricing_provenance"][0]["cost_source"], "computed");
    assert_eq!(
        row["pricing_provenance"][0]["rates_usd_per_million_tokens"]["input"],
        2.0
    );
    let client = fractal_client::Client::unix_as(&socket, "person/avery");
    let report = client.usage_period(None, None).await.unwrap();
    let typed = &report.value.rows[0];
    assert_eq!(typed.native_session_id.as_deref(), Some("native-example"));
    let provenance = &typed.pricing_provenance.as_ref().unwrap()[0];
    assert_eq!(provenance.total_tokens, 2200);
    assert_eq!(provenance.cost_microusd, 6000);
    assert_eq!(
        provenance
            .rates_usd_per_million_tokens
            .as_ref()
            .unwrap()
            .output,
        10.0
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_seat_publishing_last_cannot_lower_usage_or_disable_the_limits_policy() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let intent = fractal_daemon::graph::parse_intent(
        "version 2\nagent \"fresh\" { workspace \"/tmp\"; command \"true\"; }\nagent \"stale\" { workspace \"/tmp\"; command \"true\"; }",
        store.origin(),
    ).unwrap();
    store.apply_internal(&intent, "two-seats").unwrap();
    let fresh = format!("agent/{}.fresh", store.origin());
    let stale = format!("agent/{}.stale", store.origin());
    let now = fractal_drivers::message::now_ms();
    // Old producers stamp every status-line refresh as a new observation. The low seat
    // publishes last with a newer stamp, but both readings belong to the same quota window.
    for (seat, weekly, at) in [(&fresh, 96.0, now - 60_000), (&stale, 45.0, now)] {
        store.append_claim(&ClaimInput {
            subject: seat.clone(), kind: "harness.limits".into(), actor: Some(seat.clone()),
            fields: serde_json::from_value(serde_json::json!({
                "driver": "claude", "account": "claude/example", "incarnation_id": "example-inc",
                "weekly_percent": weekly, "weekly_resets_at_unix_ms": now + 3_600_000,
                "measured_at_unix_ms": at,
            })).unwrap(), evidence: vec![], expected_subject: None, idempotency_key: None,
        }).unwrap();
    }
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state))
            .await
            .unwrap();
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let cli = value(&run_cli(&socket, &["usage"]).await);
    assert_eq!(cli["limits"][0]["weekly_percent"], 96.0);
    assert_eq!(cli["limits"][0]["measured_at_unix_ms"], now - 60_000);
    let human = run_cli_human(&socket, &["usage"]).await;
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).contains("96%"));
    let client = fractal_client::Client::unix_as(&socket, "person/avery");
    let report = client.usage_period(None, None).await.unwrap();
    assert_eq!(report.value.limits[0].weekly_percent, Some(96.0));
    assert_eq!(report.value.limits[0].measured_at_unix_ms, now - 60_000);
    let outcome = store
        .enforce_account_limits(
            &fractal_daemon::store::LimitsPolicy {
                stop_at_weekly_percent: 95,
                keep: Default::default(),
                exempt_accounts: Default::default(),
                exempt_harnesses: Default::default(),
                notify: "agent/example/operations".into(),
                fresh_ms: 3_600_000,
            },
            u128::from(now),
        )
        .unwrap();
    assert_eq!(outcome.stopped, [fresh, stale]);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_hides_legacy_unknowns_preserves_account_identity_and_stops_at_95_percent() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let intent = fractal_daemon::graph::parse_intent(
        "version 2\nagent \"worker\" { workspace \"/tmp\"; command \"true\"; }\nagent \"unknown\" { workspace \"/tmp\"; command \"true\"; }",
        store.origin(),
    ).unwrap();
    store.apply_internal(&intent, "usage-identities").unwrap();
    let worker = "agent/client-v0-cli.worker";
    let unknown = "agent/client-v0-cli.unknown";
    let now = fractal_drivers::message::now_ms();
    let append = |seat: &str, driver: &str, account: Option<&str>, weekly: f64, at: u64| {
        let mut fields = serde_json::json!({
            "driver": driver, "incarnation_id": "example-inc", "weekly_percent": weekly,
            "weekly_resets_at_unix_ms": now + 3_600_000, "measured_at_unix_ms": at,
        });
        if let Some(account) = account {
            fields["account"] = serde_json::json!(account);
        }
        store
            .append_claim(&ClaimInput {
                subject: seat.into(),
                kind: "harness.limits".into(),
                actor: Some(seat.into()),
                fields: serde_json::from_value(fields).unwrap(),
                evidence: vec![],
                expected_subject: None,
                idempotency_key: None,
            })
            .unwrap();
    };
    // Both drivers have old identity-less evidence. Neither observation can be attributed
    // to any of the real accounts, and an exhausted off-seat account must stay visible.
    let legacy_at = now - 3 * 86_400_000;
    append(worker, "claude", None, 100.0, legacy_at);
    append(worker, "claude", Some("claude/exhausted"), 100.0, now);
    append(worker, "claude", Some("claude/current"), 95.0, now);
    append("agent/example/old", "codex", None, 100.0, legacy_at);
    append("agent/example/old", "codex", Some("codex/one"), 25.0, now);
    append("agent/example/other", "codex", Some("codex/two"), 15.0, now);
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state))
            .await
            .unwrap();
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let client = fractal_client::Client::unix_as(&socket, "person/avery");
    let cli = value(&run_cli(&socket, &["usage"]).await);
    assert_eq!(cli["limits"].as_array().unwrap().len(), 4);
    assert!(
        cli["limits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|limit| limit["identified"] == true)
    );
    let report = client
        .usage_period(Some(now - 1000), Some(now + 1000))
        .await
        .unwrap();
    assert_eq!(report.value.limits.len(), 4);
    let exhausted = report
        .value
        .limits
        .iter()
        .find(|limit| limit.account == "claude/exhausted")
        .unwrap();
    assert_eq!(exhausted.weekly_percent, Some(100.0));
    assert!(exhausted.seats.is_empty());
    // Identity-less quota from an active seat remains unknown, independently of freshness.
    append(unknown, "claude", None, 20.0, legacy_at);
    let report = client.usage_period(None, None).await.unwrap();
    assert_eq!(report.value.limits.len(), 5);
    let limit = report
        .value
        .limits
        .iter()
        .find(|limit| limit.identified == Some(false))
        .unwrap();
    assert_eq!(limit.account, "claude/unknown");
    assert_eq!(limit.seats, [unknown]);
    assert_eq!(limit.measured_at_unix_ms, legacy_at);
    let cli = value(&run_cli(&socket, &["usage"]).await);
    assert_eq!(cli["limits"].as_array().unwrap().len(), 5);
    // The same shared selection drives the policy, including an exact 95% boundary.
    let outcome = store
        .enforce_account_limits(
            &fractal_daemon::store::LimitsPolicy {
                stop_at_weekly_percent: 95,
                keep: Default::default(),
                exempt_accounts: Default::default(),
                exempt_harnesses: Default::default(),
                notify: "agent/example/operations".into(),
                fresh_ms: 3_600_000,
            },
            u128::from(now),
        )
        .unwrap();
    assert_eq!(outcome.stopped, [worker]);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn weekly_usage_survives_a_member_restart_with_a_partial_harness_report() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("claims.sqlite3");
    let socket = root.path().join("st3.sock");
    let now = fractal_drivers::message::now_ms();
    let seat = "agent/client-v0-cli.worker";
    for restarted in [false, true] {
        let mut state = test_state(root.path());
        state.store = Arc::new(Store::open(&path, "client-v0-cli").unwrap());
        let store = state.store.clone();
        if !restarted {
            let intent = fractal_daemon::graph::parse_intent(
                "version 2\naccount \"avery/one\" { provider \"anthropic\"; login \"/tmp/example-login\"; }\nagent \"worker\" { workspace \"/tmp\"; harness \"claude\" { account \"avery/one\"; }; }",
                store.origin(),
            ).unwrap();
            store.apply_internal(&intent, "weekly-restart").unwrap();
        }
        let mut fields = serde_json::json!({
            "driver": "claude", "account": "claude/example", "account_ref": "avery/one",
            "incarnation_id": if restarted { "inc-2" } else { "inc-1" },
            "measured_at_unix_ms": if restarted { now } else { now - 60_000 },
        });
        if restarted {
            fields["five_hour_percent"] = serde_json::json!(1.0);
            store.append_claim(&ClaimInput {
                subject: seat.into(), kind: "runtime.observed".into(), actor: None,
                fields: serde_json::from_value(serde_json::json!({
                    "status": "running", "runtime_id": "client-v0-cli.worker", "incarnation_id": "inc-2",
                })).unwrap(), evidence: vec![], expected_subject: None, idempotency_key: None,
            }).unwrap();
        } else {
            // Weekly evidence is sufficient; no five-hour value is required.
            fields["weekly_percent"] = serde_json::json!(95.0);
            fields["weekly_resets_at_unix_ms"] = serde_json::json!(now + 3_600_000);
        }
        store
            .append_claim(&ClaimInput {
                subject: seat.into(),
                kind: "harness.limits".into(),
                actor: Some(seat.into()),
                fields: serde_json::from_value(fields).unwrap(),
                evidence: vec![],
                expected_subject: None,
                idempotency_key: None,
            })
            .unwrap();
        let server_socket = socket.clone();
        let server = tokio::spawn(async move {
            fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state))
                .await
                .unwrap();
        });
        for _ in 0..100 {
            if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let cli = value(&run_cli(&socket, &["usage"]).await);
        assert_eq!(cli["limits"][0]["weekly_percent"], 95.0);
        assert_eq!(cli["limits"][0]["measured_at_unix_ms"], now - 60_000);
        let report = fractal_client::Client::unix_as(&socket, "person/avery")
            .usage_period(None, None)
            .await
            .unwrap();
        assert_eq!(report.value.limits[0].weekly_percent, Some(95.0));
        assert_eq!(report.value.limits[0].measured_at_unix_ms, now - 60_000);
        if restarted {
            assert_eq!(
                store
                    .enforce_account_limits(
                        &fractal_daemon::store::LimitsPolicy {
                            stop_at_weekly_percent: 95,
                            keep: Default::default(),
                            exempt_accounts: Default::default(),
                            exempt_harnesses: Default::default(),
                            notify: "agent/example/operations".into(),
                            fresh_ms: 3_600_000,
                        },
                        u128::from(now)
                    )
                    .unwrap()
                    .stopped,
                [seat]
            );
        }
        server.abort();
        let _ = server.await;
        drop(store);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_seat_bootstraps_cancels_and_stops_with_its_own_cli_identity() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let parent = root.path().join("coordinator.kdl");
    std::fs::write(
        &parent,
        r#"version 2
agent "example/operations/coordinator" {
  workspace "."
  command "true"
}
"#,
    )
    .unwrap();
    value(
        &run_cli(
            &socket,
            &["apply", "--no-gate-check", parent.to_str().unwrap(),
            "--as",
            "person/operator",],
        )
        .await,
    );
    let actor = "agent/example/operations/coordinator";
    let deputy = root.path().join("deputy.kdl");
    std::fs::write(
        &deputy,
        r#"version 2
agent "example/operations/deputy" {
  workspace "."
  command "true"
  mission-authority { cancel "example/jobs/docs/*" }
}
"#,
    )
    .unwrap();
    // Free mode: the seat declares another seat with no grant, and st says it ignores the
    // deputy's authority block.
    let applied = run_cli_with_agent_env(
        &socket,
        actor,
        &["apply", "--no-gate-check", deputy.to_str().unwrap(), "--as", actor],
    )
    .await;
    value(&applied);
    assert!(
        String::from_utf8_lossy(&applied.stderr).contains(
            "`agent/example/operations/deputy` declares `mission-authority`, which st ignores"
        ),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let mission = root.path().join("mission.kdl");
    std::fs::write(&mission, "version 2\nmission \"example/jobs/docs/one\" state=\"ready\" { goal \"Do the assigned work.\"; step \"wait\" { agentless } }\n").unwrap();
    value(
        &run_cli_with_agent_env(
            &socket,
            actor,
            &["apply", mission.to_str().unwrap(),
            "--as",
            actor,],
        )
        .await,
    );
    value(
        &run_cli_with_agent_env(
            &socket,
            actor,
            &[
                "missions",
                "start",
                "example/jobs/docs/one",
                "--id",
                "example/jobs/docs/one/run",
                "--workspace",
                root.path().to_str().unwrap(),
                "--as",
                actor,
            ],
        )
        .await,
    );
    let deputy_actor = "agent/example/operations/deputy";
    value(
        &run_cli_with_agent_env(
            &socket,
            deputy_actor,
            &[
                "missions",
                "cancel",
                "mission-run/example/jobs/docs/one/run",
                "--reason",
                "The work was superseded.",
                "--as",
                deputy_actor,
            ],
        )
        .await,
    );
    assert_eq!(
        store
            .mission_run("example/jobs/docs/one/run")
            .unwrap()
            .unwrap()
            .phase,
        "cleanup-cancelled"
    );
    let run = store
        .mission_run("example/jobs/docs/one/run")
        .unwrap()
        .unwrap();
    assert_eq!(run.requester, actor, "the agent started the run as itself");
    value(
        &run_cli_with_agent_env(
            &socket,
            actor,
            &["agents", "stop", deputy_actor, "--as", actor],
        )
        .await,
    );
    // A seat stops itself.
    value(&run_cli_with_agent_env(&socket, actor, &["agents", "stop", actor, "--as", actor]).await);
    let stopped = store
        .desired_subjects()
        .unwrap()
        .into_iter()
        .filter(|desired| desired.kind == "stop")
        .map(|desired| desired.subject)
        .collect::<Vec<_>>();
    assert!(stopped.contains(&actor.to_owned()), "{stopped:?}");
    assert!(stopped.contains(&deputy_actor.to_owned()), "{stopped:?}");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missions_show_missing_mission_fails_but_published_zero_run_mission_succeeds() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let source = "version 2\nmission \"example/unstarted\" state=\"ready\" { goal \"Build.\"; step \"build\" { goal \"Build.\"; }; }\n";
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    state
        .store
        .apply_internal(&intent, "unstarted-mission")
        .unwrap();
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    for json in [false, true] {
        let missing = run_cli_mode(
            &socket,
            json,
            &["missions", "show", "mission/example/missing"],
        )
        .await;
        assert_eq!(missing.status.code(), Some(2), "{missing:?}");
        assert!(missing.stdout.is_empty(), "{missing:?}");
        let error = String::from_utf8_lossy(&missing.stderr);
        assert!(error.contains("not-found"), "{error}");
        assert!(error.contains("mission/example/missing"), "{error}");
        let published = run_cli_mode(
            &socket,
            json,
            &["missions", "show", "mission/example/unstarted"],
        )
        .await;
        assert!(published.status.success(), "{published:?}");
        if json {
            assert_eq!(value(&published)["total_runs"], 0);
        } else {
            assert!(String::from_utf8_lossy(&published.stdout).contains("0 total"));
        }
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversation_stage_timings_appear_in_performance_report() {
    // Reports retain only the top 20 rows; nextest gives this metrics test its own process.
    fractal_daemon::performance::reset_for_test();
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let subject = "agent/conversation-timing";
    state.store.append_claim(&ClaimInput {
        subject: subject.into(),
        kind: "runtime.observed".into(),
        actor: Some(subject.into()),
        fields: serde_json::from_value(serde_json::json!({
            "status": "running", "incarnation_id": "timing-runtime"
        })).unwrap(),
        evidence: Vec::new(),
        expected_subject: None,
        idempotency_key: None,
    }).unwrap();
    let index = state.store.index().unwrap();
    let served = socket.clone();
    let app = fractal_daemon::api::router(state.clone());
    let server = tokio::spawn(async move { fractal_daemon::api::serve_unix(&served, app).await });
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !socket.exists() {
        assert!(tokio::time::Instant::now() < deadline, "isolated API did not start");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let client = fractal_client::Client::unix_as(&socket, "person/example");
    let mut stream = client.collection_stream().await.unwrap();
    stream.subscribe_conversation("timing", subject).await.unwrap();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await.unwrap().unwrap().unwrap();
    assert_eq!(frame["kind"], "conversation");
    assert_eq!(frame["id"], "timing");
    assert_eq!(frame["replace"], true);

    let http = fractal_tls::client_builder().unix_socket(socket).build().unwrap();
    let response = http.get("http://localhost/v1/performance").send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let report: Value = response.json().await.unwrap();
    let requests = report["value"]["requests"].as_array().unwrap();
    for label in ["conversation/admission", "conversation/owner", "conversation/first-page"] {
        let row = requests.iter().find(|row| row["kind"] == label)
            .unwrap_or_else(|| panic!("missing stage {label}: {report}"));
        assert!(row["count"].as_u64().unwrap() > 0);
        assert!(row["total_ms"].as_f64().unwrap() >= 0.0);
    }
    assert_eq!(state.store.index().unwrap(), index, "timings must not write graph claims");
    stream.close().await;
    server.abort();
    let _ = server.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operational_cli_lists_outcomes_summarizes_runs_and_reports_performance() {
    // The report keeps only the top 20 client/request pairs. Earlier serial tests must
    // not displace this test's requests; nextest already gives each test its own process.
    fractal_daemon::performance::reset_for_test();
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let source = "version 2\nmission \"example/operations\" state=\"ready\" {\n concurrent-runs max=20\n goal \"Build the example.\"\n step \"build\" {goal \"Build.\"}\n}\n";
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let planned = state
        .store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    state
        .store
        .apply(&intent, &planned.subject_tokens, "operations")
        .unwrap();
    for i in 0..16 {
        let run = state
            .store
            .create_mission_run(&MissionRunRequest {
                mission: "example/operations".into(),
                revision: None,
                workspace: root.path().display().to_string(),
                requester: Some("person/operator".into()),
                mode: None,
                inputs: BTreeMap::new(),
                idempotency_key: format!("operations-{i}"),
            })
            .unwrap();
        if i < 2 {
            state
                .store
                .set_step_state(
                    &run.steps[0].subject,
                    "failed",
                    Some("the active execution timeout expired"),
                )
                .unwrap();
            // Runtime cleanup may write the terminal state without repeating the original reason.
            state
                .store
                .set_mission_run_state(
                    &run.id,
                    "running",
                    "cleanup-failed",
                    Some("the mission timeout expired"),
                )
                .unwrap();
            state
                .store
                .set_mission_run_state(&run.id, "failed", "terminal", None)
                .unwrap();
        }
    }
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let overview =
        value(&run_cli(&socket, &["missions", "show", "mission/example/operations"]).await);
    assert_eq!(overview["total_runs"], 16);
    assert_eq!(overview["counts"]["running"], 14);
    assert_eq!(overview["counts"]["failed"], 2);
    let shown = run_cli_human(&socket, &["missions", "show", "mission/example/operations"]).await;
    assert!(shown.status.success());
    assert!(String::from_utf8_lossy(&shown.stdout).contains("running: 14"));
    let listing = value(&run_cli(&socket, &["missions", "ls", "--all"]).await);
    assert_eq!(listing["value"]["items"][0]["total_runs"], 16);
    for collection in ["missions", "work"] {
        let page = value(
            &run_cli(
                &socket,
                &[
                    collection, "ls", "--since", "6h", "--status", "failed", "--limit", "1",
                ],
            )
            .await,
        );
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert!(
            page["items"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("timeout")
        );
        let next = page["next_cursor"].as_str().unwrap();
        let next_page = value(
            &run_cli(
                &socket,
                &[collection, "ls", "--limit", "1", "--cursor", next],
            )
            .await,
        );
        assert_ne!(next_page["items"][0]["id"], page["items"][0]["id"]);
        let timed = value(
            &run_cli(
                &socket,
                &[collection, "ls", "--since", "6h", "--status", "timed-out"],
            )
            .await,
        );
        assert_eq!(timed["items"].as_array().unwrap().len(), 2);
        let empty = value(
            &run_cli(
                &socket,
                &[
                    collection,
                    "ls",
                    "--since",
                    "2020-01-01T00:00:00Z",
                    "--until",
                    "2020-01-02T00:00:00Z",
                    "--status",
                    "cancelled",
                ],
            )
            .await,
        );
        assert!(empty["items"].as_array().unwrap().is_empty());
    }
    let report = value(&run_cli(&socket, &["doctor", "--performance"]).await);
    assert_eq!(report["window_seconds"], 300);
    assert!(!report["requests"].as_array().unwrap().is_empty());
    assert!(!report["queries"].as_array().unwrap().is_empty());
    // Each request is counted under the command that sent it.
    assert!(report["request_count"].as_u64().unwrap() > 0);
    assert!(
        report["client_requests"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |row| row["client"].as_str().unwrap().contains("fractal-fixture missions")
                    && row["count"].as_u64().unwrap() > 0
            ),
        "{report:#}"
    );
    let shown = run_cli_human(&socket, &["doctor", "--performance"]).await;
    assert!(shown.status.success());
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(shown.contains("REQUESTS AND TASKS"));
    assert!(shown.contains("REQUESTS BY CLIENT"), "{shown}");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_declaration_cli_redacts_environment_unless_explicitly_requested() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let source = "version 2\nagent \"read/test\" { workspace \"/tmp\"; command \"true\"; env { API_TOKEN \"private-value\" } }";
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let planned = state
        .store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    assert!(planned.blockers.is_empty(), "{:?}", planned.blockers);
    state
        .store
        .apply(&intent, &planned.subject_tokens, source)
        .unwrap();
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());
    for show_values in [false, true] {
        let mut args = vec!["subject", "show", "agent/read/test", "--kdl"];
        if show_values {
            args.push("--show-env-values");
        }
        let output = run_cli_human(&socket, &args).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let kdl = String::from_utf8(output.stdout).unwrap();
        let parsed = fractal_daemon::graph::parse_intent(&kdl, "client-v0-cli").unwrap();
        let desired = &parsed.subjects["agent/read/test"].desired;
        let env = desired["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["name"] == "env")
            .unwrap();
        assert_eq!(env["children"][0]["name"], "API_TOKEN");
        assert_eq!(
            env["children"][0]["arguments"][0],
            if show_values {
                "private-value"
            } else {
                "<redacted>"
            }
        );
        if !show_values {
            assert!(!kdl.contains("private-value"), "{kdl}");
        }
    }
    server.abort();
}

#[test]
fn service_permissions_honors_global_json_flag() {
    let output = fractal_daemon::test_support::command(test_bin!("fractal-fixture"))
        .args(["--json", "service", "permissions"])
        .output()
        .unwrap();
    let response = value(&output);
    assert!(response["platform"].is_string(), "{response}");
    assert!(response["guidance"].is_string(), "{response}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_list_does_not_return_an_empty_page_with_more_managed_sessions() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    for name in ["first", "second"] {
        state
            .store
            .append_claim(&ClaimInput {
                subject: format!("agent/import-{name}"),
                kind: "runtime.observed".into(),
                actor: Some(format!("agent/import-{name}")),
                fields: BTreeMap::from([
                    ("runtime_id".into(), Value::String(format!("import-{name}"))),
                    (
                        "incarnation_id".into(),
                        Value::String(format!("import-{name}:i1")),
                    ),
                    ("status".into(), Value::String("running".into())),
                    ("reachability".into(), Value::String("local".into())),
                ]),
                evidence: Vec::new(),
                expected_subject: None,
                idempotency_key: None,
            })
            .unwrap();
    }
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());

    let page = value(&run_cli(&socket, &["import", "ls", "--limit", "1"]).await);
    assert!(page["value"]["items"].as_array().unwrap().is_empty());
    assert_eq!(page["value"]["page"]["has_more"], false);
    assert!(page["value"]["page"]["next_cursor"].is_null());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conversations_cli_handles_multiple_message_pages_and_exact_reads() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    for index in 0..205 {
        let mut fields = BTreeMap::from([
            ("from".into(), Value::String("agent/sender".into())),
            ("to".into(), Value::String("agent/receiver".into())),
            ("content".into(), Value::String(format!("body {index}"))),
            ("status".into(), Value::String("sent".into())),
        ]);
        if index == 204 {
            fields.insert(
                "in_reply_to".into(),
                Value::String("message/page-000".into()),
            );
        }
        state
            .store
            .append_claim(&ClaimInput {
                subject: format!("message/page-{index:03}"),
                kind: "message.sent".into(),
                actor: Some("agent/sender".into()),
                fields,
                evidence: Vec::new(),
                expected_subject: None,
                idempotency_key: None,
            })
            .unwrap();
    }
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());

    let listed = value(&run_cli(&socket, &["conversations", "ls", "agent/receiver"]).await);
    assert_eq!(listed.as_array().unwrap().len(), 205);
    let sender_copy = value(
        &run_cli(
            &socket,
            &[
                "conversations",
                "read",
                "message/page-203",
                "--as",
                "agent/sender",
            ],
        )
        .await,
    );
    assert_eq!(sender_copy["status"], "sent");
    let sender_archive = run_cli(
        &socket,
        &[
            "conversations",
            "read",
            "message/page-203",
            "--as",
            "agent/sender",
            "--archive",
        ],
    )
    .await;
    assert!(!sender_archive.status.success());
    assert_eq!(
        value(&run_cli(&socket, &["conversations", "thread", "message/page-203"]).await)[0]["status"],
        "sent"
    );
    let thread = value(&run_cli(&socket, &["conversations", "thread", "message/page-204"]).await);
    assert_eq!(thread.as_array().unwrap().len(), 2);
    let read = value(
        &run_cli(
            &socket,
            &[
                "conversations",
                "read",
                "message/page-204",
                "--as",
                "agent/receiver",
            ],
        )
        .await,
    );
    assert_eq!(read["subject"], "message/page-204");
    let export_dir = root.path().join("export");
    std::fs::create_dir_all(export_dir.join("receiver/inbox")).unwrap();
    let stale = export_dir.join("receiver/inbox/stale.md");
    std::fs::write(&stale, "old projection").unwrap();
    let exported = value(
        &run_cli(
            &socket,
            &["conversations", "export", export_dir.to_str().unwrap()],
        )
        .await,
    );
    assert_eq!(exported["messages"], 205);
    assert!(!stale.exists());
    assert_eq!(
        std::fs::read_dir(export_dir.join("receiver/inbox"))
            .unwrap()
            .count(),
        205
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_thread_pages_through_the_history_once() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    for index in 0..205 {
        let mut fields = BTreeMap::from([
            ("from".into(), Value::String("agent/sender".into())),
            ("to".into(), Value::String("agent/receiver".into())),
            ("content".into(), Value::String(format!("body {index}"))),
            ("status".into(), Value::String("sent".into())),
        ]);
        if index == 204 {
            fields.insert(
                "in_reply_to".into(),
                Value::String("message/page-000".into()),
            );
        }
        state
            .store
            .append_claim(&ClaimInput {
                subject: format!("message/page-{index:03}"),
                kind: "message.sent".into(),
                actor: Some("agent/sender".into()),
                fields,
                evidence: Vec::new(),
                expected_subject: None,
                idempotency_key: None,
            })
            .unwrap();
    }
    let pages = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = pages.clone();
    let router = fractal_daemon::api::router(state).layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let counted = counted.clone();
            async move {
                if request.uri().path() == "/v1/messages/page" {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                next.run(request).await
            }
        },
    ));
    let server_socket = socket.clone();
    let server = tokio::spawn(async move { fractal_daemon::api::serve_unix(&server_socket, router).await });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());

    let thread = value(&run_cli(&socket, &["conversations", "thread", "message/page-204"]).await);
    let subjects = thread
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["subject"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(subjects, ["message/page-000", "message/page-204"]);
    // 205 messages are three pages of 100. Every page makes the daemon read each message.
    assert_eq!(
        pages.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "a thread must page through the message history once"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_attention_mutation_requires_source_migration() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let request = state
        .store
        .request_attention(
            "attention/obsolete",
            &AttentionRequest {
                reviewer: "person/alex".into(),
                title: "No action needed".into(),
                reason: "The original blocker has cleared.".into(),
                severity: "warning".into(),
                targets: Vec::new(),
                actor: "agent/typecase/worker".into(),
                idempotency_key: "obsolete-request".into(),
            },
        )
        .unwrap();
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());
    let withdrawn = run_cli(
        &socket,
        &[
            "attention",
            "withdraw",
            &request.subject,
            "--reason",
            "No action needed now",
            "--as",
            "agent/typecase/worker",
        ],
    )
    .await;
    assert!(!withdrawn.status.success());
    assert!(String::from_utf8_lossy(&withdrawn.stderr).contains("attention-migrated"));
    let current = value(&run_cli(&socket, &["attention", "ls", "--as", "person/alex"]).await);
    assert!(current["value"]["items"].as_array().unwrap().is_empty());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_person_ask_is_completed_by_its_assigned_person() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let intent = fractal_daemon::graph::parse_intent(
        "version 2\nagent \"asker\" { workspace \"/tmp\"; command \"true\" }",
        store.origin(),
    )
    .unwrap();
    store.apply_internal(&intent, "cli-person-asker").unwrap();
    let actor = format!("agent/{}.asker", store.origin());
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let ask_args = [
        "work",
        "ask",
        "--for",
        "person/avery",
        "--title",
        "Choose release date",
        "--reason",
        "The release needs a date",
        "--new-run",
        "release-date",
        "--as",
        &actor,
        "--idempotency-key",
        "cli-ask",
    ];
    let ask = value(&run_cli(&socket, &ask_args).await);
    let subject = ask["subject"].as_str().unwrap();
    assert_eq!(
        value(&run_cli(&socket, &ask_args).await)["subject"],
        subject
    );
    let listed = value(&run_cli(&socket, &["attention", "ls", "--as", "person/avery"]).await);
    assert_eq!(listed["value"]["items"][0]["source_id"], subject);
    assert_eq!(listed["value"]["items"][0]["attention_kind"], "person-step");
    let attention_id = listed["value"]["items"][0]["id"].as_str().unwrap();
    let printed = run_cli_human(&socket, &["attention", "ls", "--as", "person/avery"]).await;
    assert!(printed.status.success(), "{printed:?}");
    assert!(String::from_utf8_lossy(&printed.stdout).contains(attention_id));
    let canonical = value(
        &run_cli(
            &socket,
            &["attention", "show", subject, "--as", "person/avery"],
        )
        .await,
    );
    let aliased = value(
        &run_cli(
            &socket,
            &["attention", "show", attention_id, "--as", "person/avery"],
        )
        .await,
    );
    assert_eq!(aliased, canonical);
    assert_eq!(aliased["subject"], subject);
    for target in [attention_id, subject] {
        let refused = run_cli(
            &socket,
            &["attention", "show", target, "--as", "person/robin"],
        )
        .await;
        assert!(!refused.status.success(), "{refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("not currently actionable"));
    }
    let wrong = run_cli(
        &socket,
        &[
            "work",
            "done",
            subject,
            "--as",
            "person/robin",
            "--summary",
            "Friday",
        ],
    )
    .await;
    assert!(!wrong.status.success());
    let done = [
        "work",
        "done",
        subject,
        "--as",
        "person/avery",
        "--summary",
        "Friday",
        "--idempotency-key",
        "cli-done",
    ];
    assert_eq!(value(&run_cli(&socket, &done).await)["status"], "completed");
    assert_eq!(value(&run_cli(&socket, &done).await)["status"], "completed");
    for target in [attention_id, subject] {
        let refused = run_cli(
            &socket,
            &["attention", "show", target, "--as", "person/avery"],
        )
        .await;
        assert!(!refused.status.success(), "{refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("not currently actionable"));
    }
    let listed = value(&run_cli(&socket, &["attention", "ls", "--as", "person/avery"]).await);
    assert!(listed["value"]["items"].as_array().unwrap().is_empty());
    assert!(
        !store
            .events_after_bounded(0, u64::MAX, 200)
            .unwrap()
            .iter()
            .any(|c| c.subject.starts_with("attention/"))
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_person_override_replaces_a_deadline_default_once() {
    use fractal_daemon::PersonWorkStore;

    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    store.set_ask_deadlines(true);
    let intent = fractal_daemon::graph::parse_intent(
        "version 2\nagent \"asker\" { workspace \"/tmp\"; command \"true\" }",
        store.origin(),
    ).unwrap();
    store.apply_internal(&intent, "cli-override-asker").unwrap();
    let actor = format!("agent/{}.asker", store.origin());
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());
    let request = root.path().join("request.json");
    std::fs::write(&request, serde_json::to_vec(&serde_json::json!({
        "version": 1,
        "type": "choice",
        "question": "Which day should the garden open?",
        "why_person": "The opening date needs your choice.",
        "recommendation": {"answer": "friday", "reason": "The garden will be ready."},
        "answers": [
            {"id": "friday", "label": "Friday", "consequence": "Open on Friday."},
            {"id": "monday", "label": "Monday", "consequence": "Open on Monday."}
        ]
    })).unwrap()).unwrap();
    let ask = value(&run_cli(&socket, &[
        "work", "ask", "--for", "person/avery", "--title", "Garden opening",
        "--request", request.to_str().unwrap(), "--deadline", "1h", "--default", "friday",
        "--as", &actor, "--idempotency-key", "cli-override-ask",
    ]).await);
    let subject = ask["subject"].as_str().unwrap();
    let episode = store.claims_for(subject, Some("work.person-asked")).unwrap()[0].clone();
    let deadline = episode.body["fields"]["deadline_unix_ms"].as_u64().unwrap();
    store.reconcile_person_asks_at(u128::from(deadline) + 1).unwrap();
    assert_eq!(store.step_run(subject).unwrap().unwrap().status, "completed");
    assert_eq!(store.latest_claim(subject, Some("work.person-done")).unwrap().unwrap()
        .body["fields"]["resolved_by"], "deadline");

    let missing_answer = run_cli(&socket, &[
        "work", "override", subject, "--as", "person/avery",
    ]).await;
    assert!(!missing_answer.status.success());
    let foreign = run_cli(&socket, &[
        "work", "override", subject, "--as", "person/robin", "--answer", "monday",
    ]).await;
    assert!(!foreign.status.success());
    let stale = run_cli(&socket, &[
        "work", "override", subject, "--as", "person/avery", "--answer", "monday",
        "--episode", "claim/stale-ask",
    ]).await;
    assert!(!stale.status.success());
    let override_args = [
        "work", "override", subject, "--as", "person/avery", "--answer", "monday",
    ];
    assert_eq!(value(&run_cli(&socket, &override_args).await)["status"], "completed");
    assert_eq!(value(&run_cli(&socket, &override_args).await)["status"], "completed");
    let claims = store.claims_for(subject, Some("work.person-override")).unwrap();
    assert_eq!(claims.len(), 1, "replaying the CLI override must not append another claim");
    assert_eq!(claims[0].actor.as_deref(), Some("person/avery"));
    assert_eq!(claims[0].body["fields"]["episode"], episode.id);
    assert_eq!(claims[0].body["fields"]["answer"]["id"], "monday");
    let shown = value(&run_cli(&socket, &["work", "show", subject]).await);
    let answers = shown["value"]["person_answers"].as_array().unwrap();
    assert_eq!(answers.len(), 1, "{shown}");
    assert_eq!(answers[0]["respondent"], "person/avery");
    assert_eq!(answers[0]["answer"]["id"], "monday");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attention_discuss_starts_a_durable_inbox_thread_and_retries_exactly() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    store.configure_thread_write_rollout([]);
    let intent = fractal_daemon::graph::parse_intent(
        "version 2\nagent \"asker\" { workspace \"/tmp\"; command \"true\" }",
        store.origin(),
    )
    .unwrap();
    store.apply_internal(&intent, "cli-discuss-asker").unwrap();
    let actor = format!("agent/{}.asker", store.origin());
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    value(
        &run_cli(
            &socket,
            &[
                "work",
                "ask",
                "--for",
                "person/avery",
                "--title",
                "Choose release date",
                "--reason",
                "The release needs a date",
                "--new-run",
                "release-date",
                "--as",
                &actor,
                "--idempotency-key",
                "cli-discuss-ask",
            ],
        )
        .await,
    );
    let listed = value(&run_cli(&socket, &["attention", "ls", "--as", "person/avery"]).await);
    let item = &listed["value"]["items"][0];
    let attention_id = item["id"].as_str().unwrap();
    let sent = run_cli(
        &socket,
        &[
            "attention",
            "discuss",
            attention_id,
            "--as",
            "person/avery",
            "--body",
            "Why does it need a date?",
            "--idempotency-key",
            "cli-discuss-thread",
        ],
    )
    .await;
    assert!(sent.status.success(), "{}", failure(&sent));
    let receipt = value(&sent);
    let thread = receipt["affected_ids"][0].as_str().unwrap();
    let message = receipt["affected_ids"][1].as_str().unwrap();
    let summary = fractal_daemon::store::thread_metadata::summary(&store, "person/avery", thread).unwrap();
    assert_eq!(summary.title, "Choose release date");
    assert_eq!(summary.agent_id, actor);
    assert_eq!(summary.message_count, 1);
    let creation = store.claims_for(thread, Some("thread.created")).unwrap().remove(0);
    assert_eq!(creation.body["fields"]["origin_source"], item["source_id"]);
    assert_eq!(creation.body["fields"]["origin_episode"], item["episode"]);
    let sent_claim = store.claims_for(message, Some("message.sent")).unwrap().remove(0);
    assert_eq!(sent_claim.body["fields"]["thread_id"], thread);
    assert_eq!(sent_claim.body["fields"]["content"], "Why does it need a date?");
    let retry = value(&run_cli(&socket, &[
        "alerts", "discuss", attention_id, "--as", "person/avery", "--body",
        "Why does it need a date?", "--idempotency-key", "cli-discuss-thread",
    ]).await);
    assert_eq!(retry["affected_ids"], receipt["affected_ids"]);
    assert_eq!(retry["operation_id"], receipt["operation_id"]);
    assert_eq!(store.claims_for(thread, Some("thread.created")).unwrap().len(), 1);
    assert_eq!(fractal_daemon::store::thread_metadata::summary(&store, "person/avery", thread).unwrap().message_count, 1);
    let mismatch = run_cli(&socket, &[
        "alerts", "discuss", attention_id, "--as", "person/avery", "--body",
        "A changed request", "--idempotency-key", "cli-discuss-thread",
    ]).await;
    assert!(!mismatch.status.success(), "same key must not accept changed input");
    let overridden = run_cli(&socket, &[
        "alerts", "discuss", attention_id, "--as", "person/avery", "--body", "hello",
        "--to", "agent/other",
    ]).await;
    assert!(!overridden.status.success(), "Inbox responsibility cannot be overridden");
    let nobody = run_cli(
        &socket,
        &[
            "attention",
            "discuss",
            attention_id,
            "--as",
            "person/robin",
            "--body",
            "hello",
        ],
    )
    .await;
    assert!(!nobody.status.success());
    assert!(String::from_utf8_lossy(&nobody.stderr).contains("not currently actionable"));
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attention_discuss_requires_the_configured_fallback_for_a_person_owned_source() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    store.configure_thread_write_rollout([]);
    let intent = fractal_daemon::graph::parse_intent(
        r#"version 2
agent "discussion" { workspace "/tmp"; command "true" }
agent "other-discussion" { workspace "/tmp"; command "true" }
mission "owner-decision" state="ready" {
  goal "A person-owned source";
  step "review" { assigned-to "person/avery"; goal "Choose a path"; }
}
"#, store.origin(),
    ).unwrap();
    store.apply_internal(&intent, "declare-fallback-source").unwrap();
    let agent = format!("agent/{}.discussion", store.origin());
    let run = store.create_mission_run(&MissionRunRequest {
        mission: "owner-decision".into(), revision: None, workspace: "/tmp".into(),
        requester: Some("person/avery".into()), mode: Some("run".into()),
        inputs: BTreeMap::new(), idempotency_key: "person-owned-source".into(),
    }).unwrap();
    let source = run.steps.into_iter().find(|step| step.step == "review").unwrap();
    store.set_step_state(&source.subject, "ready", None).unwrap();
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await
    });
    for _ in 0..100 {
        if socket.exists() { break; }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let args = ["alerts", "discuss", source.subject.as_str(), "--as", "person/avery",
        "--body", "Explain the choices", "--idempotency-key", "person-owned-discussion"];
    let refused = run_cli(&socket, &args).await;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("inbox_fallback_agent"), "{}", failure(&refused));
    store.configure_inbox_fallback_agent(Some(&agent)).unwrap();
    let receipt = value(&run_cli(&socket, &args).await);
    let thread = receipt["affected_ids"][0].as_str().unwrap();
    let summary = fractal_daemon::store::thread_metadata::summary(&store, "person/avery", thread).unwrap();
    assert_eq!(summary.agent_id, agent);
    assert_eq!(summary.message_count, 1);
    let creation = store.claims_for(thread, Some("thread.created")).unwrap().remove(0);
    assert_eq!(creation.body["fields"]["origin_source"], source.subject);
    let message = receipt["affected_ids"][1].as_str().unwrap();
    let other_agent = format!("agent/{}.other-discussion", store.origin());
    store.configure_inbox_fallback_agent(Some(&other_agent)).unwrap();
    let before = store.graph.index().unwrap();
    let changed = run_cli(&socket, &args).await;
    assert!(!changed.status.success(), "stateless retries cannot retarget a prior accepted start");
    assert_eq!(store.graph.index().unwrap(), before, "a changed source must not append a replacement");
    assert_eq!(store.claims_for(thread, Some("thread.created")).unwrap().len(), 1);
    assert_eq!(store.claims_for(message, Some("message.sent")).unwrap().len(), 1);
    assert_eq!(fractal_daemon::store::thread_metadata::summary(&store, "person/avery", thread).unwrap().agent_id, agent);
    value(&run_cli(&socket, &["work", "done", source.subject.as_str(), "--as", "person/avery", "--summary", "Done"]).await);
    let before = store.graph.index().unwrap();
    let resolved = run_cli(&socket, &args).await;
    assert!(!resolved.status.success());
    assert!(String::from_utf8_lossy(&resolved.stderr).contains("not currently actionable"));
    assert_eq!(store.graph.index().unwrap(), before, "a resolved source cannot create a replacement thread");
    assert_eq!(fractal_daemon::store::thread_metadata::summary(&store, "person/avery", thread).unwrap().message_count, 1);
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_structured_choice_returns_the_selected_option_as_data() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let intent = fractal_daemon::graph::parse_intent(
        "version 2\nagent \"asker\" { workspace \"/tmp\"; command \"true\" }",
        store.origin(),
    )
    .unwrap();
    store
        .apply_internal(&intent, "cli-structured-asker")
        .unwrap();
    let actor = format!("agent/{}.asker", store.origin());
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let request = root.path().join("request.json");
    std::fs::write(
        &request,
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "type": "choice",
            "question": "How should an oversized missions tree load?",
            "why_person": "It changes what every client shows.",
            "recommendation": {"answer": "paged", "reason": "Nothing fails for a large fleet."},
            "answers": [
                {"id": "paged", "label": "Page it", "consequence": "Clients read pages with explicit metadata."},
                {"id": "limit", "label": "Fail past a limit", "consequence": "Large trees return an error."}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let ask = value(
        &run_cli(
            &socket,
            &[
                "work",
                "ask",
                "--for",
                "person/avery",
                "--title",
                "Oversized missions tree",
                "--request",
                request.to_str().unwrap(),
                "--new-run",
                "tree-size",
                "--as",
                &actor,
                "--idempotency-key",
                "tree-size",
            ],
        )
        .await,
    );
    let subject = ask["subject"].as_str().unwrap();
    // Without --reason, the person reads the request's question.
    assert_eq!(
        ask["goals"][0],
        "How should an oversized missions tree load?"
    );
    let listed = value(&run_cli(&socket, &["attention", "ls", "--as", "person/avery"]).await);
    let item = &listed["value"]["items"][0];
    assert_eq!(item["source_id"], subject);
    assert_eq!(item["request"]["type"], "choice");
    assert_eq!(item["request"]["answers"][0]["id"], "paged");
    let words = run_cli(
        &socket,
        &[
            "work",
            "done",
            subject,
            "--as",
            "person/avery",
            "--summary",
            "paged please",
        ],
    )
    .await;
    assert!(!words.status.success());
    assert!(String::from_utf8_lossy(&words.stderr).contains("answer-required"));
    let done = value(
        &run_cli(
            &socket,
            &[
                "work",
                "done",
                subject,
                "--as",
                "person/avery",
                "--answer",
                "paged",
            ],
        )
        .await,
    );
    assert_eq!(done["status"], "completed");
    let shown = value(&run_cli(&socket, &["work", "show", subject]).await);
    let answer = &shown["value"]["person_answers"][0];
    assert_eq!(answer["respondent"], "person/avery");
    assert_eq!(answer["summary"], "Page it");
    assert_eq!(
        answer["answer"],
        serde_json::json!({"type": "choice", "outcome": "selected", "id": "paged", "label": "Page it"})
    );
    let human = run_cli_human(&socket, &["work", "show", subject]).await;
    assert!(
        String::from_utf8_lossy(&human.stdout).contains("Person answer: selected paged: Page it")
    );
    server.abort();
}

/// An update brings a person what they asked for: it reaches their home without stopping the
/// poster, only for the person's own work, and opening it reads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_update_reaches_home_only_for_asked_work_and_opening_reads_it() {
    assert_update_opening_reads(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_update_public_attention_id_reads_only_when_the_person_opens_it() {
    assert_update_opening_reads(true).await;
}

async fn assert_update_opening_reads(public_id: bool) {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let intent = fractal_daemon::graph::parse_intent(
        r#"version 2
agent "reporter" { workspace "/tmp"; command "true" }
mission "release-report" state="ready" {
  goal "Report on the release.";
  step "report" { assigned-to "agent/reporter"; goal "Report on the release."; }
}
"#,
        store.origin(),
    )
    .unwrap();
    store.apply_internal(&intent, "cli-update").unwrap();
    let run = store
        .create_mission_run(&fractal_daemon::model::MissionRunRequest {
            mission: "release-report".into(),
            revision: None,
            workspace: "/tmp".into(),
            requester: Some("person/avery".into()),
            mode: Some("run".into()),
            inputs: Default::default(),
            idempotency_key: "release-report".into(),
        })
        .unwrap();
    let actor = format!("agent/{}.reporter", store.origin());
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let update = |person: &'static str| {
        let socket = socket.clone();
        let actor = actor.clone();
        let run = run.subject.clone();
        async move {
            run_cli(
                &socket,
                &[
                    "work",
                    "update",
                    "--for",
                    person,
                    "--about",
                    &run,
                    "--title",
                    "Release notes are ready",
                    "--body",
                    "The notes cover all three fixes.",
                    "--speech",
                    "Your release notes are ready.",
                    "--as",
                    &actor,
                    "--idempotency-key",
                    "release-notes",
                ],
            )
            .await
        }
    };
    let refused = update("person/someone-else").await;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("update-not-asked"));
    let posted = value(&update("person/avery").await);
    let subject = posted["subject"].as_str().unwrap().to_owned();

    let listed = value(&run_cli(&socket, &["attention", "ls", "--as", "person/avery"]).await);
    let item = &listed["value"]["items"][0];
    assert_eq!(item["source_id"], subject);
    assert_eq!(item["attention_kind"], "person-step");
    assert_eq!(item["title"], "Release notes are ready");
    // Not a request: clients that predate updates read it as a free-text card.
    assert!(item["request"].is_null(), "{item}");
    assert_eq!(item["update"]["about"], run.subject);
    assert_eq!(item["update"]["speech"], "Your release notes are ready.");
    assert_eq!(
        item["action_parameters"]["work.done"]["answer"],
        serde_json::json!({"id": "read"})
    );

    let attention_id = item["id"].as_str().unwrap();
    // Merely resolving the public card cannot read the update for the person.
    let client = fractal_client::Client::unix_as(&socket, "person/avery");
    client.attention_get(attention_id).await.unwrap();
    for target in [attention_id, subject.as_str()] {
        let inspected = value(
            &run_cli_with_agent_env(
                &socket,
                &actor,
                &["attention", "show", target, "--as", "person/avery"],
            )
            .await,
        );
        assert_eq!(inspected["subject"], subject);
        assert_eq!(inspected["request"]["type"], "update");
    }
    let still_open = client.attention_list(None, None, false).await.unwrap();
    assert_eq!(still_open.value.items.len(), 1);
    let fractal_client::Resource::Attention(card) = &still_open.value.items[0] else {
        panic!("expected an attention card");
    };
    assert_eq!(
        card.update.as_ref().and_then(|update| update.speech.as_deref()),
        Some("Your release notes are ready.")
    );
    assert_eq!(store.step_run(&subject).unwrap().unwrap().status, "ready");

    let opened = run_cli_human(
        &socket,
        &[
            "attention",
            "show",
            if public_id { attention_id } else { &subject },
            "--as",
            "person/avery",
        ],
    )
    .await;
    assert!(opened.status.success(), "{opened:?}");
    let text = String::from_utf8_lossy(&opened.stdout);
    assert!(text.contains("The notes cover all three fixes."), "{text}");
    assert!(
        text.contains(&format!("UPDATE  you asked in {}", run.subject)),
        "{text}"
    );
    assert!(
        text.contains("Read: this update has left your home."),
        "{text}"
    );
    let listed = value(&run_cli(&socket, &["attention", "ls", "--as", "person/avery"]).await);
    assert_eq!(listed["value"]["items"], serde_json::json!([]));
    for target in [attention_id, subject.as_str()] {
        let refused = run_cli(
            &socket,
            &["attention", "show", target, "--as", "person/avery"],
        )
        .await;
        assert!(!refused.status.success(), "{refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("not currently actionable"));
    }
    let shown = value(&run_cli(&socket, &["work", "show", &subject]).await);
    assert_eq!(
        shown["value"]["person_answers"][0]["answer"],
        serde_json::json!({"type": "update", "outcome": "read"})
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn canonical_product_cli_uses_real_client_v0_envelopes_and_fences() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    state
        .store
        .append_claim(&ClaimInput {
            subject: "agent/cli-runtime".into(),
            kind: "runtime.observed".into(),
            actor: Some("agent/cli-runtime".into()),
            fields: BTreeMap::from([
                ("runtime_id".into(), Value::String("cli-runtime".into())),
                (
                    "incarnation_id".into(),
                    Value::String("cli-runtime:i1".into()),
                ),
                ("status".into(), Value::String("running".into())),
                ("reachability".into(), Value::String("local".into())),
            ]),
            evidence: Vec::new(),
            expected_subject: None,
            idempotency_key: None,
        })
        .unwrap();
    let source = r#"version 2
mission "cli/root" state="ready" {
  goal "Expose nested work."
  step "child" { agentless }
}
mission "cli/child" state="ready" {
  goal "Prove list and detail use the same replicated projection."
  agent "remote" { workspace "/tmp"; command "true"; restart "never" }
  step "nested" {
    assigned-to "agent/${ST_MISSION_RUN}/remote"
    goal "Remain visible through client-v0."
  }
}
"#;
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let planned = store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    store
        .apply(&intent, &planned.subject_tokens, "cli-nested-work-source")
        .unwrap();
    let root_run = store
        .create_mission_run(&MissionRunRequest {
            mission: "cli/root".into(),
            revision: None,
            workspace: "/tmp".into(),
            requester: Some("person/alex".into()),
            mode: Some("run".into()),
            inputs: BTreeMap::new(),
            idempotency_key: "cli-root-run".into(),
        })
        .unwrap();
    let child_run = store
        .create_child_mission_run(
            &MissionRunRequest {
                mission: "cli/child".into(),
                revision: None,
                workspace: "/tmp".into(),
                requester: Some("person/alex".into()),
                mode: Some("run".into()),
                inputs: BTreeMap::new(),
                idempotency_key: "cli-child-run".into(),
            },
            &root_run,
            &root_run.steps[0].subject,
            None,
        )
        .unwrap();
    let nested_work = child_run.steps[0].subject.clone();
    store.set_step_state(&nested_work, "ready", None).unwrap();
    state
        .store
        .append_claim(&ClaimInput {
            subject: "host/discovered-history".into(),
            kind: "transport.observed".into(),
            actor: Some("daemon/runtime".into()),
            fields: BTreeMap::from([
                ("status".into(), Value::String("up".into())),
                ("protocol".into(), Value::String("fabric-loopback".into())),
                ("last_success_at".into(), Value::from(1_u64)),
            ]),
            evidence: Vec::new(),
            expected_subject: None,
            idempotency_key: None,
        })
        .unwrap();
    state
        .store
        .append_claim(&ClaimInput {
            subject: "agent/cli-stopped".into(),
            kind: "runtime.observed".into(),
            actor: Some("agent/cli-stopped".into()),
            fields: BTreeMap::from([
                ("runtime_id".into(), Value::String("cli-stopped".into())),
                (
                    "incarnation_id".into(),
                    Value::String("cli-stopped:i1".into()),
                ),
                ("status".into(), Value::String("stopped".into())),
                ("reachability".into(), Value::String("local".into())),
            ]),
            evidence: Vec::new(),
            expected_subject: None,
            idempotency_key: None,
        })
        .unwrap();
    state
        .store
        .append_client_operation_claim(&ClaimInput {
            subject: "custom/client/cli-device".into(),
            kind: "custom.client.pairing-completed".into(),
            actor: Some("person/alex".into()),
            fields: BTreeMap::from([
                (
                    "credential_hash".into(),
                    Value::String(hex::encode(Sha256::digest(b"cli credential"))),
                ),
                ("device_id".into(), Value::String("device/cli".into())),
                ("person_id".into(), Value::String("person/alex".into())),
                (
                    "session_actor".into(),
                    Value::String("person/alex/session/cli".into()),
                ),
                ("scopes".into(), serde_json::json!(["read.projections"])),
                ("expires_at_unix_ms".into(), serde_json::json!(u64::MAX / 2)),
            ]),
            evidence: Vec::new(),
            expected_subject: None,
            idempotency_key: None,
        })
        .unwrap();

    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists(), "client-v0 test socket did not appear");

    let now = value(&run_cli(&socket, &["now", "--as", "person/alex"]).await);
    assert_eq!(now["api_version"], "fractal.client.v0");
    assert_eq!(now["value"]["collection"], "now");
    assert_eq!(now["value"]["filters"]["person"], "person/alex");

    for arguments in [
        vec!["alerts", "ls", "--as", "person/alex"],
        vec!["attention", "ls", "--as", "person/alex"],
        vec!["agents", "ls"],
        vec!["agents", "tree"],
        vec!["work", "ls"],
        vec!["terminals", "ls"],
    ] {
        let page = value(&run_cli(&socket, &arguments).await);
        assert_eq!(page["api_version"], "fractal.client.v0", "{arguments:?}");
        assert_eq!(page["value"]["kind"], "page", "{arguments:?}");
        assert!(page["value"]["items"].is_array(), "{arguments:?}");
        assert!(page["value"]["filters"].is_object(), "{arguments:?}");
    }

    let work = value(&run_cli(&socket, &["work", "ls"]).await);
    let listed = work["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == nested_work)
        .expect("the nested remote-owned step is listed");
    assert_eq!(listed["mission_run_id"], child_run.subject);
    let detail = value(&run_cli(&socket, &["work", "show", &nested_work]).await);
    assert_eq!(detail["value"]["id"], nested_work);
    assert_eq!(detail["value"]["mission_run_id"], child_run.subject);
    let human_detail = run_cli_human(&socket, &["work", "show", &nested_work]).await;
    assert!(human_detail.status.success());
    let human_detail = String::from_utf8(human_detail.stdout).unwrap();
    assert!(human_detail.starts_with(&format!("WORK  {nested_work}")));
    assert!(human_detail.contains("Goal: Remain visible through client-v0."));
    let inherited = value(
        &run_cli_with_agent_env(&socket, "agent/ambient.must-not-filter", &["work", "ls"]).await,
    );
    assert_eq!(inherited["value"]["filters"], serde_json::json!({}));
    assert!(
        inherited["value"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == nested_work),
        "an inherited ST_AGENT must not silently filter a human work inventory"
    );

    let first_agent = value(&run_cli(&socket, &["agents", "ls", "--all", "--limit", "1"]).await);
    assert_eq!(first_agent["value"]["page"]["limit"], 1);
    assert!(first_agent["value"]["page"]["next_cursor"].is_string());

    let machines = value(&run_cli(&socket, &["machines"]).await);
    assert_eq!(machines["api_version"], "fractal.client.v0");
    assert_eq!(machines["value"]["items"][0]["id"], "machine/client-v0-cli");
    assert_eq!(machines["value"]["items"][0]["kind"], "machine");
    assert_eq!(
        machines["value"]["items"][0]["runtime_ids"][0],
        "runtime/cli-runtime"
    );
    assert_eq!(
        machines["value"]["items"][0]["capacity"]["state"],
        "unknown"
    );
    assert_eq!(
        machines["value"]["items"][0]["occupancy"]["running_runtimes"],
        1
    );
    assert!(
        machines["value"]["items"][0]["projects"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(machines["value"]["items"][1]["id"], "machine/offline-peer");
    assert_eq!(machines["value"]["items"][1]["state"], "last-seen");
    assert!(
        machines["value"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != "machine/discovered-history")
    );
    let local_revision = machines["value"]["items"][0]["revision"].clone();
    let local_updated_at = machines["value"]["items"][0]["updated_at"].clone();
    store
        .append_claim(&ClaimInput {
            subject: "message/unrelated-machine-revision".into(),
            kind: "message.sent".into(),
            actor: Some("agent/sender".into()),
            fields: BTreeMap::from([
                ("from".into(), Value::String("agent/sender".into())),
                ("to".into(), Value::String("agent/recipient".into())),
                ("content".into(), Value::String("unrelated".into())),
                ("status".into(), Value::String("sent".into())),
                ("title".into(), Value::Null),
                ("in_reply_to".into(), Value::Null),
                ("tags".into(), Value::Array(Vec::new())),
            ]),
            evidence: Vec::new(),
            expected_subject: None,
            idempotency_key: None,
        })
        .unwrap();
    let unchanged_machines = value(&run_cli(&socket, &["machines"]).await);
    assert_eq!(
        unchanged_machines["value"]["items"],
        machines["value"]["items"]
    );
    assert_eq!(
        unchanged_machines["value"]["items"][0]["revision"],
        local_revision
    );
    assert_eq!(
        unchanged_machines["value"]["items"][0]["updated_at"],
        local_updated_at
    );
    let machine_history = value(&run_cli(&socket, &["machines", "--all"]).await);
    assert_eq!(
        machine_history["value"]["items"][0]["runtime_ids"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        machine_history["value"]["items"][0]["occupancy"]["running_runtimes"],
        1
    );
    let discovered = machine_history["value"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "machine/discovered-history")
        .unwrap();
    assert_eq!(discovered["operational"]["layer"], "history");
    assert_eq!(discovered["operational"]["actionable"], false);
    assert!(
        discovered["operational"]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "discovered-history")
    );

    let activity = value(&run_cli(&socket, &["activity", "--limit", "10"]).await);
    assert_eq!(activity["api_version"], "fractal.client.v0");
    assert_eq!(activity["value"]["kind"], "event-page");

    let devices = value(&run_cli(&socket, &["devices", "--as", "person/alex"]).await);
    assert_eq!(devices["value"]["items"][0]["id"], "device/cli");
    assert_eq!(devices["value"]["items"][0]["state"], "active");

    let pairing = value(
        &run_cli(
            &socket,
            &["devices", "--as", "person/alex", "pair", "test-phone"],
        )
        .await,
    );
    assert_eq!(pairing["api_version"], "fractal.client.v0");
    assert_eq!(pairing["value"]["kind"], "pairing-challenge");

    let revoked = value(
        &run_cli(
            &socket,
            &["devices", "--as", "person/alex", "revoke", "device/cli"],
        )
        .await,
    );
    assert_eq!(revoked["api_version"], "fractal.client.v0");
    assert_eq!(revoked["value"]["status"], "completed");

    let current = value(&run_cli(&socket, &["devices", "--as", "person/alex"]).await);
    assert!(current["value"]["items"].as_array().unwrap().is_empty());
    let history = value(&run_cli(&socket, &["devices", "--as", "person/alex", "--all"]).await);
    assert_eq!(history["value"]["items"][0]["state"], "revoked");

    for (arguments, heading) in [
        // Nothing waits on alex: now says nothing about alerts, not even a zero.
        (vec!["now", "--as", "person/alex"], "Work: fractal work ls"),
        (vec!["machines"], "MACHINES"),
        (vec!["activity", "--limit", "10"], "ACTIVITY"),
        (vec!["devices", "--as", "person/alex", "--all"], "DEVICES"),
        (vec!["alerts", "ls", "--as", "person/alex"], "ALERTS FOR"),
        // The older name still works.
        (vec!["attention", "ls", "--as", "person/alex"], "ALERTS FOR"),
        (vec!["agents", "ls"], "AGENTS"),
        (vec!["agents", "tree"], "AGENT TREE"),
        (vec!["work", "ls"], "WORK"),
        (vec!["terminals", "ls"], "TERMINALS"),
        (vec!["conversations", "ls", "person/alex"], "MESSAGES"),
    ] {
        let output = run_cli_human(&socket, &arguments).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rendered = String::from_utf8(output.stdout).unwrap();
        assert!(rendered.starts_with(heading), "{rendered}");
        assert!(!rendered.contains("api_version"), "{rendered}");
        assert!(!rendered.contains("request_id"), "{rendered}");
        assert!(!rendered.contains("snapshot"), "{rendered}");
    }

    server.abort();
}

async fn run_queue_cli(socket: &Path, config_home: &Path, json: bool, args: &[&str]) -> Output {
    let binary = test_bin!("fractal-fixture").to_path_buf();
    let socket = socket.to_path_buf();
    let config_home = config_home.to_path_buf();
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        let mut command = fractal_daemon::test_support::command(binary);
        // Queue operator commands use the fixture's person, not the invoking harness seat.
        command.env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
            .env_remove("ST_MISSION_RUN")
            .env("XDG_CONFIG_HOME", config_home)
            .arg("--endpoint")
            .arg(socket);
        if json {
            command.arg("--json");
        }
        command.args(args).output().unwrap()
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_queue_cli_shows_seat_order_and_records_person_and_agent_moves() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let config_home = root.path().join("config");
    std::fs::create_dir_all(config_home.join("st3")).unwrap();
    std::fs::write(
        config_home.join("st3/config.toml"),
        "person = \"person/config-operator\"\n",
    )
    .unwrap();
    let state = test_state(root.path());
    let store = state.store.clone();
    let source = r#"version 2
agent "queue-seat" { workspace "/tmp"; command "true" }
agent "queue-chief" {
  workspace "/tmp"
  command "true"
  queue-authority { move "client-v0-cli.queue-seat" }
}
mission "queued-work" state="ready" {
  concurrent-runs
  goal "Give the durable seat one step in each run."
  step "work" { assigned-to "agent/client-v0-cli.queue-seat" }
}
"#;
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let planned = store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    store
        .apply(&intent, &planned.subject_tokens, "cli-queue-missions")
        .unwrap();
    let mut runs = Vec::new();
    for index in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let run = store
            .create_mission_run(&MissionRunRequest {
                mission: "queued-work".into(),
                revision: None,
                workspace: "/tmp".into(),
                requester: Some("person/requester".into()),
                mode: Some("run".into()),
                inputs: BTreeMap::new(),
                idempotency_key: format!("cli-queue-run-{index}"),
            })
            .unwrap();
        store
            .set_step_state(&run.steps[0].subject, "ready", None)
            .unwrap();
        runs.push(run);
    }
    let seat = runs[0].steps[0].assigned_to.clone().unwrap();
    let run = |index: usize| runs[index].subject.as_str();
    let step = |index: usize| runs[index].steps[0].subject.as_str();

    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists(), "client-v0 test socket did not appear");

    let queue =
        value(&run_queue_cli(&socket, &config_home, true, &["agents", "queue", &seat]).await);
    assert_eq!(queue["api_version"], "fractal.client.v0");
    assert_eq!(queue["value"]["kind"], "agent-queue");
    assert_eq!(queue["value"]["next_work_id"], step(0));

    let bare = seat.strip_prefix("agent/").unwrap();
    let human = run_queue_cli(&socket, &config_home, false, &["agents", "queue", bare]).await;
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(
        human.starts_with(&format!("AGENT QUEUE  {seat}\n")),
        "{human}"
    );
    assert!(human.contains("CURRENT      none\n"), "{human}");
    assert!(
        human.contains(&format!("NEXT WORK    {}\n", step(0))),
        "{human}"
    );
    assert!(
        human.contains(&format!("  1. {}  ready  next {}\n", run(0), step(0))),
        "{human}"
    );
    assert!(
        human.contains(&format!("  3. {}  ready  {}\n", run(2), step(2))),
        "{human}"
    );
    assert!(human.contains("MOVES        0 total\n"), "{human}");

    let moved = run_queue_cli(
        &socket,
        &config_home,
        false,
        &[
            "agents",
            "queue",
            "move",
            &seat,
            run(2),
            "--top",
            "--reason",
            "the release needs it first",
            "--as",
            "person/queue-operator",
        ],
    )
    .await;
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    let moved = String::from_utf8(moved.stdout).unwrap();
    assert!(
        moved.contains(&format!("  1. {}  ready  next {}\n", run(2), step(2))),
        "{moved}"
    );
    assert!(moved.contains("MOVES        1 total\n"), "{moved}");
    assert!(
        moved.contains(&format!(
            "  person/queue-operator moved {} to the top: the release needs it first\n",
            run(2)
        )),
        "{moved}"
    );

    let result = value(
        &run_queue_cli(
            &socket,
            &config_home,
            true,
            &["agents", "queue", "move", &seat, run(0), "--after", run(1)],
        )
        .await,
    );
    assert_eq!(result["value"]["status"], "completed");
    let queue =
        value(&run_queue_cli(&socket, &config_home, true, &["agents", "queue", &seat]).await);
    let order = queue["value"]["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["mission_run_id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(order, [run(2), run(1), run(0)]);
    assert_eq!(
        queue["value"]["moves"][0]["actor_id"],
        "person/config-operator"
    );
    assert_eq!(queue["value"]["moves"][0]["placement"], "after");
    assert_eq!(queue["value"]["moves"][0]["anchor_run_id"], run(1));

    // Another agent moves the seat's runs as itself.
    let chief = "agent/client-v0-cli.queue-chief";
    let moved = run_queue_cli(
        &socket,
        &config_home,
        false,
        &[
            "agents",
            "queue",
            "move",
            &seat,
            run(1),
            "--top",
            "--reason",
            "the chief needs it first",
            "--as",
            chief,
        ],
    )
    .await;
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    let moved = String::from_utf8(moved.stdout).unwrap();
    assert!(
        moved.contains(&format!("  1. {}  ready  next {}\n", run(1), step(1))),
        "{moved}"
    );
    assert!(
        moved.contains(&format!(
            "  {chief} moved {} to the top: the chief needs it first\n",
            run(1)
        )),
        "{moved}"
    );
    let claim = value(
        &run_queue_cli(
            &socket,
            &config_home,
            true,
            &[
                "agents",
                "queue",
                "move",
                &seat,
                run(0),
                "--before",
                run(1),
                "--as",
                chief,
            ],
        )
        .await,
    );
    assert_eq!(claim["kind"], "agent.queue.moved");
    assert_eq!(claim["actor"], chief);
    assert_eq!(claim["subject"], seat);
    assert_eq!(claim["body"]["fields"]["anchor"], run(1));
    let queue =
        value(&run_queue_cli(&socket, &config_home, true, &["agents", "queue", &seat]).await);
    assert_eq!(queue["value"]["runs"][0]["mission_run_id"], run(0));
    assert_eq!(queue["value"]["moves"][0]["actor_id"], chief);
    assert_eq!(queue["value"]["move_count"], 4);

    // Free mode: the seat moves its own queue without a grant.
    let claim = value(
        &run_queue_cli(
            &socket,
            &config_home,
            true,
            &[
                "agents",
                "queue",
                "move",
                &seat,
                run(2),
                "--top",
                "--as",
                &seat,
            ],
        )
        .await,
    );
    assert_eq!(claim["actor"], seat);
    let refused = run_queue_cli(
        &socket,
        &config_home,
        false,
        &[
            "agents",
            "queue",
            "move",
            &seat,
            run(2),
            "--top",
            "--as",
            "operator",
        ],
    )
    .await;
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("`person/NAME` or `agent/PATH`"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    let refused = run_queue_cli(
        &socket,
        &config_home,
        false,
        &[
            "agents",
            "queue",
            "move",
            &seat,
            "mission-run/absent",
            "--bottom",
        ],
    )
    .await;
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("is not queued"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_and_missions_show_print_what_the_worker_last_reported() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let source = r#"version 2
agent "reporter" { workspace "/tmp"; command "true" }
mission "reported-work" state="ready" {
  goal "Show what the worker said."
  step "docs" { assigned-to "agent/client-v0-cli.reporter" }
  step "build" {
    title "Build the parser"
    assigned-to "agent/client-v0-cli.reporter"
  }
}
"#;
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let planned = store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    store
        .apply(&intent, &planned.subject_tokens, "cli-reported-mission")
        .unwrap();
    let run = store
        .create_mission_run(&MissionRunRequest {
            mission: "reported-work".into(),
            revision: None,
            workspace: "/tmp".into(),
            requester: Some("person/requester".into()),
            mode: Some("run".into()),
            inputs: BTreeMap::new(),
            idempotency_key: "cli-reported-run".into(),
        })
        .unwrap();
    let step = |path: &str| {
        run.steps
            .iter()
            .find(|step| step.step == path)
            .unwrap()
            .clone()
    };
    let (docs, build) = (step("docs"), step("build"));
    let seat = build.assigned_to.clone().unwrap();
    let request = |key: &str, summary: &str| fractal_daemon::model::WorkRequest {
        wait_ms: None,
        actor: Some(seat.clone()),
        incarnation: Some("reporter:1".into()),
        summary: Some(summary.into()),
        reason: None,
        evidence: Vec::new(),
        idempotency_key: key.into(),
    };
    for (subject, action, key, summary) in [
        (&docs.subject, "claim", "docs-claim", "Starting the docs"),
        (
            &docs.subject,
            "progress",
            "docs-progress",
            "Drafting the guide",
        ),
        (
            &docs.subject,
            "complete",
            "docs-complete",
            "Published the guide",
        ),
        (&build.subject, "claim", "build-claim", "Starting the build"),
        (
            &build.subject,
            "progress",
            "build-progress",
            "Tests pass; opening the pull request",
        ),
    ] {
        if action == "claim" {
            store.set_step_state(subject, "ready", None).unwrap();
        }
        store
            .work_action(subject, action, &request(key, summary))
            .unwrap();
    }

    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists(), "client-v0 test socket did not appear");

    let agent = run_cli_human(&socket, &["agents", "show", &seat]).await;
    assert!(
        agent.status.success(),
        "{}",
        String::from_utf8_lossy(&agent.stderr)
    );
    let agent = String::from_utf8(agent.stdout).unwrap();
    assert!(
        agent.contains(&format!(
            "CURRENT WORK {}\nCURRENT STEP Build the parser · working\n",
            build.subject
        )),
        "{agent}"
    );
    assert!(
        agent.contains("PROGRESS     Tests pass; opening the pull request · "),
        "{agent}"
    );
    assert!(
        agent.contains(&format!(
            "CURRENT WORK {}\nCURRENT STEP docs · verifying\nDONE         Published the guide\n",
            docs.subject
        )),
        "a submitted step awaiting verification shows its completion summary: {agent}"
    );

    let mission = run_cli_human(&socket, &["missions", "show", &run.subject]).await;
    assert!(
        mission.status.success(),
        "{}",
        String::from_utf8_lossy(&mission.stderr)
    );
    let mission = String::from_utf8(mission.stdout).unwrap();
    assert!(
        mission.contains("  progress: Tests pass; opening the pull request\n"),
        "{mission}"
    );
    assert!(
        mission.contains("  done: Published the guide\n"),
        "{mission}"
    );
    assert!(!mission.contains("Drafting the guide"), "{mission}");

    let json = value(&run_cli(&socket, &["missions", "show", &run.subject]).await);
    let steps = json["steps"].as_array().unwrap();
    let reported = |path: &str| steps.iter().find(|step| step["step"] == path).unwrap();
    assert_eq!(
        reported("build")["progress_summary"],
        "Tests pass; opening the pull request"
    );
    assert!(reported("build")["progress_at_unix_ms"].is_u64());
    assert!(reported("build").get("completion_summary").is_none());
    assert_eq!(
        reported("docs")["completion_summary"],
        "Published the guide"
    );

    let shown = run_cli_human(&socket, &["work", "show", &docs.subject]).await;
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    assert!(
        String::from_utf8(shown.stdout)
            .unwrap()
            .contains("Submitted incarnation: reporter:1")
    );
    let shown = value(&run_cli(&socket, &["work", "show", &docs.subject]).await);
    assert_eq!(shown["value"]["submitted_incarnation"], "reporter:1");
    assert!(shown["value"]["claimant"].is_null());
    assert!(shown["value"]["claim_incarnation"].is_null());
    let client = fractal_client::Client::unix_as(&socket, "person/requester");
    let resource = client.work_get(&docs.subject).await.unwrap().value;
    let fractal_client::Resource::Work(work) = resource else {
        panic!("expected typed work")
    };
    assert_eq!(work.submitted_incarnation.as_deref(), Some("reporter:1"));

    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missions_queued_cli_matches_agents_queue_show() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let config_home = root.path().join("config");
    std::fs::create_dir_all(config_home.join("st3")).unwrap();
    std::fs::write(
        config_home.join("st3/config.toml"),
        "person = \"person/config-operator\"\n",
    )
    .unwrap();
    let state = test_state(root.path());
    let store = state.store.clone();
    let source = r#"version 2
agent "queued-alias-seat" { workspace "/tmp"; command "true" }
mission "queued-alias-work" state="ready" {
  concurrent-runs
  goal "Give the durable seat one step."
  step "work" { assigned-to "agent/client-v0-cli.queued-alias-seat" }
}
"#;
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let planned = store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    store
        .apply(&intent, &planned.subject_tokens, "cli-queued-alias")
        .unwrap();
    let run = store
        .create_mission_run(&MissionRunRequest {
            mission: "queued-alias-work".into(),
            revision: None,
            workspace: "/tmp".into(),
            requester: Some("person/requester".into()),
            mode: Some("run".into()),
            inputs: BTreeMap::new(),
            idempotency_key: "cli-queued-alias-run-0".into(),
        })
        .unwrap();
    store
        .set_step_state(&run.steps[0].subject, "ready", None)
        .unwrap();
    let seat = run.steps[0].assigned_to.clone().unwrap();

    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists(), "client-v0 test socket did not appear");

    let via_agents =
        value(&run_queue_cli(&socket, &config_home, true, &["agents", "queue", &seat]).await);
    let via_missions =
        value(&run_queue_cli(&socket, &config_home, true, &["missions", "queued", &seat]).await);
    // `request_id` is minted fresh per call; every other field must match exactly.
    assert_eq!(via_agents["value"], via_missions["value"]);
    assert_eq!(via_agents["snapshot"], via_missions["snapshot"]);
    assert_eq!(via_missions["value"]["kind"], "agent-queue");
    assert_eq!(via_missions["value"]["next_work_id"], run.steps[0].subject);

    let human_agents =
        run_queue_cli(&socket, &config_home, false, &["agents", "queue", &seat]).await;
    let human_missions =
        run_queue_cli(&socket, &config_home, false, &["missions", "queued", &seat]).await;
    assert!(human_agents.status.success());
    assert!(human_missions.status.success());
    assert_eq!(human_agents.stdout, human_missions.stdout);

    server.abort();
}

/// A runtime that starts nothing: a reconcile pass here only writes a run's own declarations.
struct NoRuntime;

impl fractal_daemon::reconcile::RuntimeControl for NoRuntime {
    fn snapshot_ptys(&self) -> anyhow::Result<Vec<fractal_daemon::reconcile::RuntimeObservation>> {
        Ok(Vec::new())
    }
    fn observe_exec(&self, _: &str) -> anyhow::Result<Option<fractal_daemon::reconcile::RuntimeObservation>> {
        Ok(None)
    }
    fn start(&self, _: &fractal_daemon::model::MemberSpec) -> anyhow::Result<()> {
        Ok(())
    }
    fn stop(&self, _: &str, _: bool, _: Option<&str>) -> anyhow::Result<()> {
        Ok(())
    }
    fn kill(&self, _: &str, _: bool, _: Option<&str>) -> anyhow::Result<()> {
        Ok(())
    }
    fn remove(&self, _: &str, _: bool) -> anyhow::Result<()> {
        Ok(())
    }
    fn screen(&self, _: &str) -> anyhow::Result<String> {
        Ok(String::new())
    }
    fn send_key(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn read_exec_log(&self, _: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

/// Run one reconcile pass as the store's own node, which writes each of its running missions'
/// lane declarations.
fn materialize_run_declarations(store: &Arc<Store>) {
    fractal_daemon::reconcile::Reconciler::new(
        store.clone(),
        Arc::new(NoRuntime),
        "client-v0-cli".into(),
        Arc::new(Notify::new()),
    )
    .reconcile_once()
    .unwrap();
}

async fn run_lane_cli(
    socket: &Path,
    config_home: &Path,
    agent: Option<&str>,
    json: bool,
    args: &[&str],
) -> Output {
    let binary = test_bin!("fractal-fixture").to_path_buf();
    let socket = socket.to_path_buf();
    let config_home = config_home.to_path_buf();
    let agent = agent.map(str::to_owned);
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        let mut command = fractal_daemon::test_support::command(binary);
        command.env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
            .env_remove("ST_MISSION_RUN")
            .env("XDG_CONFIG_HOME", config_home)
            .arg("--endpoint")
            .arg(socket);
        if let Some(agent) = agent {
            command.env("ST_AGENT", agent);
        }
        if json {
            command.arg("--json");
        }
        command.args(args).output().unwrap()
    })
    .await
    .unwrap()
}

fn lane_order(lane: &Value) -> Vec<String> {
    lane["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            entry["entry"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn failure(output: &Output) -> String {
    assert!(
        !output.status.success(),
        "expected a refusal, got {}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lanes_cli_keeps_one_ordered_lane_that_people_and_agents_change() {
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let config_home = root.path().join("config");
    std::fs::create_dir_all(config_home.join("st3")).unwrap();
    std::fs::write(
        config_home.join("st3/config.toml"),
        "person = \"person/config-operator\"\n",
    )
    .unwrap();
    let state = test_state(root.path());
    let store = state.store.clone();
    let source = r#"version 2
agent "lane-driver" { workspace "/tmp"; command "true" }
mission "example/merge-train" state="ready" {
  goal "Merge ready changes into main one at a time."
  lane "app" {
    entries "resource/github/acme/app/ci/pull-request/"
    approver "person/ada"
  }
  step "drive" { assigned-to "agent/lane-driver" }
}
"#;
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let planned = store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    store
        .apply(&intent, &planned.subject_tokens, "cli-lane-mission")
        .unwrap();
    let run = store
        .create_mission_run(&MissionRunRequest {
            mission: "example/merge-train".into(),
            revision: None,
            workspace: "/tmp".into(),
            requester: Some("person/requester".into()),
            mode: Some("run".into()),
            inputs: BTreeMap::new(),
            idempotency_key: "cli-lane-run".into(),
        })
        .unwrap();
    materialize_run_declarations(&store);
    let lane = format!(
        "lane/{}/app",
        run.subject.strip_prefix("mission-run/").unwrap()
    );
    let prefix = "resource/github/acme/app/ci/pull-request/";

    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists(), "client-v0 test socket did not appear");
    let cli = |agent: Option<&'static str>, json: bool, args: Vec<String>| {
        let socket = socket.clone();
        let config_home = config_home.clone();
        async move {
            let args = args.iter().map(String::as_str).collect::<Vec<_>>();
            run_lane_cli(&socket, &config_home, agent, json, &args).await
        }
    };
    let args = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();

    // The run's declaration made one open lane that `ls` lists and a short name finds.
    let listed = cli(None, false, args(&["lanes", "ls"])).await;
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert!(listed.starts_with("LANES  1\n"), "{listed}");
    assert!(
        listed.contains(&format!("  {lane}  0 entries\n")),
        "{listed}"
    );

    // A person joins with the configured identity, an agent names itself, and a repeated join
    // records nothing.
    let joined = value(
        &cli(
            None,
            true,
            args(&["lanes", "join", "app", "42", "--reason", "green"]),
        )
        .await,
    );
    assert!(joined["claim"]["id"].is_string(), "{joined}");
    assert_eq!(joined["lane"]["subject"], lane);
    assert_eq!(joined["lane"]["entries"][0]["entry"], format!("{prefix}42"));
    assert_eq!(
        joined["lane"]["entries"][0]["joined_by"],
        "person/config-operator"
    );
    assert_eq!(joined["lane"]["entries"][0]["state"], "waiting");
    let joined = value(
        &cli(
            None,
            true,
            args(&["lanes", "join", &lane, "#43", "--as", "agent/lane-worker"]),
        )
        .await,
    );
    assert_eq!(lane_order(&joined["lane"]), ["42", "43"]);
    let again = value(&cli(None, true, args(&["lanes", "join", "app", "42"])).await);
    assert!(again["claim"].is_null(), "{again}");
    assert_eq!(lane_order(&again["lane"]), ["42", "43"]);

    // A harness joins as its own seat without naming it, and cannot borrow a person.
    let harness = value(
        &cli(
            Some("agent/lane-harness"),
            true,
            args(&["lanes", "join", "app", "44"]),
        )
        .await,
    );
    assert_eq!(
        harness["lane"]["entries"][2]["joined_by"],
        "agent/lane-harness"
    );
    let borrowed = failure(
        &cli(
            Some("agent/lane-harness"),
            true,
            args(&["lanes", "approve", "app", "43", "--as", "person/ada"]),
        )
        .await,
    );
    assert!(
        borrowed.contains("cannot act as `person/ada`"),
        "{borrowed}"
    );

    // Moves in each placement; a move that names an entry outside the lane is refused.
    let moved = value(&cli(None, true, args(&["lanes", "move", "app", "44", "--top"])).await);
    assert_eq!(lane_order(&moved["lane"]), ["44", "42", "43"]);
    let moved = value(
        &cli(
            None,
            true,
            args(&["lanes", "move", "app", "43", "--before", "44"]),
        )
        .await,
    );
    assert_eq!(lane_order(&moved["lane"]), ["43", "44", "42"]);
    let moved = value(
        &cli(
            None,
            true,
            args(&[
                "lanes",
                "move",
                "app",
                "43",
                "--bottom",
                "--reason",
                "main moved",
            ]),
        )
        .await,
    );
    assert_eq!(lane_order(&moved["lane"]), ["44", "42", "43"]);
    let missing = failure(
        &cli(
            None,
            true,
            args(&["lanes", "move", "app", "42", "--after", "99"]),
        )
        .await,
    );
    assert!(
        missing.contains(&format!("`{prefix}99` is not in")),
        "{missing}"
    );
    let outside = failure(
        &cli(
            None,
            true,
            args(&["lanes", "join", "app", "resource/other/1"]),
        )
        .await,
    );
    assert!(
        outside.contains(&format!("start with `{prefix}`")),
        "{outside}"
    );

    // The run records a status on the exact head it applies to.
    let marked = value(
        &cli(
            None,
            true,
            args(&[
                "lanes",
                "mark",
                "app",
                "42",
                "--state",
                "running",
                "--detail",
                "testing 1f2e3d4",
                "--head",
                "1f2e3d4",
                "--as",
                "agent/lane-driver",
            ]),
        )
        .await,
    );
    let entry = &marked["lane"]["entries"][1];
    assert_eq!(entry["state"], "running");
    assert_eq!(entry["detail"], "testing 1f2e3d4");
    assert_eq!(entry["head"], "1f2e3d4");
    assert_eq!(entry["marked_by"], "agent/lane-driver");

    // Only the declared approver approves.
    let denied = failure(&cli(None, true, args(&["lanes", "approve", "app", "43"])).await);
    assert!(denied.contains("only person/ada approves"), "{denied}");
    let approved = value(
        &cli(
            None,
            true,
            args(&["lanes", "approve", "app", "43", "--as", "person/ada"]),
        )
        .await,
    );
    assert_eq!(approved["lane"]["entries"][2]["approved_by"], "person/ada");

    // An entry leaves with an outcome; a rejoin goes to the back without its old approval.
    let left = value(
        &cli(
            None,
            true,
            args(&[
                "lanes",
                "leave",
                "app",
                "43",
                "--outcome",
                "completed",
                "--reason",
                "merged",
            ]),
        )
        .await,
    );
    assert_eq!(lane_order(&left["lane"]), ["44", "42"]);
    let rejoined = value(&cli(None, true, args(&["lanes", "join", "app", "43"])).await);
    assert_eq!(lane_order(&rejoined["lane"]), ["44", "42", "43"]);
    assert!(rejoined["lane"]["entries"][2]["approved_by"].is_null());

    // The human view lists entries in order and history newest first.
    let shown = cli(None, false, args(&["lanes", "show", &run.subject])).await;
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(
        shown.starts_with(&format!("LANE      {lane}\nRUN       {}\n", run.subject)),
        "{shown}"
    );
    assert!(
        shown.contains(&format!(
            "ENTRIES   {prefix}\nAPPROVER  person/ada\nQUEUE     3\n"
        )),
        "{shown}"
    );
    assert!(
        shown.contains("  1. 44  waiting  joined by agent/lane-harness "),
        "{shown}"
    );
    assert!(
        shown.contains("  2. 42  running  testing 1f2e3d4  joined by person/config-operator "),
        "{shown}"
    );
    assert!(
        shown.contains("  3. 43  waiting  joined by person/config-operator "),
        "{shown}"
    );
    let recent = shown.split("RECENT\n").nth(1).unwrap();
    assert!(
        recent.starts_with("  joined 43 by person/config-operator "),
        "{shown}"
    );
    assert!(
        recent.contains("  43 left (completed) by person/config-operator "),
        "{shown}"
    );
    assert!(recent.contains(": merged\n"), "{shown}");
    assert!(
        recent.contains("  moved 43 to the bottom by person/config-operator "),
        "{shown}"
    );
    assert!(recent.contains("  approved 43 by person/ada "), "{shown}");

    // Mission views show the lane the run owns.
    let mission = cli(None, false, args(&["missions", "show", &run.subject])).await;
    let mission = String::from_utf8(mission.stdout).unwrap();
    assert!(
        mission.contains(&format!("\nLANES\n  {lane}  3 entries\n    1. 44  waiting")),
        "{mission}"
    );
    let tree = value(&cli(None, true, args(&["missions", "tree"])).await);
    assert_eq!(tree["value"]["lanes"][0]["id"], lane, "{tree}");
    assert_eq!(
        tree["value"]["lanes"][0]["entries"][1]["label"], "42",
        "{tree}"
    );
    let tree = cli(None, false, args(&["missions", "tree"])).await;
    let tree = String::from_utf8(tree.stdout).unwrap();
    assert!(
        tree.contains(&format!(
            "LANES\n  {lane}  3 entries · front 44 waiting\nUNSTARTED MISSIONS\n"
        )),
        "{tree}"
    );

    // A lane closes with its run: it leaves the list and refuses changes.
    store
        .set_mission_run_state(&run.subject, "completed", "terminal", Some("done"))
        .unwrap();
    let open = value(&cli(None, true, args(&["lanes", "ls"])).await);
    assert_eq!(open.as_array().unwrap().len(), 0, "{open}");
    let all = value(&cli(None, true, args(&["lanes", "ls", "--all"])).await);
    assert_eq!(all[0]["open"], false, "{all}");
    let closed = failure(&cli(None, true, args(&["lanes", "join", &lane, "45"])).await);
    assert!(closed.contains("is closed"), "{closed}");

    server.abort();
}

#[test]
fn help_starts_with_examples_and_keeps_plumbing_reachable() {
    let help = |args: &[&str]| {
        let output = fractal_daemon::test_support::command(test_bin!("fractal-fixture"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let default = help(&["--help"]);
    assert_eq!(default, help(&["help"]));
    assert!(default.starts_with("See what needs you:\n  fractal now\n"));
    assert!(default.contains("fractal agents new NAME --harness claude --attach"));
    assert!(default.contains("Everyday use:"));
    assert!(default.contains("Inside an agent:"));
    assert!(default.contains("Running fractal on a machine or fleet:"));
    assert!(!default.contains("Plumbing:"));
    assert!(help(&["help", "--all"]).contains("Plumbing:"));
    assert_eq!(
        help(&["help", "--all"]),
        help(&["--endpoint", "help", "help", "--all"])
    );
    assert!(!help(&["agents", "ls", "--all", "--help"]).contains("Plumbing:"));
    for path in [
        vec!["schema"],
        vec!["agents", "new"],
        vec!["missions", "start"],
    ] {
        let mut flag = path.clone();
        flag.push("--help");
        let mut named = vec!["help"];
        named.extend(path.clone());
        assert_eq!(help(&flag), help(&named));
        let mut nested = path;
        nested.insert(1, "help");
        assert_eq!(help(&flag), help(&nested));
    }
    let output = fractal_daemon::test_support::command(test_bin!("fractal-fixture"))
        .args(["help", "missing-command"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

// Serve the real API without a reconciler: these tests create graph declarations only.
async fn serve_creation_api(
    root: &Path,
    harness_state: Option<&'static str>,
) -> (PathBuf, tokio::task::JoinHandle<Result<(), anyhow::Error>>) {
    serve_creation_api_with_read_gate(root, harness_state, None).await
}

#[derive(Default)]
struct CreationReadGate {
    created: std::sync::atomic::AtomicBool,
    reads: std::sync::atomic::AtomicUsize,
    event_waits: std::sync::atomic::AtomicUsize,
    entered: Notify,
    release: Notify,
}

async fn serve_creation_api_with_read_gate(
    root: &Path,
    harness_state: Option<&'static str>,
    gate: Option<Arc<CreationReadGate>>,
) -> (PathBuf, tokio::task::JoinHandle<Result<(), anyhow::Error>>) {
    let socket = root.join("st3.sock");
    let state = test_state(root);
    let store = state.store.clone();
    let router = fractal_daemon::api::router(state).layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let store = store.clone();
            let gate = gate.clone();
            async move {
                use std::sync::atomic::Ordering;
                if let Some(gate) = &gate {
                    if request.uri().path().starts_with("/v1/client/agents/")
                        && gate.created.load(Ordering::SeqCst)
                        && gate.reads.fetch_add(1, Ordering::SeqCst) == 0
                    {
                        gate.entered.notify_one();
                        gate.release.notified().await;
                    }
                    if request.uri().path() == "/v1/events/page" {
                        gate.event_waits.fetch_add(1, Ordering::SeqCst);
                    }
                }
                // This fixture supplies provider observations without launching a binary.
                if request.uri().path() == "/v1/harnesses" {
                    return axum::response::IntoResponse::into_response(axum::Json(serde_json::json!({
                        "api_version": "st3.v1", "value": ["omp"]
                    })));
                }
                let applied = matches!(
                    request.uri().path(),
                    "/v1/intent/apply" | "/v1/client/actions"
                );
                let response = next.run(request).await;
                // Simulate the observations a newly started process would publish.
                if applied
                    && response.status().is_success()
                    && let Some(harness_state) = harness_state
                {
                    for (kind, fields) in [
                        (
                            "runtime.observed",
                            serde_json::json!({
                                "runtime_id": "demo", "incarnation_id": "demo:1",
                                "status": "running", "reachability": "reachable"
                            }),
                        ),
                        (
                            "harness.observed",
                            serde_json::json!({
                                "driver": "omp", "incarnation_id": "demo:1", "state": harness_state
                            }),
                        ),
                    ] {
                        store
                            .append_claim(&ClaimInput {
                                subject: "agent/client-v0-cli.demo".into(),
                                kind: kind.into(),
                                actor: Some("agent/client-v0-cli.demo".into()),
                                fields: serde_json::from_value(fields).unwrap(),
                                evidence: Vec::new(),
                                expected_subject: None,
                                idempotency_key: None,
                            })
                            .unwrap();
                    }
                }
                if applied && response.status().is_success()
                    && let Some(gate) = &gate
                {
                    gate.created.store(true, Ordering::SeqCst);
                }
                response
            }
        },
    ));
    let server_socket = socket.clone();
    let server = tokio::spawn(async move { fractal_daemon::api::serve_unix(&server_socket, router).await });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());
    (socket, server)
}

async fn agent_declaration(socket: &Path, subject: &str) -> fractal_daemon::model::DesiredSubject {
    let client = fractal_daemon::client::Client::unix(socket);
    let status: fractal_daemon::model::StatusResponse = client
        .get(&format!(
            "/v1/status?subject={}",
            urlencoding::encode(subject)
        ))
        .await
        .unwrap();
    let token = status.subjects[0].desired_token.as_ref().unwrap();
    let claim: fractal_daemon::model::ClaimRecord = client
        .get(&format!("/v1/claims/by-id/{token}"))
        .await
        .unwrap();
    serde_json::from_value(claim.body).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_start_preserves_command_declarations_and_refuses_harness_options() {
    let root = fractal_daemon::test_support::canonical_tempdir();
    let (socket, server) = serve_creation_api(root.path(), None).await;
    for (name, launch) in [
        ("command", r#"command "omp --model original""#),
        ("argv", r#"argv "omp" "--model" "original""#),
    ] {
        let source = root.path().join(format!("{name}.kdl"));
        std::fs::write(
            &source,
            format!(
                "version 2\nhost \"remote\" {{\n agent \"{name}\" {{\n\
                 workspace \"/original\"\n restart never\n {launch}\n\
                 env {{ ORIGINAL \"kept\" }}\n }}\n}}\n"
            ),
        )
        .unwrap();
        value(
            &run_cli(
                &socket,
                &["apply", "--no-gate-check", source.to_str().unwrap(),
                "--as",
                "person/avery",],
            )
            .await,
        );
        let subject = format!("agent/remote.{name}");
        let original = agent_declaration(&socket, &subject).await;
        for stopped in [false, true] {
            if stopped {
                value(
                    &run_cli(
                        &socket,
                        &["agents", "stop", &subject, "--as", "person/avery"],
                    )
                    .await,
                );
            }
            let preview = run_cli(
                &socket,
                &[
                    "agents",
                    "start",
                    &subject,
                    "--as",
                    "person/avery",
                    "--print-kdl",
                ],
            )
            .await;
            assert!(preview.status.success(), "{preview:?}");
            let intent =
                fractal_daemon::parse_intent(&String::from_utf8(preview.stdout).unwrap(), "client-v0-cli")
                    .unwrap();
            assert_eq!(intent.subjects[&subject].member, original.member);
            value(
                &run_cli(
                    &socket,
                    &["agents", "start", &subject, "--as", "person/avery"],
                )
                .await,
            );
            assert_eq!(
                agent_declaration(&socket, &subject).await.member,
                original.member
            );
        }
        for option in ["--model", "--effort", "--arg"] {
            let rejected = run_cli(
                &socket,
                &[
                    "agents",
                    "start",
                    &subject,
                    "--as",
                    "person/avery",
                    option,
                    "new",
                ],
            )
            .await;
            assert!(!rejected.status.success(), "{rejected:?}");
            let error = String::from_utf8(rejected.stderr).unwrap();
            assert!(
                error.contains(name) && error.contains("typed harness"),
                "{error}"
            );
            assert_eq!(
                agent_declaration(&socket, &subject).await.member,
                original.member
            );
        }
        value(
            &run_cli(
                &socket,
                &[
                    "agents",
                    "start",
                    &subject,
                    "--as",
                    "person/avery",
                    "--host",
                    "moved",
                    "--workspace",
                    root.path().to_str().unwrap(),
                ],
            )
            .await,
        );
        let moved = agent_declaration(&socket, &subject).await;
        let mut expected = original.member.unwrap();
        expected.host = "moved".into();
        expected.workspace = root.path().to_str().unwrap().into();
        expected.cwd = expected.workspace.clone();
        assert_eq!(moved.member, Some(expected));
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_start_uses_the_declared_workspace_on_a_remote_placement() {
    // A declared agent placed on another member keeps its declaration's workspace when a
    // different member starts it: the caller's own directory must not leak into the agent.
    let root = tempfile::tempdir().unwrap();
    let (socket, server) = serve_creation_api(root.path(), None).await;
    let declared = "/srv/example-remote/dotfiles-build-capacity";
    let source = root.path().join("remote.kdl");
    std::fs::write(
        &source,
        format!(
            "version 2\nhost \"distant\" {{\n agent \"dotfiles/build-capacity\" {{\n  workspace {declared:?}\n  harness \"omp\" {{}}\n  restart always\n }}\n}}\n"
        ),
    )
    .unwrap();
    value(
        &run_cli(
            &socket,
            &["apply", "--no-gate-check", source.to_str().unwrap(),
            "--as",
            "person/avery",],
        )
        .await,
    );
    let subject = "agent/dotfiles/build-capacity";
    let original = agent_declaration(&socket, subject).await;
    assert_eq!(
        original.member.as_ref().map(|member| member.host.as_str()),
        Some("distant")
    );
    // The fixture daemon answers as another member, so the declared placement is remote and
    // the declared workspace does not exist on this machine.
    assert!(!std::path::Path::new(declared).exists());
    let preview = run_cli(
        &socket,
        &["agents", "start", subject, "--as", "person/avery", "--print-kdl"],
    )
    .await;
    assert!(preview.status.success(), "{preview:?}");
    let intent =
        fractal_daemon::parse_intent(&String::from_utf8(preview.stdout).unwrap(), "client-v0-cli")
            .unwrap();
    assert_eq!(intent.subjects[subject].member, original.member);
    value(&run_cli(&socket, &["agents", "start", subject, "--as", "person/avery"]).await);
    assert_eq!(
        agent_declaration(&socket, subject).await.member,
        original.member
    );
    // A workspace override names a path on the placement host: it is published as written
    // even when the caller's machine has no such path.
    let missing = root.path().join("not-created-on-the-caller");
    assert!(!missing.exists());
    value(
        &run_cli(
            &socket,
            &[
                "agents",
                "start",
                subject,
                "--as",
                "person/avery",
                "--workspace",
                missing.to_str().unwrap(),
            ],
        )
        .await,
    );
    let changed = agent_declaration(&socket, subject).await;
    let mut expected = original.member.unwrap();
    expected.workspace = missing.to_str().unwrap().into();
    expected.cwd = expected.workspace.clone();
    assert_eq!(changed.member, Some(expected));
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_start_asks_the_placement_host_to_name_a_new_agents_workspace() {
    // A new agent placed on another member without --workspace gets the directory that member
    // names through the relay, and the member creates it when the agent starts.
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::tempdir().unwrap();
    let owner_root = root.path().join("distant");
    std::fs::create_dir_all(&owner_root).unwrap();
    let owner_socket = owner_root.join("st3.sock");
    let owner = AppState {
        store: Arc::new(Store::open_memory("distant").unwrap()),
        node: "distant".into(),
        ..test_state(&owner_root)
    };
    let owner_server = serve_for_test(&owner_socket, fractal_daemon::api::router(owner)).await;
    let peer = smallclaims::sync::PeerState::new(
        fractal_daemon::peer::MainBackend::new(owner_socket),
        "distant".into(),
        fractal_daemon::peer::FleetAuth::test("fleet-test", &[7; 32]),
        smallclaims::sync::FleetContext::legacy(["client-v0-cli".to_owned()].into()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer_server = tokio::spawn(async move {
        let routes =
            fractal_daemon::peer::fractal_routes(fractal_daemon::api::raw_terminal_owner_splice);
        axum::serve(listener, smallclaims::sync::peer_router(peer, routes)).await
    });
    let secret = root.path().join("fleet-secret");
    std::fs::write(&secret, [7_u8; 32]).unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut gateway = test_state(root.path());
    gateway.client_relay =
        fractal_daemon::peer::ClientRelay::from_config(&fractal_daemon::config::Config {
            node: "client-v0-cli".into(),
            fleet_id: Some("fleet-test".into()),
            shared_secret_file: Some(secret),
            peers: vec![fractal_daemon::config::PeerConfig {
                name: "distant".into(),
                url: format!("http://{address}"),
            }],
            ..Default::default()
        })
        .unwrap();
    let socket = root.path().join("st3.sock");
    let server = serve_for_test(&socket, fractal_daemon::api::router(gateway)).await;
    let subject = "agent/example/routed";
    let named = fractal_daemon::config::default_agent_workspace(subject)
        .unwrap()
        .display()
        .to_string();
    let args = ["agents", "start", subject, "--host", "distant", "--as", "person/avery"];
    let preview = run_cli(&socket, &[&args[..], &["--print-kdl"][..]].concat()).await;
    assert!(preview.status.success(), "{}", String::from_utf8_lossy(&preview.stderr));
    let intent =
        fractal_daemon::parse_intent(&String::from_utf8(preview.stdout).unwrap(), "client-v0-cli")
            .unwrap();
    let member = intent.subjects[subject].member.as_ref().unwrap();
    assert_eq!(
        (member.host.as_str(), member.workspace.as_str(), member.workspace_create),
        ("distant", named.as_str(), true)
    );
    value(&run_cli(&socket, &args).await);
    let declared = agent_declaration(&socket, subject).await.member.unwrap();
    assert_eq!(
        (declared.host.as_str(), declared.workspace.as_str(), declared.workspace_create),
        ("distant", named.as_str(), true)
    );
    server.abort();
    peer_server.abort();
    owner_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_start_patches_only_explicit_typed_harness_fields() {
    let root = tempfile::tempdir().unwrap();
    let (socket, server) = serve_creation_api(root.path(), None).await;
    let source = root.path().join("harness.kdl");
    std::fs::write(
        &source,
        "version 2\nagent \"example/typed\" {\n host \"remote\"\n\
         workspace \"/original\"\n restart never\n env { ORIGINAL \"kept\" }\n\
         harness omp { model \"old\"; effort \"low\"; args \"--old\" }\n}\n",
    )
    .unwrap();
    value(
        &run_cli(
            &socket,
            &["apply", "--no-gate-check", source.to_str().unwrap(),
            "--as",
            "person/avery",],
        )
        .await,
    );
    let subject = "agent/example/typed";
    let original = agent_declaration(&socket, subject).await;
    for (option, model, effort, arguments, driver) in [
        (vec![], Some("old"), Some("low"), vec!["--old"], "omp"),
        (vec!["--model", "new"], Some("new"), Some("low"), vec!["--old"], "omp"),
        (
            vec!["--effort", "high"],
            Some("new"),
            Some("high"),
            vec!["--old"],
            "omp",
        ),
        (
            vec!["--arg=--new", "--arg", "value"],
            Some("new"),
            Some("high"),
            vec!["--new", "value"],
            "omp",
        ),
        (vec!["--harness", "pi"], None, None, vec![], "pi"),
        (
            vec!["--model", "pi-model", "--effort", "high", "--arg=--pi"],
            Some("pi-model"),
            Some("high"),
            vec!["--pi"],
            "pi",
        ),
        (
            vec!["--harness", "omp", "--model", "omp-model"],
            Some("omp-model"),
            None,
            vec![],
            "omp",
        ),
    ] {
        let mut args = vec!["agents", "start", subject, "--as", "person/avery"];
        args.extend(option.iter().copied());
        value(&run_cli(&socket, &args).await);
        let current = agent_declaration(&socket, subject).await;
        let member = current.member.unwrap();
        let previous = original.member.as_ref().unwrap();
        assert_eq!(member.host, previous.host);
        assert_eq!(member.workspace, previous.workspace);
        assert_eq!(member.restart, previous.restart);
        assert_eq!(member.environment, previous.environment);
        let nodes = current.desired["children"].as_array().unwrap();
        let harness = nodes.iter().find(|node| node["name"] == "harness").unwrap();
        let children = harness["children"].as_array().map(Vec::as_slice).unwrap_or_default();
        let field = |name: &str| children.iter()
            .find(|node| node["name"] == name).map(|node| &node["arguments"]);
        assert_eq!(field("model"), model.map(|model| serde_json::json!([model])).as_ref());
        assert_eq!(field("effort"), effort.map(|effort| serde_json::json!([effort])).as_ref());
        assert_eq!(
            field("args"),
            (!arguments.is_empty()).then(|| serde_json::json!(arguments)).as_ref(),
        );
        assert_eq!(harness["arguments"][0], driver);
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_start_accepts_explicit_identity_and_rejects_doubled_prefixes() {
    let root = tempfile::tempdir().unwrap();
    let (socket, server) = serve_creation_api(root.path(), None).await;
    // No member reaches `placement`, so these starts name its workspace: a path for another
    // member is published as written.
    let workspace = root.path().join("on-the-placement");
    let workspace = workspace.to_str().unwrap();
    for (identity, subject) in [
        ("example/worker", "agent/example/worker"),
        ("agent/example/worker", "agent/example/worker"),
        ("worker", "agent/placement.worker"),
        ("agent/other.worker", "agent/other.worker"),
    ] {
        let output = run_cli(
            &socket,
            &[
                "agents",
                "start",
                identity,
                "--host",
                "placement",
                "--workspace",
                workspace,
                "--as",
                "person/avery",
            ],
        )
        .await;
        let applied = value(&output);
        assert!(
            applied["subject_tokens"].get(subject).is_some(),
            "{identity}: {applied}"
        );
        let preview = run_cli(
            &socket,
            &[
                "agents",
                "start",
                identity,
                "--host",
                "placement",
                "--workspace",
                workspace,
                "--as",
                "person/avery",
                "--print-kdl",
            ],
        )
        .await;
        assert!(preview.status.success());
        let kdl = String::from_utf8(preview.stdout).unwrap();
        let intent = fractal_daemon::parse_intent(&kdl, "client-v0-cli").unwrap();
        assert!(intent.subjects.contains_key(subject), "{kdl}");
        assert_eq!(
            intent.subjects[subject]
                .member
                .as_ref()
                .map(|member| member.workspace.as_str()),
            Some(workspace),
            "{kdl}"
        );
    }
    // Without --workspace a new agent there gets the directory `placement` names, and an
    // unreachable host names none: the start fails rather than borrowing a local path.
    for preview in [false, true] {
        let mut args = vec![
            "agents",
            "start",
            "agent/example/unrouted",
            "--host",
            "placement",
            "--as",
            "person/avery",
        ];
        if preview {
            args.push("--print-kdl");
        }
        let error = failure(&run_cli(&socket, &args).await);
        assert!(
            error.contains(
                "placement did not name a workspace for `agent/example/unrouted`; pass --workspace"
            ),
            "{error}"
        );
    }
    for preview in [false, true] {
        let mut args = vec![
            "agents",
            "start",
            "agent/agent/example/accidental",
            "--as",
            "person/avery",
        ];
        if preview {
            args.push("--print-kdl");
        }
        let output = run_cli(&socket, &args).await;
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("agent/agent/"), "{error}");
        assert!(error.contains("ID or agent/ID"), "{error}");
    }
    let agents = value(&run_cli(&socket, &["agents", "ls", "--all"]).await);
    for refused in ["accidental", "unrouted"] {
        assert!(
            !agents.to_string().contains(refused),
            "a refused start created a seat: {agents}"
        );
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_agent_explains_ready_starting_and_waiting_states_and_preserves_json() {
    for (harness, json) in [
        (None, false),
        (Some("ready"), false),
        (Some("blocked"), false),
        (Some("ready"), true),
    ] {
        let root = fractal_daemon::test_support::canonical_tempdir();
        let (socket, server) = serve_creation_api(root.path(), harness).await;
        let workspace = root.path().to_str().unwrap();
        let output = run_cli_mode(
            &socket,
            json,
            &[
                "agents",
                "new",
                "demo",
                "--harness",
                "omp",
                "--model",
                "example-model",
                "--workspace",
                workspace,
                "--as",
                "person/avery",
                "--timeout",
                "100ms",
            ],
        )
        .await;
        if json {
            let response = value(&output);
            assert_eq!(
                response,
                serde_json::json!({
                    "subject": "agent/client-v0-cli.demo", "host_id": "host/client-v0-cli",
                    "workspace": workspace, "state": "running", "harness_state": "ready",
                })
            );
        } else {
            let rendered = String::from_utf8(output.stdout).unwrap();
            let progress = String::from_utf8(output.stderr).unwrap();
            assert!(!progress.contains("unobserved"), "{progress}");
            let expected = match harness {
                None => "Still starting — waiting for the agent process to appear.",
                Some("ready") => "Ready — the agent is running.",
                _ => "Waiting for you",
            };
            assert!(rendered.contains(expected), "{rendered}\n{progress}");
            assert_eq!(
                output.status.success(),
                harness == Some("ready"),
                "{progress}"
            );
            for action in [
                "fractal terminals attach agent/client-v0-cli.demo --as person/avery",
                "fractal conversations send agent/client-v0-cli.demo --from person/avery --body 'Hello'",
                "fractal agents show agent/client-v0-cli.demo",
                "fractal agents stop agent/client-v0-cli.demo --as person/avery",
                "--attach",
            ] {
                assert!(rendered.contains(action), "{rendered}");
            }
        }
        server.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_agent_observes_its_state_when_the_first_read_outlasts_the_ready_wait() {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    for (harness, json) in [(Some("ready"), true), (Some("blocked"), false), (None, false)] {
        let root = fractal_daemon::test_support::canonical_tempdir();
        let gate = Arc::new(CreationReadGate::default());
        let (socket, server) = serve_creation_api_with_read_gate(
            root.path(), harness, Some(gate.clone()),
        ).await;
        let workspace = root.path().display().to_string();
        let command = tokio::spawn(async move {
            run_cli_mode(&socket, json, &[
                "agents", "new", "demo", "--harness", "omp", "--model", "example-model",
                "--workspace", &workspace, "--as", "person/avery", "--timeout", "100ms",
            ]).await
        });
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await.expect("the CLI did not start its first post-create agent read");
        // The request has begun inside the 100 ms readiness wait. Keep it pending until
        // that budget is certainly spent; the agent observations already exist in the store.
        tokio::time::sleep(Duration::from_millis(150)).await;
        gate.release.notify_one();
        let output = tokio::time::timeout(Duration::from_secs(5), command)
            .await.expect("the CLI did not finish after its current state was released")
            .unwrap();
        server.abort();
        assert_eq!(gate.reads.load(Ordering::SeqCst), 1, "do not retry the cancelled read");
        assert_eq!(gate.event_waits.load(Ordering::SeqCst), 0,
            "an elapsed readiness budget must not start another event wait");
        match harness {
            Some("ready") => assert_eq!(value(&output)["harness_state"], "ready"),
            Some("blocked") => {
                assert!(!output.status.success());
                assert!(String::from_utf8_lossy(&output.stdout).contains("Waiting for you"));
                assert!(String::from_utf8_lossy(&output.stderr).contains("waiting for your input"));
            }
            None => {
                assert!(!output.status.success());
                assert!(String::from_utf8_lossy(&output.stdout).contains("Still starting"));
                assert!(String::from_utf8_lossy(&output.stderr).contains("not ready after 100ms"));
            }
            _ => unreachable!(),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_agent_reports_unknown_when_its_state_read_outlasts_the_grace() {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    for json in [false, true] {
        let root = fractal_daemon::test_support::canonical_tempdir();
        let gate = Arc::new(CreationReadGate::default());
        let (socket, server) = serve_creation_api_with_read_gate(
            root.path(), Some("ready"), Some(gate.clone()),
        ).await;
        let workspace = root.path().display().to_string();
        let started = std::time::Instant::now();
        let command = tokio::spawn(async move {
            run_cli_mode(&socket, json, &[
                "agents", "new", "demo", "--harness", "omp", "--model", "example-model",
                "--workspace", &workspace, "--as", "person/avery", "--timeout", "100ms",
            ]).await
        });
        tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
            .await.expect("the CLI did not start its state read");
        // Hold the read until the CLI itself ends its grace, without releasing or retrying it.
        let output = tokio::time::timeout(Duration::from_secs(5), command)
            .await.expect("the state read did not stop at its grace limit")
            .unwrap();
        gate.release.notify_one();
        server.abort();
        assert!(started.elapsed() >= Duration::from_secs(2), "the read lost its grace early");
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("current state is unknown"), "{error}");
        assert!(error.contains("100ms plus a 2s state-read grace"), "{error}");
        let rendered = String::from_utf8_lossy(&output.stdout);
        if json {
            assert!(rendered.is_empty(), "do not publish an invented agent state: {rendered}");
        } else {
            assert!(rendered.contains("Unknown"), "{rendered}");
            assert!(!rendered.contains("Still starting"), "{rendered}");
        }
        assert_eq!(gate.reads.load(Ordering::SeqCst), 1);
        assert_eq!(gate.event_waits.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn creation_commands_end_with_actions_and_json_remains_parseable() {
    let root = tempfile::tempdir().unwrap();
    let (socket, server) = serve_creation_api(root.path(), None).await;
    for json in [false, true] {
        let output = run_cli_mode(
            &socket,
            json,
            &["devices", "pair", "demo-phone", "--as", "person/avery"],
        )
        .await;
        if json {
            let response = value(&output);
            assert_eq!(response["value"]["kind"], "pairing-challenge");
        } else {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let rendered = String::from_utf8(output.stdout).unwrap();
            assert!(rendered.contains("Waiting for your device"), "{rendered}");
            assert!(
                rendered.contains("fractal devices --as person/avery"),
                "{rendered}"
            );
        }
    }
    let request = root.path().join("request.txt");
    std::fs::write(&request, "Build an example site.").unwrap();
    let mission = root.path().join("mission.kdl");
    std::fs::write(&mission, "version 2\nmission \"demo\" state=\"ready\" {\n concurrent-runs max=2\n goal \"Build an example.\"\n step \"work\" {}\n}\n").unwrap();
    value(
        &run_cli(
            &socket,
            &["apply", mission.to_str().unwrap(),
            "--as",
            "person/avery",],
        )
        .await,
    );
    for json in [false, true] {
        let id = if json { "demo/json" } else { "demo/human" };
        let output = run_cli_mode(
            &socket,
            json,
            &[
                "missions",
                "start",
                "demo",
                "--id",
                id,
                "--as",
                "person/avery",
                "--workspace",
                root.path().to_str().unwrap(),
            ],
        )
        .await;
        if json {
            let response = value(&output);
            assert_eq!(
                response["mission_run"]["subject"],
                format!("mission-run/{id}")
            );
            assert!(response["publication"].is_object());
        } else {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let rendered = String::from_utf8(output.stdout).unwrap();
            assert!(
                rendered.contains("fractal missions show mission-run/demo/human --follow"),
                "{rendered}"
            );
            assert!(
                rendered.contains(
                    "fractal missions cancel mission-run/demo/human --as person/avery --reason"
                ),
                "{rendered}"
            );
        }
        let output = run_cli_mode(
            &socket,
            json,
            &[
                "launch",
                "start",
                "--id",
                id,
                request.to_str().unwrap(),
                "--as",
                "person/avery",
                "--workspace",
                root.path().to_str().unwrap(),
            ],
        )
        .await;
        if json {
            let response = value(&output);
            assert!(
                response["subject"]
                    .as_str()
                    .unwrap()
                    .starts_with("planning-session/launch/demo/json/")
            );
            assert_eq!(response["status"], "planning");
        } else {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let rendered = String::from_utf8(output.stdout).unwrap();
            assert!(rendered.contains("Started — the planner"), "{rendered}");
            assert!(
                rendered.contains("fractal launch show planning-session/launch/demo/human/"),
                "{rendered}"
            );
            assert!(
                rendered.contains("fractal launch cancel planning-session/launch/demo/human/"),
                "{rendered}"
            );
        }
    }
    server.abort();
}

#[tokio::test]
async fn terminal_owner_lookup_finds_a_seat_beyond_the_default_page() {
    let root = tempfile::tempdir().unwrap();
    let state = test_state(root.path());
    let socket = root.path().join("terminal-lookup.sock");
    for index in 0..65 {
        let subject = format!("agent/lookup/seat-{index:03}");
        state
            .store
            .append_claim(&ClaimInput {
                subject: subject.clone(),
                kind: "runtime.observed".into(),
                actor: Some(subject),
                fields: BTreeMap::from([
                    (
                        "runtime_id".into(),
                        serde_json::json!(format!("lookup-{index:03}")),
                    ),
                    (
                        "incarnation_id".into(),
                        serde_json::json!(format!("lookup-{index:03}:i1")),
                    ),
                    ("status".into(), serde_json::json!("running")),
                    ("terminal".into(), serde_json::json!(true)),
                    ("reachability".into(), serde_json::json!("local")),
                ]),
                evidence: Vec::new(),
                expected_subject: None,
                idempotency_key: None,
            })
            .unwrap();
    }
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(socket.exists());
    let first = value(&run_cli(&socket, &["terminals", "ls"]).await);
    let items = first["value"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 50);
    assert_eq!(items[0]["owner_id"], "agent/lookup/seat-000");
    assert_eq!(items[49]["owner_id"], "agent/lookup/seat-049");
    assert_eq!(first["value"]["filters"], serde_json::json!({}));
    assert_eq!(first["value"]["page"]["has_more"], true);
    let cursor = first["value"]["page"]["next_cursor"].as_str().unwrap();
    let second = value(&run_cli(&socket, &["terminals", "ls", "--cursor", cursor]).await);
    assert_eq!(second["value"]["items"].as_array().unwrap().len(), 15);

    let wanted = "agent/lookup/seat-064";
    let exact = value(
        &run_cli(
            &socket,
            &[
                "terminals",
                "ls",
                "--owner",
                wanted,
                "--state",
                "running",
                "--limit",
                "1",
            ],
        )
        .await,
    );
    assert_eq!(exact["value"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(exact["value"]["items"][0]["owner_id"], wanted);
    assert_eq!(exact["value"]["items"][0]["state"], "running");
    assert_eq!(
        exact["value"]["filters"],
        serde_json::json!({"owner": wanted, "state": "running"})
    );
    assert_eq!(exact["value"]["page"]["has_more"], false);
    for (owner, state) in [
        ("agent/lookup/unknown", "running"),
        (wanted, "stopped"),
        ("agent/lookup/seat-06", "running"),
    ] {
        let empty = value(
            &run_cli(
                &socket,
                &["terminals", "ls", "--owner", owner, "--state", state],
            )
            .await,
        );
        assert!(empty["value"]["items"].as_array().unwrap().is_empty());
        assert_eq!(empty["value"]["page"]["has_more"], false);
    }
    let running = value(
        &run_cli(
            &socket,
            &["terminals", "ls", "--state", "running", "--limit", "50"],
        )
        .await,
    );
    let filtered_cursor = running["value"]["page"]["next_cursor"].as_str().unwrap();
    let continued = value(
        &run_cli(
            &socket,
            &[
                "terminals",
                "ls",
                "--state",
                "running",
                "--limit",
                "50",
                "--cursor",
                filtered_cursor,
            ],
        )
        .await,
    );
    assert_eq!(continued["value"]["items"].as_array().unwrap().len(), 15);
    for filters in [
        vec![],
        vec!["--state", "stopped"],
        vec!["--state", "running", "--owner", wanted],
    ] {
        let mut args = vec!["terminals", "ls", "--cursor", filtered_cursor];
        args.extend(filters);
        let refused = run_cli(&socket, &args).await;
        assert!(!refused.status.success());
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(error.contains("list changed"), "{error}");
    }
    let human = run_cli_human(&socket, &["terminals", "ls", "--state", "running"]).await;
    assert!(human.status.success());
    let rendered = String::from_utf8(human.stdout).unwrap();
    assert!(
        rendered.contains("fractal terminals ls --state 'running' --cursor"),
        "{rendered}"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provenance_is_visible_in_show_preview_and_revise() {
    use fractal_daemon::model::{PlanningCandidateSubmitRequest, PlanningSessionStartRequest};
    let root = tempfile::tempdir().unwrap();
    let socket = root.path().join("st3.sock");
    let state = test_state(root.path());
    let store = state.store.clone();
    let block = |reason: &str| {
        format!(
            r#"provenance {{
      reason {reason:?}
      source {{
        repository "https://example.invalid/orchard/missions"
        commit "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        path "missions/release.kdl"
        renderer "orchard-renderer-v1"
      }}
      decision "decision/opaque-release-scope"
      evidence "doc/orchard/proof@opaque-reference"
    }}"#
        )
    };
    let source = |goal: &str, reason: &str| {
        format!(
            "version 2\nmission \"orchard/release\" state=\"ready\" {{ {}\n goal {goal:?}; step \"build\" {{ goal {goal:?}; }} }}",
            block(reason)
        )
    };
    let first = source("Build.", "First source.");
    let intent = fractal_daemon::parse_intent(&first, "client-v0-cli").unwrap();
    store.apply_internal(&intent, "first-provenance").unwrap();
    let server_socket = socket.clone();
    let server =
        tokio::spawn(
            async move { fractal_daemon::api::serve_unix(&server_socket, fractal_daemon::api::router(state)).await },
        );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let unstarted = run_cli(&socket, &["missions", "show", "mission/orchard/release"]).await;
    assert_eq!(value(&unstarted)["provenance"]["reason"], "First source.");
    let shown = run_cli_human(&socket, &["missions", "show", "mission/orchard/release"]).await;
    assert!(
        String::from_utf8_lossy(&shown.stdout).contains("PROVENANCE"),
        "{shown:?}"
    );
    let run = store
        .create_mission_run(&MissionRunRequest {
            mission: "orchard/release".into(),
            revision: None,
            workspace: root.path().display().to_string(),
            requester: Some("person/avery".into()),
            mode: None,
            inputs: BTreeMap::new(),
            idempotency_key: "provenance-run".into(),
        })
        .unwrap();
    let shown = run_cli(&socket, &["missions", "show", &run.subject]).await;
    assert_eq!(value(&shown)["provenance"]["reason"], "First source.");
    let shown = run_cli_human(&socket, &["missions", "show", &run.subject]).await;
    let text = String::from_utf8_lossy(&shown.stdout);
    for expected in [
        "PROVENANCE",
        "First source.",
        "orchard-renderer-v1",
        "decision/opaque-release-scope",
        "doc/orchard/proof@opaque-reference",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    let revision_file = root.path().join("revision.kdl");
    std::fs::write(&revision_file, source("Build again.", "Revised source.")).unwrap();
    let revised = run_cli(
        &socket,
        &[
            "work",
            "revise",
            &run.subject,
            revision_file.to_str().unwrap(),
            "--as",
            "person/avery",
            "--reason",
            "Use the revised plan.",
        ],
    )
    .await;
    let revised = value(&revised);
    assert_eq!(revised["provenance"]["reason"], "Revised source.");
    let updated = store.mission_run(&run.subject).unwrap().unwrap();
    assert_ne!(updated.revision, run.revision);
    assert_eq!(
        store
            .mission_provenance("orchard/release", &run.revision)
            .unwrap()
            .unwrap()
            .reason,
        "First source."
    );
    std::fs::write(
        &revision_file,
        source("Build a third time.", "Third source."),
    )
    .unwrap();
    let revised = run_cli_human(
        &socket,
        &[
            "work",
            "revise",
            &run.subject,
            revision_file.to_str().unwrap(),
            "--as",
            "person/avery",
            "--reason",
            "Use the third plan.",
        ],
    )
    .await;
    assert!(revised.status.success(), "{revised:?}");
    assert!(
        String::from_utf8_lossy(&revised.stdout).contains("Third source."),
        "{revised:?}"
    );

    // Planner-backed previews use an isolated API only; no harness or live daemon is started.
    let client = fractal_daemon::client::Client::unix(socket.clone());
    let launch: Value = client
        .post(
            "/v1/launches",
            &PlanningSessionStartRequest {
                mission: "orchard/planned".into(),
                run: None,
                request: b"Plan the release.".to_vec(),
                workspace: root.path().display().to_string(),
                requester: Some("person/avery".into()),
                provider: None,
                model: None,
                effort: None,
                idempotency_key: "provenance-launch".into(),
            },
        )
        .await
        .unwrap();
    let launch_id = launch["id"].as_str().unwrap();
    let candidate = source("Prepare the planned release.", "Preview source.")
        .replace("orchard/release", "orchard/planned");
    let _: Value = client
        .post(
            &format!("/v1/launches/{launch_id}/submit"),
            &PlanningCandidateSubmitRequest {
                actor: launch["planner"].as_str().unwrap().into(),
                markdown: b"# Release plan".to_vec(),
                kdl: candidate.as_bytes().to_vec(),
                idempotency_key: "provenance-candidate".into(),
            },
        )
        .await
        .unwrap();
    let previewed = run_cli(&socket, &["launch", "preview", launch_id]).await;
    let previewed = value(&previewed);
    assert_eq!(
        previewed["preview"]["mission"]["mission_provenance"]["orchard/planned"]["reason"],
        "Preview source."
    );
    let shown = run_cli_human(&socket, &["launch", "preview", launch_id]).await;
    let text = String::from_utf8_lossy(&shown.stdout);
    assert!(
        text.contains("PROVENANCE") && text.contains("Preview source."),
        "{text}"
    );
    assert!(
        store
            .mission_spec("orchard/planned", None)
            .unwrap()
            .is_none()
    );
    server.abort();
}

#[tokio::test]
async fn note_cli_round_trip_uses_configured_person_and_preserves_metadata() {
    let root = tempfile::tempdir().unwrap();
    let config_home = root.path().join("config");
    std::fs::create_dir_all(config_home.join("st3")).unwrap();
    std::fs::write(
        config_home.join("st3/config.toml"),
        "person = \"person/avery\"\n",
    ).unwrap();
    let state = test_state(root.path());
    let fleet = "3c9a1f2e-8b7d-4e6c-a5f4-1d2e3c4b5a69";
    let key = Arc::new(fractal_daemon::fleet::MemberKey::generate().unwrap().0);
    state.store.bind_fleet(fleet).unwrap();
    state.store.pin_fleet_anchor(key.public()).unwrap();
    state.store.set_member_key(Some(key.clone())).unwrap();
    state.store.admit_fleet_anchor(fleet, key.public(), "listening").unwrap();
    state.store.append_claim(&ClaimInput {
        subject: format!("daemon/{}", state.node),
        kind: "daemon.started".into(),
        actor: None,
        fields: serde_json::from_value(serde_json::json!({
            "status": "running", "features": {"person_directive_note": 1}
        })).unwrap(),
        evidence: vec![],
        expected_subject: None,
        idempotency_key: None,
    }).unwrap();
    let socket = root.path().join("st3.sock");
    let served = socket.clone();
    let app = fractal_daemon::api::router(state.clone());
    let server = tokio::spawn(async move { fractal_daemon::api::serve_unix(&served, app).await });
    for _ in 0..200 {
        if tokio::net::UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let set = value(&run_lane_cli(&socket, &config_home, None, true, &[
        "note", "set", "Approval-looking words do not approve a gate",
        "--expires-at", "2099-01-01T00:00:00Z",
    ]).await);
    assert_eq!(set["note"]["person"], "person/avery");
    assert_eq!(set["note"]["author"], "person/avery");
    assert_eq!(set["note"]["text"], "Approval-looking words do not approve a gate");
    assert!(set["note"]["time"].as_str().is_some_and(|time| !time.is_empty()));
    assert!(set["note"]["revision"].as_str().is_some_and(|revision| !revision.is_empty()));
    let read = value(&run_lane_cli(&socket, &config_home, None, true, &["note"]).await);
    assert_eq!(read["notes"][0], set["note"]);
    let human = run_lane_cli(&socket, &config_home, None, false, &["note"]).await;
    assert!(human.status.success());
    assert!(String::from_utf8_lossy(&human.stdout).contains("Approval-looking words"));
    let unrelated = value(&run_lane_cli(&socket, &config_home, None, true, &[
        "note", "--actor", "person/other",
    ]).await);
    assert_eq!(unrelated["notes"], serde_json::json!([]));
    let replaced = value(&run_lane_cli(&socket, &config_home, None, true, &[
        "note", "set", "New context",
    ]).await);
    assert_ne!(replaced["note"]["revision"], set["note"]["revision"]);
    assert!(replaced["note"]["expires_at"].is_null());
    let cleared = value(&run_lane_cli(&socket, &config_home, None, true, &["note", "clear"]).await);
    assert!(cleared["note"].is_null());
    let empty = value(&run_lane_cli(&socket, &config_home, None, true, &["note"]).await);
    assert_eq!(empty["notes"], serde_json::json!([]));
    let _expired = value(&run_lane_cli(&socket, &config_home, None, true, &[
        "note", "set", "Old context", "--expires-at", "2000-01-01T00:00:00Z",
    ]).await);
    let expired_read = value(&run_lane_cli(&socket, &config_home, None, true, &["note"]).await);
    assert_eq!(expired_read["notes"], serde_json::json!([]));
    for args in [
        vec!["note", "set", "   "],
        vec!["note", "set", "context", "--expires-at", "not-a-timestamp"],
    ] {
        let output = run_lane_cli(&socket, &config_home, None, true, &args).await;
        assert!(!output.status.success());
    }
    server.abort();
}

#[tokio::test]
async fn note_cli_harness_cannot_write_or_borrow_configured_person() {
    let root = tempfile::tempdir().unwrap();
    let config_home = root.path().join("config");
    std::fs::create_dir_all(config_home.join("st3")).unwrap();
    std::fs::write(config_home.join("st3/config.toml"), "person = \"person/avery\"\n").unwrap();
    let socket = root.path().join("absent.sock");
    for args in [
        vec!["note", "set", "context"],
        vec!["note", "clear"],
        vec!["note", "clear", "--actor", "person/avery"],
        vec!["note", "--actor", "person/avery"],
    ] {
        let output = run_lane_cli(&socket, &config_home, Some("agent/helper"), true, &args).await;
        let refusal = failure(&output);
        assert!(refusal.contains("agent"), "{refusal}");
        assert!(!refusal.contains("daemon"), "{refusal}");
    }
}

/// A daemon on a private socket and a client config whose person is `person`.
async fn availability_fixture(
    root: &Path,
    person: &str,
) -> (Arc<Store>, PathBuf, PathBuf, tokio::task::JoinHandle<anyhow::Result<()>>) {
    let config_home = root.join("config");
    std::fs::create_dir_all(config_home.join("st3")).unwrap();
    std::fs::write(config_home.join("st3/config.toml"), format!("person = \"{person}\"\n")).unwrap();
    let state = test_state(root);
    let store = state.store.clone();
    let socket = root.join("st3.sock");
    let served = socket.clone();
    let (ready, started) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix_with_ready(&served, fractal_daemon::api::router(state), || {
            ready.send(()).unwrap();
        })
        .await
    });
    started.await.unwrap();
    (store, socket, config_home, server)
}

/// Declare `agent/<origin>.NAME` authored by `person`, so the agent works for that person.
fn declare_agent_for(store: &Store, name: &str, person: &str) -> String {
    let source = format!("version 2\nagent \"{name}\" {{ workspace \"/tmp\"; command \"true\" }}");
    let intent = fractal_daemon::graph::parse_intent(&source, store.origin()).unwrap();
    let preview = store
        .mission(&intent, IntentInput { kdl: source.clone(), source_name: None })
        .unwrap();
    store.apply_as(&intent, &preview.subject_tokens, &format!("declare-{name}"), Some(person)).unwrap();
    format!("agent/{}.{name}", store.origin())
}

fn rfc3339_ms(value: &Value) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value.as_str().unwrap()).unwrap().timestamp_millis()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn availability_cli_person_sets_reports_presence_and_clears() {
    let root = tempfile::tempdir().unwrap();
    let (_store, socket, config_home, server) = availability_fixture(root.path(), "person/ada").await;
    let cli = |json: bool, args: &'static [&'static str]| run_lane_cli(&socket, &config_home, None, json, args);

    let fresh = value(&cli(true, &["availability"]).await);
    assert_eq!(fresh["people"].as_array().unwrap().len(), 1);
    let own = &fresh["people"][0];
    assert_eq!(own["person"], "person/ada");
    assert_eq!(own["status"], "available", "with no device reporting, agents ask normally");
    assert_eq!(own["status_source"], "unreported");
    assert_eq!(own["presence"], "unreported");
    assert_eq!(own["interruptions"], "all");
    assert_eq!(own["deadline_clock"], "run");

    let before = chrono::Utc::now().timestamp_millis();
    let set = value(&cli(true, &["availability", "set", "--status", "away", "--for", "1h"]).await);
    let after = chrono::Utc::now().timestamp_millis();
    assert_eq!(set["status"], "away");
    assert_eq!(set["status_source"], "override");
    let until = rfc3339_ms(&set["status_until"]);
    assert!((before + 3_600_000..=after + 3_600_000).contains(&until), "{set}");
    let shown = value(&cli(true, &["availability", "show"]).await);
    assert_eq!(shown["people"][0], set);
    let human = cli(false, &["availability"]).await;
    assert!(human.status.success(), "{}", String::from_utf8_lossy(&human.stderr));
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(human.starts_with("person/ada\n"), "{human}");
    assert!(
        human.contains(&format!("status          away (set) until {}", set["status_until"].as_str().unwrap())),
        "{human}"
    );
    assert!(human.contains("presence        unreported"), "{human}");

    // With the override cleared and no device reporting, status is available and unreported.
    let cleared = value(&cli(true, &["availability", "clear", "status"]).await);
    assert_eq!(cleared["status"], "available");
    assert_eq!(cleared["status_source"], "unreported");
    assert!(cleared["status_until"].is_null());
    // A locked device makes the derived status away; an active one makes it available and
    // says when to report again if nothing changes (ten minutes after the last input).
    let locked = value(&cli(true, &["availability", "presence", "locked"]).await);
    assert_eq!(locked["availability"]["presence"], "locked");
    assert_eq!(locked["availability"]["status"], "away");
    assert_eq!(locked["availability"]["status_source"], "presence");
    assert!(locked["report_again_at"].is_null(), "{locked}");
    let before = chrono::Utc::now().timestamp_millis();
    let active = value(&cli(true, &["availability", "presence", "active"]).await);
    let after = chrono::Utc::now().timestamp_millis();
    let present = &active["availability"];
    assert_eq!(present["presence"], "present");
    assert_eq!(present["status"], "available");
    assert_eq!(present["status_source"], "presence");
    assert!(present["presence_observed_at"].is_string());
    let again = rfc3339_ms(&active["report_again_at"]);
    assert!((before + 600_000..=after + 600_000).contains(&again), "{active}");
    let human = cli(false, &["availability", "presence", "active"]).await;
    assert!(human.status.success(), "{}", String::from_utf8_lossy(&human.stderr));
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(human.contains("presence        present observed "), "{human}");
    assert!(human.contains("Report again at "), "{human}");

    let held = value(&cli(true, &[
        "availability", "set", "--interruptions", "none", "--deadline-clock", "hold-all",
        "--until", "2099-01-01T00:00:00Z",
    ]).await);
    assert_eq!(held["interruptions"], "none");
    assert_eq!(held["interruptions_until"], "2099-01-01T00:00:00.000Z");
    assert_eq!(held["deadline_clock"], "hold-all");
    assert!(held["deadline_clock_since"].is_string());
    assert_eq!(held["deadline_clock_until"], "2099-01-01T00:00:00.000Z");
    let defaults = value(&cli(true, &["availability", "clear"]).await);
    assert_eq!(defaults["status"], "available");
    assert_eq!(defaults["status_source"], "presence");
    assert_eq!(defaults["interruptions"], "all");
    assert!(defaults["interruptions_until"].is_null());
    assert_eq!(defaults["deadline_clock"], "run");
    assert!(defaults["deadline_clock_since"].is_null() && defaults["deadline_clock_until"].is_null());

    // Another person's read never carries presence.
    let other = value(&cli(true, &["availability", "--person", "person/ada", "--actor", "person/avery"]).await);
    assert_eq!(other["people"][0]["person"], "person/ada");
    assert_eq!(other["people"][0]["status"], "available");
    assert!(other["people"][0]["presence"].is_null());
    let invalid: [&'static [&'static str]; 3] = [
        &["availability", "set", "--status", "away", "--until", "2000-01-01T00:00:00Z"],
        &["availability", "set", "--status", "away", "--until", "soon"],
        &["availability", "presence", "inactive", "--observed-at", "2000-01-01T00:00:00Z"],
    ];
    for args in invalid {
        assert!(!cli(true, args).await.status.success(), "{args:?}");
    }
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn availability_cli_agent_reads_without_presence_and_cannot_write() {
    let root = tempfile::tempdir().unwrap();
    let (store, socket, config_home, server) = availability_fixture(root.path(), "person/ada").await;
    let agent = declare_agent_for(&store, "helper", "person/ada");
    value(&run_lane_cli(&socket, &config_home, None, true, &[
        "availability", "set", "--status", "away", "--interruptions", "urgent", "--for", "2h",
    ]).await);

    let read = value(&run_lane_cli(&socket, &config_home, Some(&agent), true, &["availability"]).await);
    let people = read["people"].as_array().unwrap();
    assert_eq!(people.len(), 1, "{read}");
    assert_eq!(people[0]["person"], "person/ada");
    assert_eq!(people[0]["status"], "away");
    assert_eq!(people[0]["interruptions"], "urgent");
    assert!(people[0]["presence"].is_null() && people[0]["presence_observed_at"].is_null());
    let human = run_lane_cli(&socket, &config_home, Some(&agent), false, &["availability"]).await;
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(human.contains("interruptions   urgent"), "{human}");
    assert!(!human.contains("presence "), "{human}");

    let index = store.index().unwrap();
    for args in [
        vec!["availability", "set", "--status", "available"],
        vec!["availability", "clear"],
        vec!["availability", "presence", "active"],
        vec!["availability", "set", "--status", "available", "--actor", "person/ada"],
    ] {
        let refusal = failure(&run_lane_cli(&socket, &config_home, Some(&agent), true, &args).await);
        assert!(refusal.contains("agent"), "{refusal}");
    }
    let explicit = ["availability", "clear", "--actor", agent.as_str()];
    let refusal = failure(&run_lane_cli(&socket, &config_home, None, true, &explicit).await);
    assert!(refusal.contains("only a person can change their own availability"), "{refusal}");
    assert_eq!(store.index().unwrap(), index, "a refused write reached the daemon");
    server.abort();

    // Refusal happens before any request: no daemon is needed to refuse.
    let absent = root.path().join("absent.sock");
    let refusal = failure(&run_lane_cli(&absent, &config_home, Some("agent/helper"), true, &[
        "availability", "set", "--status", "away",
    ]).await);
    assert!(refusal.contains("agent") && !refusal.contains("daemon"), "{refusal}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn availability_surfaces_to_an_asking_agent_in_ask_and_now() {
    let root = tempfile::tempdir().unwrap();
    let (store, socket, config_home, server) = availability_fixture(root.path(), "person/ada").await;
    let agent = declare_agent_for(&store, "asker", "person/ada");
    let held = value(&run_lane_cli(&socket, &config_home, None, true, &[
        "availability", "set", "--status", "away", "--interruptions", "urgent",
        "--deadline-clock", "hold-all", "--until", "2099-01-01T00:00:00Z",
    ]).await);
    let since = held["deadline_clock_since"].as_str().unwrap().to_owned();
    let expected = format!(
        "person/ada is away until 2099-01-01T00:00:00.000Z; interruptions: urgent until 2099-01-01T00:00:00.000Z; deadline clock: hold-all since {since} until 2099-01-01T00:00:00.000Z"
    );
    let ask = [
        "work", "ask", "--for", "person/ada", "--title", "Choose a release date",
        "--reason", "The release needs a date", "--new-run", "release-date",
        "--idempotency-key", "availability-ask",
    ];

    let asked = value(&run_lane_cli(&socket, &config_home, Some(&agent), true, &ask).await);
    assert!(asked["subject"].as_str().is_some_and(|subject| !subject.is_empty()), "{asked}");
    let seen = &asked["person_availability"];
    assert_eq!(seen["person"], "person/ada");
    assert_eq!(seen["status"], "away");
    assert_eq!(seen["status_until"], "2099-01-01T00:00:00.000Z");
    assert_eq!(seen["interruptions"], "urgent");
    assert_eq!(seen["deadline_clock"], "hold-all");
    assert!(seen["presence"].is_null(), "an asker never sees raw presence");
    assert_eq!(asked["urgent"], false);
    assert!(asked.get("deadline_held").is_none(), "an ask without --deadline has no known deadline to hold: {asked}");
    let human = run_lane_cli(&socket, &config_home, Some(&agent), false, &ask).await;
    assert!(human.status.success(), "{}", String::from_utf8_lossy(&human.stderr));
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(human.trim_end().ends_with(&format!("{expected}\nthis ask is not urgent")), "{human}");

    // The person's own Now names their availability before the ask waiting on them.
    let own = run_lane_cli(&socket, &config_home, None, false, &["now"]).await;
    assert!(own.status.success(), "{}", String::from_utf8_lossy(&own.stderr));
    let own = String::from_utf8_lossy(&own.stdout);
    assert!(own.starts_with(&format!("{expected}\n\n1 alert\n")), "{own}");
    let own = value(&run_lane_cli(&socket, &config_home, None, true, &["now"]).await);
    assert_eq!(own["availability"]["people"][0]["person"], "person/ada");
    assert_eq!(own["availability"]["people"][0]["presence"], "unreported");
    assert!(own["value"]["items"].as_array().is_some_and(|items| !items.is_empty()), "{own}");

    // An agent reading Now sees the people it works for, without their presence.
    let seat = run_lane_cli(&socket, &config_home, Some(&agent), false, &["now"]).await;
    assert!(seat.status.success(), "{}", String::from_utf8_lossy(&seat.stderr));
    assert!(String::from_utf8_lossy(&seat.stdout).starts_with(&format!("{expected}\n")));
    let seat = value(&run_lane_cli(&socket, &config_home, Some(&agent), true, &["now"]).await);
    let people = seat["availability"]["people"].as_array().unwrap();
    assert_eq!(people.len(), 1, "{seat}");
    assert_eq!(people[0]["status"], "away");
    assert!(people[0]["presence"].is_null());

    // With ask deadlines on, a critical ask that names a deadline is urgent and hold-all still
    // holds that deadline; a routine one is held too.
    store.set_ask_deadlines(true);
    let deadline_ask = |key: &'static str, priority: &'static str| {
        [
            "work", "ask", "--for", "person/ada", "--title", "Stop the rollout?",
            "--reason", "The rollout is failing", "--new-run", key,
            "--idempotency-key", key, "--priority", priority, "--deadline", "4h",
        ]
    };
    let critical = run_lane_cli(&socket, &config_home, Some(&agent), false, &deadline_ask("rollout-stop", "critical")).await;
    assert!(critical.status.success(), "{}", String::from_utf8_lossy(&critical.stderr));
    let critical = String::from_utf8_lossy(&critical.stdout);
    assert!(
        critical.trim_end().ends_with("this ask is urgent (priority critical); hold-all holds its deadline"),
        "{critical}"
    );
    let routine = value(&run_lane_cli(&socket, &config_home, Some(&agent), true, &deadline_ask("rollout-check", "normal")).await);
    assert_eq!(
        (&routine["urgent"], &routine["deadline_held"]),
        (&serde_json::json!(false), &serde_json::json!(true)),
        "{routine}"
    );

    // With no override, a locked device makes the person away; the agent never sees the raw
    // presence but its Now must still name the presence-derived away so it parks.
    let cleared = run_lane_cli(&socket, &config_home, None, true, &["availability", "clear"]).await;
    assert!(cleared.status.success(), "{}", String::from_utf8_lossy(&cleared.stderr));
    let locked = run_lane_cli(&socket, &config_home, None, true, &["availability", "presence", "locked"]).await;
    assert!(locked.status.success(), "{}", String::from_utf8_lossy(&locked.stderr));
    let seat = run_lane_cli(&socket, &config_home, Some(&agent), false, &["now"]).await;
    assert!(seat.status.success(), "{}", String::from_utf8_lossy(&seat.stderr));
    let seat = String::from_utf8_lossy(&seat.stdout);
    assert!(seat.starts_with("person/ada is away\n"), "{seat}");
    let seat = value(&run_lane_cli(&socket, &config_home, Some(&agent), true, &["now"]).await);
    let people = seat["availability"]["people"].as_array().unwrap();
    assert_eq!((people[0]["status"].as_str(), people[0]["status_source"].as_str()), (Some("away"), Some("presence")), "{seat}");
    assert!(people[0]["presence"].is_null(), "{seat}");
    server.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mission_and_work_detail_reads_ignore_script_actor_with_one_notice() {
    let root = tempfile::tempdir().unwrap();
    let state = test_state(root.path());
    let store = state.store.clone();
    let intent = fractal_daemon::graph::parse_intent(
        r#"version 2
mission "orchid-actor" state="ready" {
  goal "Check read actor compatibility."
  step "build" { assigned-to "person/avery" }
}
"#,
        store.origin(),
    )
    .unwrap();
    store.apply_internal(&intent, "cli-read-actor").unwrap();
    let run = store
        .create_mission_run(&MissionRunRequest {
            mission: "orchid-actor".into(),
            revision: None,
            workspace: root.path().to_str().unwrap().into(),
            requester: Some("person/avery".into()),
            mode: Some("run".into()),
            inputs: Default::default(),
            idempotency_key: "cli-read-actor".into(),
        })
        .unwrap();
    let socket = root.path().join("st3.sock");
    let served = socket.clone();
    let (ready, started) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        fractal_daemon::api::serve_unix_with_ready(&served, fractal_daemon::api::router(state), || {
            ready.send(()).unwrap();
        })
        .await
    });
    started.await.unwrap();
    for (command, subject) in [
        ("missions", run.subject.as_str()),
        ("work", run.steps[0].subject.as_str()),
    ] {
        let plain_human = run_cli_human(&socket, &[command, "show", subject]).await;
        assert!(
            plain_human.status.success(),
            "{}",
            String::from_utf8_lossy(&plain_human.stderr)
        );
        let plain_json = value(&run_cli(&socket, &[command, "show", subject]).await);
        for actor in ["agent/example/operator", "person/avery"] {
            for json in [false, true] {
                let args = [command, "show", subject, "--as", actor];
                let output = if json {
                    run_cli(&socket, &args).await
                } else {
                    run_cli_human(&socket, &args).await
                };
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    String::from_utf8_lossy(&output.stderr)
                        .lines()
                        .collect::<Vec<_>>(),
                    ["fractal: --as is ignored for this read; no actor is required"]
                );
                if json {
                    let returned = value(&output);
                    // Work detail includes a per-request envelope; compare its resource.
                    if command == "work" {
                        assert_eq!(returned["value"], plain_json["value"]);
                    } else {
                        assert_eq!(returned, plain_json);
                    }
                } else {
                    assert_eq!(without_ages(&output.stdout), without_ages(&plain_human.stdout));
                }
            }
        }
        let seat_read = run_cli_with_agent_env(
            &socket,
            "agent/example/seat",
            &[command, "show", subject, "--as", "person/avery"],
        )
        .await;
        let returned = value(&seat_read);
        assert_eq!(
            String::from_utf8_lossy(&seat_read.stderr)
                .lines()
                .collect::<Vec<_>>(),
            ["fractal: --as is ignored for this read; no actor is required"]
        );
        if command == "work" {
            assert_eq!(returned["value"], plain_json["value"]);
        } else {
            assert_eq!(returned, plain_json);
        }
        let help = run_cli_human(&socket, &[command, "show", "--help"]).await;
        assert!(help.status.success());
        let help = String::from_utf8_lossy(&help.stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(help.contains("--as <ACTOR>"), "{help}");
        assert!(help.contains("ignored with one notice"), "{help}");
    }
    server.abort();
}

#[test]
fn client_config_warns_once_on_stderr_and_doctor_lists_unknown_without_polluting_json() {
    if fractal_daemon::test_support::supervise_test() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let config_root = root.path().join("config");
    // Make build-tools independently PASS so only the config warning can make
    // strict doctor fail; none of these marker executables may be invoked.
    let bin = root.path().join("tools");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(
        fractal_runtime::resolve_executable("env", &std::env::vars().collect()).unwrap(),
        bin.join("env"),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    for tool in ["cargo", "rustc", "sccache", "git", "nix", "mold"] {
        let path = bin.join(tool);
        std::fs::write(&path, "#!/bin/sh\nexit 33\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(
        root.path().join(".bash_profile"),
        format!("export PATH='{}'\n", bin.display()),
    )
    .unwrap();
    std::fs::create_dir_all(config_root.join("st3")).unwrap();
    std::fs::write(config_root.join("st3/config.toml"),
        "node = 'fixture'\nseat_priority = 'normal'\nfuture_root = 'never-print-this'\n[github]\nfuture_nested = 'also-private'\n").unwrap();
    let output = fractal_daemon::test_support::command(test_bin!("fractal-fixture")).env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
        .env_remove("ST_MISSION_RUN")
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", &config_root)
        .env("XDG_STATE_HOME", root.path().join("state"))
        .args(["--json", "doctor", "--developer"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let checks = json["checks"].as_array().unwrap();
    assert_eq!(
        checks
            .iter()
            .find(|row| row["name"] == "build-tools")
            .unwrap()["status"],
        "pass"
    );
    let check = checks
        .iter()
        .find(|row| row["name"] == "client-config")
        .unwrap();
    let message = check["message"].as_str().unwrap();
    assert!(message.contains("[\"future_root\"]"));
    assert!(message.contains("[\"github\"][\"future_nested\"]"));
    assert_eq!(json["status"], "warn");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr
            .matches("ignoring unknown client config keys:")
            .count(),
        1
    );
    for text in [stderr.as_ref(), message] {
        assert!(!text.contains("never-print-this"));
        assert!(!text.contains("also-private"));
    }
    let strict = fractal_daemon::test_support::command(test_bin!("fractal-fixture")).env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
        .env_remove("ST_MISSION_RUN")
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", &config_root)
        .env("XDG_STATE_HOME", root.path().join("state"))
        .args(["--json", "doctor", "--developer", "--strict"])
        .output()
        .unwrap();
    assert!(
        !strict.status.success(),
        "strict doctor must fail on ignored config keys"
    );
    let strict_json: Value = serde_json::from_slice(&strict.stdout).unwrap();
    assert_eq!(strict_json["status"], "warn");
    assert!(
        strict_json["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "client-config")
    );
    assert!(String::from_utf8_lossy(&strict.stderr).contains("strict mode"));
    std::fs::write(
        config_root.join("st3/config.toml"),
        "node = 'fixture'\nseat_priority = 'normal'\n",
    )
    .unwrap();
    let valid = fractal_daemon::test_support::command(test_bin!("fractal-fixture")).env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
        .env_remove("ST_MISSION_RUN")
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", &config_root)
        .env("XDG_STATE_HOME", root.path().join("state"))
        .args(["--json", "doctor", "--developer", "--strict"])
        .output()
        .unwrap();
    assert!(
        valid.status.success(),
        "strict doctor must succeed after the unknown keys are removed: {valid:?}"
    );
    let valid_json: Value = serde_json::from_slice(&valid.stdout).unwrap();
    assert_eq!(valid_json["status"], "pass");
    assert!(
        !String::from_utf8_lossy(&valid.stderr).contains("ignoring unknown client config keys:")
    );
}

#[test]
fn setup_rejects_unknown_config_before_any_rewrite() {
    if fractal_daemon::test_support::supervise_test() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let original = b"# retain this text\nnode = 'fixture'\nfuture_root = 'fixture-secret'\n[github]\nfuture_nested = true\n";
    std::fs::write(&path, original).unwrap();
    let output = fractal_daemon::test_support::command(test_bin!("fractal-fixture")).env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
        .env_remove("ST_MISSION_RUN")
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_STATE_HOME", root.path().join("state"))
        .args(["setup", "--config"])
        .arg(&path)
        .args([
            "--yes",
            "--start",
            "false",
            "--install",
            "false",
            "--service",
            "false",
            "--harness",
            "none",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown field"));
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn local_state_commands_reject_unknown_config_before_using_default_state() {
    if fractal_daemon::test_support::supervise_test() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let config_root = root.path().join("config");
    let state_root = root.path().join("state");
    std::fs::create_dir_all(config_root.join("st3")).unwrap();
    std::fs::create_dir_all(state_root.join("st3")).unwrap();
    let marker = state_root.join("st3/keep-marker");
    std::fs::write(&marker, b"unchanged default-state fixture").unwrap();
    let path = config_root.join("st3/config.toml");
    let original = b"node = 'fixture'\nstate_dr = '/fictional/wrong-state'\n";
    std::fs::write(&path, original).unwrap();
    let missing_binary = root.path().join("no-harness");
    let cases: Vec<Vec<&str>> = vec![
        vec!["fleet", "status"],
        // Even a guard regression is confined to a private dry run, never a host uninstall.
        vec![
            "uninstall",
            "--dry-run",
            "--no-service",
            "--keep-binaries",
            "--offline",
        ],
        vec![
            "admission",
            "revoke",
            "omp",
            "--binary",
            missing_binary.to_str().unwrap(),
        ],
        vec!["service", "status"],
    ];
    for args in cases {
        let output = fractal_daemon::test_support::command(test_bin!("fractal-fixture")).env_remove("ST_AGENT").env_remove("FRACTAL_AGENT")
            .env_remove("ST_MISSION_RUN")
            .env("HOME", root.path())
            .env("XDG_CONFIG_HOME", &config_root)
            .env("XDG_STATE_HOME", &state_root)
            .env("ST3_ENDPOINT", root.path().join("missing.sock"))
            .env("ST3_DAEMON_WAIT", "0")
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("unknown field") && error.contains("state_dr"),
            "{args:?}: {error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), original, "{args:?}");
        assert_eq!(
            std::fs::read(&marker).unwrap(),
            b"unchanged default-state fixture",
            "{args:?}"
        );
        assert!(
            !state_root
                .join("st3/drivers/sessions/harness-admission")
                .exists()
        );
    }
}

/// Authored private Store/socket only: no live alert, person policy or native process.
#[tokio::test]
async fn alerts_cli_uses_granted_agent_identity_and_sender_owned_update_sources() {
    use fractal_daemon::model::{DelegationPolicyRequest, PersonAskRequest};
    use fractal_daemon::{AttentionSnapshotStore as _, DelegationStore as _, PersonWorkStore as _};
    let root = tempfile::tempdir().unwrap();
    let state = test_state(root.path());
    let helper = "agent/client-v0-cli.helper";
    let seat = "agent/client-v0-cli.worker";
    let source = "version 2\nagent \"worker\" { workspace \"/tmp\"; harness \"claude\" {} }\nagent \"helper\" { workspace \"/tmp\"; command \"true\" }\n";
    let intent = fractal_daemon::graph::parse_intent(source, "client-v0-cli").unwrap();
    let preview = state
        .store
        .mission(
            &intent,
            IntentInput {
                kdl: source.into(),
                source_name: None,
            },
        )
        .unwrap();
    state
        .store
        .apply_as(
            &intent,
            &preview.subject_tokens,
            "cli-alert-agents",
            Some("person/avery"),
        )
        .unwrap();
    let append = |subject: &str, kind: &str, actor: &str, fields: Value, key: &str| {
        state
            .store
            .append_claim(&ClaimInput {
                subject: subject.into(),
                kind: kind.into(),
                actor: Some(actor.into()),
                fields: serde_json::from_value(fields).unwrap(),
                evidence: vec![],
                expected_subject: None,
                idempotency_key: Some(key.into()),
            })
            .unwrap()
    };
    append(
        seat,
        "runtime.observed",
        seat,
        serde_json::json!({"status":"running","incarnation_id":"one"}),
        "cli-runtime",
    );
    let denial = append(
        seat,
        "harness.diagnostic",
        seat,
        serde_json::json!({"code":"permission-denied","driver":"claude","status":"Bash","reason":"Invented denial"}),
        "cli-denial",
    );
    let instruction = append(
        "message/cli-instruction",
        "message.sent",
        "person/avery",
        serde_json::json!({"from":"person/avery","to":helper,"content":"Dismiss that denied call. Report the result.","status":"sent"}),
        "cli-instruction",
    );
    let policy = state
        .store
        .set_delegation_policy(&DelegationPolicyRequest {
            person: "person/avery".into(),
            actor: "person/avery".into(),
            actions: vec!["close-item".into()],
            evidence: vec![instruction.id],
            idempotency_key: "cli-policy".into(),
        })
        .unwrap();
    let update = state
        .store
        .ask_person(&PersonAskRequest {
            priority: None,
            deadline_ms: None,
            default_answer: None,
            legacy_request: None,
            person: "person/avery".into(),
            title: "Invented old status".into(),
            reason: "This update is obsolete".into(),
            actor: helper.into(),
            step: None,
            new_run: None,
            incarnation: None,
            request: Some(
                serde_json::json!({"version":1,"type":"update","about":"message/cli-instruction"}),
            ),
            idempotency_key: "cli-update".into(),
        })
        .unwrap();
    let identity = serde_json::to_vec(&(seat, "person/avery", &denial.id)).unwrap();
    let card = format!("attention/{}", &hex::encode(Sha256::digest(identity))[..32]);
    let socket = root.path().join("alerts.sock");
    let served = socket.clone();
    let app = fractal_daemon::api::router(state.clone());
    let server = tokio::spawn(async move { fractal_daemon::api::serve_unix(&served, app).await });
    let config_home = root.path().join("config-home");
    std::fs::create_dir_all(&config_home).unwrap();
    for _ in 0..200 {
        if tokio::net::UnixStream::connect(&socket).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let base = [
        "alerts",
        "resolve",
        &card,
        "--outcome",
        "dismissed",
        "--for",
        "person/avery",
        "--policy",
        &policy.id,
        "--instruction",
        "message/cli-instruction",
        "--quote",
        "Dismiss that denied call.",
        "--episode",
        &denial.id,
    ];
    let mut borrowed = base.to_vec();
    borrowed.extend(["--as", "person/avery"]);
    assert!(
        !run_lane_cli(&socket, &config_home, Some(helper), true, &borrowed)
            .await
            .status
            .success()
    );
    assert_eq!(state.store.prompt_answer(&denial.id).unwrap().answer, None);
    let mut granted = base.to_vec();
    granted.extend(["--as", helper]);
    let result = run_lane_cli(&socket, &config_home, Some(helper), true, &granted).await;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let answer: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(answer["actor"], helper);
    assert_eq!(answer["outcome"], "dismissed");
    let withdrawn = run_lane_cli(
        &socket,
        &config_home,
        Some(helper),
        true,
        &[
            "alerts",
            "withdraw",
            &update.subject,
            "--as",
            helper,
            "--reason",
            "Obsolete update",
            "--idempotency-key",
            "cli-withdraw",
        ],
    )
    .await;
    assert!(
        withdrawn.status.success(),
        "{}",
        String::from_utf8_lossy(&withdrawn.stderr)
    );
    let value: Value = serde_json::from_slice(&withdrawn.stdout).unwrap();
    assert_eq!(value["status"], "cancelled");
    assert_eq!(
        state
            .store
            .step_run(&update.subject)
            .unwrap()
            .unwrap()
            .status,
        "cancelled"
    );
    server.abort();
    let _ = server.await;
}
