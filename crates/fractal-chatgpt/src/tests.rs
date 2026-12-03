use super::*;
use axum::{body::{Body, to_bytes}, http::Request};
use std::os::unix::fs::{PermissionsExt, symlink};
use tower::ServiceExt;

fn disconnected_adapter() -> Adapter {
    Adapter {
        client: fractal_tls::client_builder().unix_socket("/nonexistent/fractal-chatgpt-tests/fractal-client.sock").build().unwrap(),
        bearer: "test-only-not-a-daemon-credential".into(),
        profile: Profile::ChatGpt,
    }
}

#[test]
fn server_identity_uses_fractal_chatgpt() {
    assert_eq!(disconnected_adapter().get_info().server_info.name, "fractal-chatgpt");
}

#[test]
fn server_identity_uses_fractal_mcp() {
    let mut adapter = disconnected_adapter();
    adapter.profile = Profile::Mcp;
    assert_eq!(adapter.get_info().server_info.name, "fractal-mcp");
}

#[test]
fn adapter_accepts_only_paired_gateway_socket_names() {
    let dir = tempfile::tempdir().unwrap();
    let credential = dir.path().join("credential");
    std::fs::write(&credential, "test-only-token").unwrap();
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Adapter::new(&dir.path().join("fractal-client.sock"), &credential).is_ok());
    for profile in [Profile::ChatGpt, Profile::Mcp] {
        assert!(Adapter::with_profile(&dir.path().join("fractal-client.sock"), &credential, profile).is_ok());
        // LIVE-MIGRATION BRIDGE arn:lmig:smalltalk:2026-11-01-socket-names-fractal — DELETE at contraction
        assert!(Adapter::with_profile(&dir.path().join("st3-client.sock"), &credential, profile).is_ok());
        // LIVE-MIGRATION END arn:lmig:smalltalk:2026-11-01-socket-names-fractal
        for name in ["fractal.sock", "st3.sock", "other.sock", "fractal-client.sock.extra"] {
            let error = Adapter::with_profile(&dir.path().join(name), &credential, profile).err().unwrap();
            assert!(error.to_string().contains("only the paired gateway"), "{profile:?}: {name}: {error}");
        }
    }
}

#[test]
fn discovery_has_exactly_fourteen_closed_tools_and_correct_hints() {
    let expected = [
        (ALERTS_LIST, true, false, false),
        (ALERT_GET, true, false, false),
        (ALERT_ANSWER, false, true, false),
        (MISSIONS_LIST, true, false, false),
        (AGENTS_LIST, true, false, false),
        (AVAILABILITY_GET, true, false, false),
        (CONVERSATIONS_LIST, true, false, false),
        (CONVERSATION_DETAIL, true, false, false),
        (CONVERSATION_TIMELINE, true, false, false),
        (CONVERSATION_SEARCH, true, false, false),
        (CONVERSATION_READ, true, false, false),
        (MESSAGE_SEND, false, false, true),
        (SLO_LIST, true, false, false),
        (SLO_HISTORY, true, false, false),
    ];
    let tools = tool_definitions(Profile::ChatGpt);
    assert_eq!(tools.len(), expected.len());
    for (tool, (name, read, destructive, open_world)) in tools.iter().zip(expected) {
        let published = serde_json::to_value(tool).unwrap();
        assert_eq!(published["name"], name);
        assert_eq!(published["annotations"], json!({
            "readOnlyHint": read, "destructiveHint": destructive,
            "idempotentHint": true, "openWorldHint": open_world,
        }));
        assert_eq!(published["inputSchema"]["type"], "object");
        assert_eq!(published["inputSchema"]["additionalProperties"], false);
    }
}

#[test]
fn writes_publish_typed_closed_fences() {
    for name in [ALERT_ANSWER, MESSAGE_SEND] {
        let contract = schema(name);
        let fence = &contract["properties"]["fence"];
        assert_eq!(fence["type"], "object");
        assert_eq!(fence["required"], json!(["snapshot_id"]));
        assert_eq!(fence["additionalProperties"], false);
        assert_eq!(fence["properties"]["snapshot_id"]["type"], "string");
        assert_eq!(fence["properties"]["subject_revisions"]["type"], "object");
        assert_eq!(fence["properties"]["subject_revisions"]["additionalProperties"], json!({"type":"string"}));
        assert!(fence["description"].as_str().unwrap().contains("snapshot"));
    }
}

#[test]
fn writes_publish_action_identity_constraints() {
    for tool in tool_definitions(Profile::ChatGpt).iter().filter(|tool| matches!(tool.name.as_ref(), ALERT_ANSWER | MESSAGE_SEND)) {
        let published = serde_json::to_value(tool).unwrap();
        let properties = &published["inputSchema"]["properties"];
        assert_eq!(properties["action_id"]["pattern"], "^action/");
        assert_eq!(properties["action_id"]["description"], "Unique per intended action, e.g. action/<short-slug>; reuse the same value on a retry");
        assert_eq!(properties["idempotency_key"]["pattern"], "^[ -~]{16,256}$");
        assert!(properties["idempotency_key"].get("minLength").is_none());
        assert!(properties["idempotency_key"].get("maxLength").is_none());
        assert_eq!(properties["idempotency_key"]["description"], "16-256 printable ASCII chars only (stricter than daemon byte-length bounds); reuse the exact value on retries of the same action");
        assert!(properties["fence"]["properties"]["snapshot_id"]["description"].as_str().unwrap().contains("immediately preceding read result"));
    }
}

fn send_arguments() -> Value {
    json!({"action_id":"action/test", "idempotency_key":"test-key-12345678",
        "fence":{"snapshot_id":"snapshot/test", "subject_revisions":{"agent/example-recipient":"claim/test"}},
        "to":"agent/example-recipient", "title":"Hello", "content":"Exact content"})
}

#[test]
fn validation_accepts_every_published_tool_contract() {
    for name in [ALERTS_LIST, MISSIONS_LIST, AGENTS_LIST, CONVERSATIONS_LIST] {
        assert!(validate_arguments(name, &json!({})).is_ok());
        assert!(validate_arguments(name, &json!({"limit":1,"cursor":"opaque","max_response_bytes":16384})).is_ok());
    }
    assert!(validate_arguments(ALERT_GET, &json!({"alert_id":"attention/test"})).is_ok());
    assert!(validate_arguments(AVAILABILITY_GET, &json!({})).is_ok());
    assert!(validate_arguments(CONVERSATION_READ, &json!({"agent_id":"agent/example-reader","session_id":"session/a",
        "reference":"opaque","revision":"claim/a","start":0,"end":1,"max_response_bytes":1})).is_ok());
    assert!(validate_arguments(MESSAGE_SEND, &send_arguments()).is_ok());
    assert!(validate_arguments(SLO_LIST, &json!({})).is_ok());
    assert!(validate_arguments(SLO_LIST, &json!({"max_response_bytes":16384})).is_ok());
    assert!(validate_arguments(SLO_HISTORY, &json!({"id":"merge-latency/p95"})).is_ok());
    assert!(validate_arguments(SLO_HISTORY, &json!({"id":"cpu","since_ms":0,"until_ms":1,"steps":1000,"max_response_bytes":16384})).is_ok());
    assert!(validate_arguments(ALERT_ANSWER, &json!({"action_id":"action/test","idempotency_key":"test-key-12345678",
        "fence":{"snapshot_id":"snapshot/test"},"alert_id":"attention/test","episode":"episode/test",
        "option":"done","summary":"Done"})).is_ok());
}

#[test]
fn attention_selector_is_additive_discoverable_and_exact() {
    let contract = schema(ALERTS_LIST);
    assert_eq!(contract["required"], json!([]));
    assert_eq!(contract["properties"]["agent_id"]["maxLength"], 256);
    assert!(validate_arguments(ALERTS_LIST, &json!({"agent_id":"agent/example-reader"})).is_ok());
    for invalid in ["chief-of-staff", "agent/", "person/operator", "agent/private prose"] {
        assert_eq!(validate_arguments(ALERTS_LIST, &json!({"agent_id":invalid}))
            .unwrap_err()["code"], "invalid-arguments");
    }
    assert!(validate_arguments(ALERTS_LIST, &json!({"agent_id":false})).is_err());
    assert!(validate_arguments(MISSIONS_LIST, &json!({"agent_id":"agent/example-reader"})).is_err());
    // The two selectors are independent: each tool accepts only its own.
    assert!(validate_arguments(AGENTS_LIST, &json!({"agent_id":"agent/example-reader"})).is_ok());
}

#[test]
fn agent_selector_is_additive_discoverable_and_exact() {
    let contract = schema(AGENTS_LIST);
    assert_eq!(contract["required"], json!([]));
    assert_eq!(contract["properties"]["agent_id"]["maxLength"], 256);
    assert!(validate_arguments(AGENTS_LIST, &json!({"agent_id":"agent/example-reader"})).is_ok());
    for invalid in ["example-reader", "agent/", "person/robin", "agent/example-invalid prose"] {
        assert_eq!(validate_arguments(AGENTS_LIST, &json!({"agent_id":invalid}))
            .unwrap_err()["code"], "invalid-arguments");
    }
    assert!(validate_arguments(AGENTS_LIST, &json!({"agent_id":false})).is_err());
    assert!(validate_arguments(ALERTS_LIST, &json!({"agent_id":"agent/example-reader"})).is_ok());
    assert!(validate_arguments(MISSIONS_LIST, &json!({"agent_id":"agent/example-reader"})).is_err());
}

fn write_arguments(name: &str) -> Value {
    if name == MESSAGE_SEND {
        send_arguments()
    } else {
        json!({"action_id":"action/test","idempotency_key":"test-key-12345678",
            "fence":{"snapshot_id":"snapshot/test"},"alert_id":"attention/test","episode":"episode/test",
            "option":"done","summary":"Done"})
    }
}

#[tokio::test]
async fn action_identity_violations_fail_before_contacting_gateway() {
    let adapter = disconnected_adapter();
    for name in [ALERT_ANSWER, MESSAGE_SEND] {
        for (field, value, rule) in [
            ("action_id", "test".to_owned(), "^action/"),
            ("action_id", "prefix/action/test".to_owned(), "^action/"),
            ("idempotency_key", "k".repeat(15), "16-256 printable ASCII"),
            ("idempotency_key", "k".repeat(257), "16-256 printable ASCII"),
            ("idempotency_key", "\u{e9}".repeat(16), "printable ASCII"),
            ("idempotency_key", "\u{e9}".repeat(256), "printable ASCII"),
            ("idempotency_key", format!("{}\n", "k".repeat(16)), "printable ASCII"),
            ("idempotency_key", format!("{}\t", "k".repeat(16)), "printable ASCII"),
        ] {
            let mut args = write_arguments(name);
            args[field] = json!(value);
            let error = call(&adapter, name, &args).await.unwrap_err();
            assert_eq!(error["code"], "invalid-arguments", "{name}: {args}");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(field) && message.contains(rule), "{message}");
        }
    }
}

#[test]
fn action_identity_accepts_inclusive_key_length_bounds() {
    for name in [ALERT_ANSWER, MESSAGE_SEND] {
        for length in [16, 256] {
            for character in ['k', ' ', '~'] {
                let mut args = write_arguments(name);
                args["idempotency_key"] = json!(character.to_string().repeat(length));
                assert!(validate_arguments(name, &args).is_ok(), "{name}: {length}: {character}");
            }
        }
    }
}

#[test]
fn validation_rejects_unknown_tools_nonobjects_extra_missing_and_wrong_types() {
    assert_eq!(validate_arguments("shell", &json!({})).unwrap_err()["code"], "unknown-tool");
    let negatives = [
        (ALERTS_LIST, json!(null)),
        (ALERTS_LIST, json!([])),
        (ALERTS_LIST, json!({"command":"ignored?"})),
        (ALERTS_LIST, json!({"limit":"1"})),
        (ALERTS_LIST, json!({"limit":0})),
        (ALERTS_LIST, json!({"limit":-1})),
        (ALERTS_LIST, json!({"limit":1.5})),
        (ALERTS_LIST, json!({"cursor":true})),
        (ALERTS_LIST, json!({"max_response_bytes":0})),
        (ALERTS_LIST, json!({"max_response_bytes":16385})),
        (ALERT_GET, json!({})),
        (ALERT_GET, json!({"alert_id":null})),
        (AVAILABILITY_GET, json!({"limit":1})),
        (AVAILABILITY_GET, json!({"person":"person/ada"})),
        (AVAILABILITY_GET, json!({"max_response_bytes":"4096"})),
        (ALERT_GET, json!({"alert_id":3})),
        (ALERT_ANSWER, json!({"action_id":"a"})),
        (CONVERSATION_READ, json!({"agent_id":"a","session_id":"s","reference":"r","revision":"v","start":-1,"end":3})),
        (CONVERSATION_READ, json!({"agent_id":"a","session_id":"s","reference":"r","revision":"v","start":0,"end":"3"})),
        (SLO_LIST, json!({"limit":0})),
        (SLO_LIST, json!({"cursor":7})),
        (SLO_HISTORY, json!({})),
        (SLO_HISTORY, json!({"id":7})),
        (SLO_HISTORY, json!({"id":"cpu","steps":0})),
        (SLO_HISTORY, json!({"id":"cpu","steps":1001})),
        (SLO_HISTORY, json!({"id":"cpu","since_ms":"1"})),
        (SLO_HISTORY, json!({"id":"cpu","since_ms":-1})),
    ];
    for (name, args) in negatives {
        assert_eq!(validate_arguments(name, &args).unwrap_err()["code"], "invalid-arguments", "{name}: {args}");
    }
}

#[test]
fn validation_rejects_open_or_untyped_nested_fences() {
    for fence in [json!(null), json!({}), json!({"snapshot_id":7}),
        json!({"snapshot_id":"s","shell":"ignored?"}),
        json!({"snapshot_id":"s","subject_revisions":[]}),
        json!({"snapshot_id":"s","subject_revisions":{"agent/example-reader":42}})] {
        let mut args = send_arguments();
        args["fence"] = fence;
        assert_eq!(validate_arguments(MESSAGE_SEND, &args).unwrap_err()["code"], "invalid-arguments");
    }
    for key in ["action_id", "idempotency_key", "to", "title", "content"] {
        let mut args = send_arguments();
        args[key] = json!(false);
        assert!(validate_arguments(MESSAGE_SEND, &args).is_err(), "{key}");
        args.as_object_mut().unwrap().remove(key);
        assert!(validate_arguments(MESSAGE_SEND, &args).is_err(), "missing {key}");
    }
}

fn bounded_read_cases() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        (AVAILABILITY_GET, "availability", json!({"max_response_bytes":16384})),
        (CONVERSATIONS_LIST, "conversations", json!({"cursor":"page/a +&?","limit":2,"max_response_bytes":16384})),
        (CONVERSATION_DETAIL, "conversation-detail", json!({"agent_id":"agent/example-reader","max_response_bytes":16384})),
        (CONVERSATION_TIMELINE, "conversation-timeline", json!({"agent_id":"agent/example-reader","session_id":"session/a","cursor":"page/a +&?","limit":2,"max_response_bytes":16384})),
        (CONVERSATION_SEARCH, "conversation-search", json!({"text":"hello +&? café","agent_id":"agent/example-reader","cursor":"page/a +&?","limit":2,"max_response_bytes":16384})),
        (CONVERSATION_READ, "conversation-content", json!({"agent_id":"agent/example-reader","session_id":"session/a","reference":"content/a +&?","revision":"revision/a","start":0,"end":12,"max_response_bytes":16384})),
        (SLO_LIST, "slo", json!({"cursor":"page/a +&?","limit":2,"max_response_bytes":16384})),
        (SLO_HISTORY, "slo-history", json!({"id":"merge-latency/p95","since_ms":1,"until_ms":2,"steps":120,"max_response_bytes":16384})),
    ]
}

#[test]
fn bounded_reads_validate_exact_fields_required_selectors_and_budgets() {
    for (name, _, args) in bounded_read_cases() {
        assert!(validate_arguments(name, &args).is_ok(), "{name}");
        let contract = schema(name);
        for required in contract["required"].as_array().unwrap() {
            let mut missing = args.clone();
            missing.as_object_mut().unwrap().remove(required.as_str().unwrap());
            assert!(validate_arguments(name, &missing).is_err(), "{name}: missing {required}");
        }
        for (key, value) in [
            ("max_response_bytes", json!(0)),
            ("max_response_bytes", json!(16385)),
            ("max_response_bytes", json!("4096")),
            ("person", json!("person/robin")),
            ("environment", json!(true)),
            ("sender", json!("assistant/chatgpt")),
            ("recipient", json!("agent/example-recipient")),
        ] {
            let mut invalid = args.clone();
            invalid[key] = value;
            assert!(validate_arguments(name, &invalid).is_err(), "{name}: {key}");
        }
        for (key, property) in contract["properties"].as_object().unwrap() {
            let mut invalid = args.clone();
            invalid[key] = if property["type"] == "string" { json!(7) } else { json!("7") };
            assert!(validate_arguments(name, &invalid).is_err(), "{name}: {key}");
        }
    }
    assert!(validate_arguments(CONVERSATIONS_LIST, &json!({})).is_ok());
    assert!(validate_arguments(CONVERSATION_TIMELINE, &json!({"agent_id":"agent/example-reader"})).is_ok());
    assert!(validate_arguments(CONVERSATION_SEARCH, &json!({"text":"hello"})).is_ok());
}

#[tokio::test]
async fn bounded_reads_dispatch_exact_get_routes_queries_and_bearer_and_preserve_envelopes() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let expected = json!({
        "api_version":"st3.client.v0",
        "value":{"items":[],"page":{"next_cursor":"page/next"}},
        "snapshot":{"id":"snapshot/read"}
    });
    let response = expected.clone();
    let (sent, mut received) = tokio::sync::mpsc::channel(1);
    let gateway = Router::new().fallback(
        move |method: axum::http::Method, uri: axum::http::Uri,
              headers: axum::http::HeaderMap,
              axum::extract::Query(query): axum::extract::Query<std::collections::BTreeMap<String, String>>| {
            let sent = sent.clone();
            let response = response.clone();
            async move {
                sent.send((method, uri.path().to_owned(), headers, query)).await.unwrap();
                axum::Json(response)
            }
        },
    );
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    let adapter = Adapter {
        client: fractal_tls::client_builder().unix_socket(socket).build().unwrap(),
        bearer: "test-only-read-credential".into(),
        profile: Profile::ChatGpt,
    };
    for (name, route, args) in bounded_read_cases() {
        assert_eq!(call(&adapter, name, &args).await.unwrap(), expected, "{name}");
        let (method, path, headers, query) = received.recv().await.unwrap();
        assert_eq!(method, axum::http::Method::GET, "{name}");
        assert_eq!(path, format!("/v1/client/assistant/{route}"), "{name}");
        assert_eq!(headers["authorization"], "Bearer test-only-read-credential");
        let expected_query: std::collections::BTreeMap<_, _> = args.as_object().unwrap()
            .iter().map(|(key, value)| (key.clone(), value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string())))
            .collect();
        assert_eq!(query, expected_query, "{name}");
    }
    server.abort();
}

#[tokio::test]
async fn deprecated_aliases_dispatch_identically_for_all_fourteen_tools() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let gateway = Router::new().fallback(|request: Request<Body>| async move {
        let (parts, body) = request.into_parts();
        let bytes = to_bytes(body, 65536).await.unwrap();
        axum::Json(json!({"method":parts.method.as_str(), "uri":parts.uri.to_string(),
            "body":String::from_utf8(bytes.to_vec()).unwrap()}))
    });
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    let mut adapter = Adapter {
        client: fractal_tls::client_builder().unix_socket(socket).build().unwrap(),
        bearer: "test-only-alias-credential".into(),
        profile: Profile::ChatGpt,
    };
    for profile in [Profile::ChatGpt, Profile::Mcp] {
        adapter.profile = profile;
        let mut cases = bounded_read_cases().into_iter()
            .map(|(name, _, args)| (name, args)).collect::<Vec<_>>();
        cases.extend([
            (ALERTS_LIST, json!({})),
            (ALERT_GET, json!({"alert_id":"attention/test"})),
            (MISSIONS_LIST, json!({})),
            (AGENTS_LIST, json!({})),
            (ALERT_ANSWER, write_arguments(ALERT_ANSWER)),
            (MESSAGE_SEND, write_arguments(MESSAGE_SEND)),
        ]);
        assert_eq!(cases.len(), 14);
        for (name, args) in cases {
            let alias = format!("st_{}", name.strip_prefix("fractal_").unwrap());
            assert_eq!(call(&adapter, &alias, &args).await.unwrap(),
                call(&adapter, name, &args).await.unwrap(), "{profile:?}: {alias}");
            assert_eq!(call(&adapter, &alias, &json!(null)).await.unwrap_err(),
                call(&adapter, name, &json!(null)).await.unwrap_err(), "{profile:?}: {alias}");
        }
        assert_eq!(call(&adapter, "st_unknown", &json!({})).await.unwrap_err()["code"], "unknown-tool");
    }
    server.abort();
}

#[tokio::test]
async fn http_tools_list_advertises_only_canonical_names() {
    let response = http_router(disconnected_adapter()).oneshot(
        Request::builder().method("POST").uri("/mcp")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-03-26")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}).to_string()))
            .unwrap()
    ).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    let published = result["result"]["tools"].as_array().unwrap();
    assert_eq!(published.len(), 14);
    for (tool, (name, _, _)) in published.iter().zip(TOOLS) {
        assert_eq!(tool["name"], *name);
        assert!(name.starts_with("fractal_"));
    }
}

#[tokio::test]
async fn bounded_read_budget_denials_remain_incomplete_errors() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let gateway = Router::new().fallback(|| async {
        (StatusCode::PAYLOAD_TOO_LARGE, axum::Json(json!({"code":"response-budget-exceeded"})))
    });
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    let adapter = Adapter {
        client: fractal_tls::client_builder().unix_socket(socket).build().unwrap(),
        bearer: "test-only-read-credential".into(),
        profile: Profile::ChatGpt,
    };
    let result = call(&adapter, CONVERSATIONS_LIST, &json!({"max_response_bytes":1})).await;
    server.abort();
    assert_eq!(result.unwrap_err(), json!({
        "code":"incomplete","http_status":413,"daemon":{"code":"response-budget-exceeded"}
    }));
}

#[tokio::test]
async fn invalid_calls_fail_before_contacting_gateway() {
    let error = call(&disconnected_adapter(), MESSAGE_SEND, &json!({"command":"no"})).await.unwrap_err();
    assert_eq!(error["code"], "invalid-arguments");
}

#[tokio::test]
async fn alert_answer_maps_to_work_done_and_returns_direct_action_result_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let expected = json!({
        "api_version":"st3.client.v0",
        "value":{"kind":"action-result", "action_id":"action/answer",
            "operation_id":"operation/client-answer", "status":"completed",
            "affected_ids":["step-run/test/ask"], "snapshot_id":"snapshot/after-answer"},
        "snapshot":{"id":"snapshot/after-answer"}
    });
    let response = expected.clone();
    let (sent, mut received) = tokio::sync::mpsc::channel(1);
    let gateway = Router::new().route("/v1/client/assistant/propose", axum::routing::post(
        move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| async move {
            sent.send((headers, body)).await.unwrap();
            axum::Json(response)
        },
    ));
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    let adapter = Adapter {
        client: fractal_tls::client_builder().unix_socket(socket).build().unwrap(),
        bearer: "test-only-answer-credential".into(),
        profile: Profile::ChatGpt,
    };
    let arguments = json!({
        "action_id":"action/answer", "idempotency_key":"answer-key-0000001",
        "fence":{"snapshot_id":"snapshot/before-answer"},
        "alert_id":"step-run/test/ask", "episode":"claim/ask", "option":"yes",
        "summary":"Proceed with the selected option"
    });
    let result = call(&adapter, ALERT_ANSWER, &arguments).await;
    server.abort();
    assert_eq!(result.unwrap(), expected);
    let (headers, body) = received.recv().await.unwrap();
    assert_eq!(headers["authorization"], "Bearer test-only-answer-credential");
    assert_eq!(body, json!({
        "api_version":"st3.client.v0", "id":"action/answer", "type":"work.done",
        "idempotency_key":"answer-key-0000001", "fence":{"snapshot_id":"snapshot/before-answer"},
        "parameters":{"target_id":"step-run/test/ask", "episode":"claim/ask",
            "summary":"Proceed with the selected option", "answer":{"id":"yes"}}
    }));
    assert!(expected["value"].get("approval_id").is_none());
}

#[tokio::test]
async fn http_router_rejects_get_mcp_and_unknown_paths_without_content() {
    let app = http_router(disconnected_adapter());
    for (method, path, status) in [
        ("GET", "/mcp", StatusCode::METHOD_NOT_ALLOWED),
        ("GET", "/unknown", StatusCode::NOT_FOUND),
        ("POST", "/unknown", StatusCode::NOT_FOUND),
    ] {
        let response = app.clone().oneshot(Request::builder().method(method).uri(path).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), status);
        assert!(to_bytes(response.into_body(), 1024).await.unwrap().is_empty());
    }
}

#[test]
fn credential_reader_accepts_only_bounded_owner_only_regular_token_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credential");
    std::fs::write(&path, "test-token\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(read_credential(&path).unwrap(), "test-token");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert!(read_credential(&path).is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = dir.path().join("link");
    symlink(&path, &link).unwrap();
    assert!(read_credential(&link).is_err());
    assert!(read_credential(dir.path()).is_err());
    for bad in ["", " \n", "two tokens", "token\ninjected", "nonascii-\u{e9}"] {
        std::fs::write(&path, bad).unwrap();
        assert!(read_credential(&path).is_err());
    }
    std::fs::write(&path, "a".repeat(4097)).unwrap();
    assert!(read_credential(&path).is_err());
    std::fs::write(&path, [0xff]).unwrap();
    assert!(read_credential(&path).is_err());
}

#[derive(Clone, Default)]
struct CapturedLogs(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);
impl std::io::Write for CapturedLogs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLogs {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer { self.clone() }
}
impl CapturedLogs {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().clone()).unwrap()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn dispatch_telemetry_is_correlated_and_content_free() {
    let logs = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt().without_time().with_ansi(false)
        .with_writer(logs.clone()).finish();
    let _capture = tracing::subscriber::set_default(subscriber);
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("fractal-client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let id = "request/12345678-1234-1234-1234-123456789abc";
    let body = json!({"request_id":id,"value":{"content":"RESPONSE_CONTENT_SENTINEL"}}).to_string();
    let expected_bytes = body.len();
    let server_body = body.clone();
    let router = Router::new()
        .route("/v1/client/assistant/attention-rich", get(move || {
            let body = server_body.clone();
            async move { body }
        }))
        .route("/v1/client/assistant/propose", axum::routing::post(|| async {
            (StatusCode::FORBIDDEN, r#"{"request_id":"REQUEST_SECRET_SENTINEL","code":"ERROR_SECRET_SENTINEL","message":"ERROR_CONTENT_SENTINEL"}"#)
        }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap(); });
    let adapter = Adapter { client: fractal_tls::client_builder().unix_socket(socket.as_path()).build().unwrap(),
        bearer: "BEARER_SECRET_SENTINEL".into(), profile: Profile::ChatGpt };
    assert_eq!(call(&adapter, "st_alerts_list", &json!({"cursor":"CURSOR_SECRET_SENTINEL"})).await.unwrap()["request_id"], id);
    let mut args = send_arguments();
    args["content"] = json!("ARGUMENT_CONTENT_SENTINEL");
    assert_eq!(call(&adapter, MESSAGE_SEND, &args).await.unwrap_err()["code"], "daemon-denied");
    assert_eq!(call(&adapter, "UNKNOWN_TOOL_SECRET_SENTINEL", &json!({})).await.unwrap_err()["code"], "unknown-tool");
    assert_eq!(call(&adapter, ALERT_GET, &json!({})).await.unwrap_err()["code"], "invalid-arguments");
    let text = logs.text();
    assert_eq!(text.matches("ChatGPT tool call finished").count(), 4, "{text}");
    assert_eq!(text.matches("fractal_chatgpt::call").count(), 4, "{text}");
    assert!(!text.contains("st_chatgpt::call"), "{text}");
    for field in ["tool=\"fractal_alerts_list\"", "outcome=\"success\"", "code=\"ok\"",
        "outcome=\"error\"", "code=\"daemon-denied\"", "code=\"invalid-arguments\"",
        "tool=\"unknown\"", "duration_ms=", id, &format!("response_bytes={expected_bytes}")] {
        assert!(text.contains(field), "{field}: {text}");
    }
    assert!(!text.contains("tool=\"st_alerts_list\""), "{text}");
    assert!(!text.contains("SENTINEL"), "{text}");
    server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn dispatch_telemetry_records_decode_transport_and_cancelled_outcomes() {
    let logs = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt().without_time().with_ansi(false)
        .with_writer(logs.clone()).finish();
    let _capture = tracing::subscriber::set_default(subscriber);
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("fractal-client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let notify = entered.clone();
    let router = Router::new()
        .route("/v1/client/assistant/attention-rich", get(|| async { "INVALID_BODY_SECRET_SENTINEL" }))
        .route("/v1/client/assistant/agents-rich", get(move || {
            let notify = notify.clone();
            async move {
                notify.notify_one();
                std::future::pending::<String>().await
            }
        }))
        .route("/v1/client/assistant/missions-rich", get(|| async {
            (StatusCode::PAYLOAD_TOO_LARGE, r#"{"code":"response-budget-exceeded","message":"BUDGET_CONTENT_SENTINEL"}"#)
        }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap(); });
    let adapter = Adapter { client: fractal_tls::client_builder().unix_socket(socket.as_path()).build().unwrap(), bearer: "test".into(), profile: Profile::ChatGpt };
    assert_eq!(call(&adapter, ALERTS_LIST, &json!({})).await.unwrap_err()["code"], "invalid-daemon-response");
    assert_eq!(call(&adapter, MISSIONS_LIST, &json!({})).await.unwrap_err()["code"], "incomplete");
    assert_eq!(call(&disconnected_adapter(), ALERTS_LIST, &json!({})).await.unwrap_err()["code"], "unavailable");
    {
        let args = json!({});
        let pending = call(&adapter, AGENTS_LIST, &args);
        tokio::pin!(pending);
        tokio::select! {
            () = entered.notified() => {},
            result = &mut pending => panic!("dispatch completed before cancellation: {result:?}"),
        }
    }
    let text = logs.text();
    assert_eq!(text.matches("ChatGPT tool call finished").count(), 4, "{text}");
    for code in ["invalid-daemon-response", "incomplete", "unavailable", "cancelled"] {
        assert!(text.contains(&format!("code=\"{code}\"")), "{text}");
    }
    assert!(text.contains("outcome=\"cancelled\""), "{text}");
    assert!(!text.contains("SENTINEL"), "{text}");
    server.abort();
}

#[test]
fn chatgpt_discovery_matches_main_golden() {
    // Captured from origin/main c49adcb0e802baa643711082bc66611d9c0e5d6c,
    // not regenerated from this branch's TOOLS/schema(). Compared as JSON values
    // because serde_json preserve_order depends on workspace feature unification.
    // Audited against main b44e814284: the captured revision's only lib.rs
    // changes are socket admission, with no discovery/schema changes. Preserve
    // the independently captured bytes rather than regenerating from PR code.
    // In a scratch worktree at that SHA, temporarily add
    // capture_main_chatgpt_tools_golden in crates/fractal-chatgpt/src/tests.rs,
    // writing serde_json::to_vec(&ListToolsResult {
    // tools: tool_definitions(), ..Default::default() }) to a capture file.
    // Run `cargo test -p fractal-chatgpt capture_main_chatgpt_tools_golden`,
    // copy those bytes here, then discard the temporary test.
    // Adding fractal_availability_get inserted its definition after
    // fractal_agents_list; the other entries are unchanged. Its description
    // later gained the note-truncation sentences, edited in place.
    // Adding fractal_slo_list and fractal_slo_history appended their two
    // definitions at the end.
    let result = ListToolsResult {
        tools: tool_definitions(Profile::ChatGpt),
        ..Default::default()
    };
    let golden: Value =
        serde_json::from_slice(include_bytes!("testdata/chatgpt-tools-list.json")).unwrap();
    assert_eq!(serde_json::to_value(&result).unwrap(), golden);
}

#[test]
fn profiles_pin_server_identity_and_cross_profile_annotations() {
    assert_eq!(Profile::ChatGpt.server_name(), "fractal-chatgpt");
    assert_eq!(Profile::ChatGpt.assistant_principal(), "assistant/chatgpt");
    assert_eq!(Profile::Mcp.server_name(), "fractal-mcp");
    assert_eq!(Profile::Mcp.assistant_principal(), "assistant/mcp");
    let actual = serde_json::to_value(tool_definitions(Profile::ChatGpt)).unwrap();
    let mcp = serde_json::to_value(tool_definitions(Profile::Mcp)).unwrap();
    for (old, new) in actual.as_array().unwrap().iter().zip(mcp.as_array().unwrap()) {
        assert!(old.get("outputSchema").is_none());
        assert_eq!(old["name"], new["name"]);
        assert_eq!(old["inputSchema"], new["inputSchema"]);
        assert_eq!(old["annotations"], new["annotations"]);
        assert!(!new["description"].as_str().unwrap().contains("ChatGPT"));
    }
}

#[test]
fn mcp_output_schemas_pin_envelopes_and_value_contracts() {
    let expected = [
        (ALERTS_LIST, Some("page"), vec!["kind","items","page"]),
        (ALERT_GET, None, vec!["id","episode","kind","title","detail","request"]),
        (ALERT_ANSWER, Some("action-result"), vec!["kind","action_id","status"]),
        (MISSIONS_LIST, Some("page"), vec!["kind","items","page"]),
        (AGENTS_LIST, Some("page"), vec!["kind","items","page"]),
        (AVAILABILITY_GET, Some("person-availability"), vec!["kind","availability","directive_note","directive_note_truncated"]),
        (CONVERSATIONS_LIST, Some("page"), vec!["kind","items","page"]),
        (CONVERSATION_DETAIL, Some("conversation-detail"), vec!["kind","items","page","agent_id","session_id","current_session_id"]),
        (CONVERSATION_TIMELINE, Some("conversation-timeline"), vec!["kind","items","page","agent_id","session_id","current_session_id"]),
        (CONVERSATION_SEARCH, Some("conversation-search"), vec!["kind","items","page"]),
        (CONVERSATION_READ, Some("assistant-conversation-content"), vec!["kind","agent_id","session_id","reference","revision","start","end","text","returned_bytes","truncated","next_range"]),
        (MESSAGE_SEND, Some("action-result"), vec!["kind","action_id","status"]),
        (SLO_LIST, Some("page"), vec!["kind","items","page"]),
        (SLO_HISTORY, Some("slo-history"), vec!["kind","id","since_ms","until_ms","samples","steps"]),
        (THREADS_LIST, None, vec!["items","next_cursor"]),
        (THREAD_TIMELINE, None, vec!["items","next_cursor"]),
        (THREAD_GET, None, vec!["id","agent_id","title","title_revision","revision","state"]),
        (THREAD_START_CONTEXT, Some("thread-start-context"), vec!["kind","source_id","episode","start_recipient"]),
        (THREAD_REQUEST_HISTORY, None, vec!["items","relations","source_episodes","boundary_items","source_support","next_cursor","complete"]),
    ];
    let tools = tool_definitions(Profile::Mcp);
    assert_eq!(tools.len(), expected.len());
    for (tool, (name, kind, required)) in tools.into_iter().zip(expected) {
        let tool = serde_json::to_value(tool).unwrap();
        assert_eq!(tool["name"], name);
        let output = &tool["outputSchema"];
        assert_eq!(output["type"], "object");
        assert_eq!(output["title"], format!("{name} result"));
        let branches = output["oneOf"].as_array().unwrap();
        assert_eq!(branches.len(), 2);
        assert_eq!(branches[0]["required"], json!(["api_version","request_id","snapshot","value"]));
        assert_eq!(branches[0]["properties"]["api_version"], json!({"const":"st3.client.v0"}));
        assert_eq!(branches[0]["properties"]["request_id"], json!({"type":"string"}));
        let value = &branches[0]["properties"]["value"];
        assert_eq!(value["type"], "object");
        assert_eq!(value["required"], json!(required));
        if let Some(kind) = kind { assert_eq!(value["properties"]["kind"], json!({"const":kind})); }
        assert_eq!(branches[1], json!({"type":"object","properties":{
            "code":{"enum":["unknown-tool","invalid-arguments","unavailable","invalid-daemon-response","incomplete","daemon-denied"]},
            "message":{"type":"string"},"http_status":{"type":"integer"},"daemon":{}
        },"required":["code"],"additionalProperties":false}));
        if value["properties"].get("page").is_some() {
            assert_eq!(value["properties"]["items"], json!({"type":"array","items":{"type":"object"}}));
            assert_eq!(value["properties"]["page"]["required"], json!(["limit","has_more","next_cursor"]));
        }
    }
}

#[test]
fn legacy_call_bytes_and_mcp_structured_text_mirrors_are_pinned() {
    for (value, error, text) in [
        (json!({"api_version":"st3.client.v0","request_id":"request/example",
            "snapshot":{"id":"snapshot/example","host_id":"host/example","store_index":1},
            "value":{"kind":"page","items":[],"page":{"limit":1,"has_more":false,"next_cursor":null}}}), false,
            r#"{"api_version":"st3.client.v0","request_id":"request/example","snapshot":{"host_id":"host/example","id":"snapshot/example","store_index":1},"value":{"items":[],"kind":"page","page":{"has_more":false,"limit":1,"next_cursor":null}}}"#),
        (json!({"code":"invalid-arguments","message":"Use the exact published tool schema."}), true,
            r#"{"code":"invalid-arguments","message":"Use the exact published tool schema."}"#),
        (json!({"code":"incomplete","http_status":413,"daemon":{"code":"response-budget-exceeded"}}), true,
            r#"{"code":"incomplete","daemon":{"code":"response-budget-exceeded"},"http_status":413}"#),
        (json!({"code":"daemon-denied","http_status":403,"daemon":{"code":"forbidden"}}), true,
            r#"{"code":"daemon-denied","daemon":{"code":"forbidden"},"http_status":403}"#),
        (json!({"code":"unavailable","message":"The paired Fractal daemon is unavailable."}), true,
            r#"{"code":"unavailable","message":"The paired Fractal daemon is unavailable."}"#),
        (json!({"code":"invalid-daemon-response"}), true, r#"{"code":"invalid-daemon-response"}"#),
        (json!({"code":"unknown-tool"}), true, r#"{"code":"unknown-tool"}"#),
    ] {
        let legacy = serde_json::to_value(tool_result(Profile::ChatGpt, value.clone(), error)).unwrap();
        // Key order inside the text follows serde_json's `preserve_order`, which only workspace
        // builds enable, so the literal is compared as parsed JSON.
        let actual_text = legacy["content"][0]["text"].as_str().unwrap().to_owned();
        assert_eq!(serde_json::from_str::<Value>(&actual_text).unwrap(), serde_json::from_str::<Value>(text).unwrap());
        // Pin the wire fields independently of rmcp's result constructors.
        let mut expected = json!({"resultType":"complete","content":[{"type":"text","text":actual_text}],"isError":error});
        assert_eq!(legacy, expected);
        assert!(legacy.get("structuredContent").is_none());
        let mcp = serde_json::to_value(tool_result(Profile::Mcp, value.clone(), error)).unwrap();
        expected["structuredContent"] = value.clone();
        assert_eq!(mcp, expected);
        assert_eq!(mcp["isError"], error);
        assert_eq!(mcp["structuredContent"], value);
    }
}

#[tokio::test]
async fn mcp_dispatches_tools_over_the_paired_gateway_routes() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("st3-client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let envelope = json!({"api_version":"st3.client.v0","request_id":"request/example",
        "snapshot":{"id":"snapshot/example","host_id":"host/example","store_index":1},
        "value":{"kind":"page","items":[],"page":{"limit":1,"has_more":false,"next_cursor":null}}});
    let response = envelope.clone();
    let (sent, mut received) = tokio::sync::mpsc::channel(1);
    let gateway = Router::new().fallback(
        move |method: axum::http::Method, uri: axum::http::Uri,
              headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let sent = sent.clone();
            let response = response.clone();
            async move {
                sent.send((method, uri, headers, body)).await.unwrap();
                axum::Json(response)
            }
        });
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    let adapter = Adapter { client:fractal_tls::client_builder().unix_socket(socket).build().unwrap(),
        bearer:"test-only-mcp-credential".into(), profile:Profile::Mcp };
    let cases = [
        (THREAD_GET,"thread-detail",json!({"agent_id":"agent/example","session_id":"session/example","thread_id":"thread/example","max_response_bytes":16384})),
        (THREADS_LIST,"threads",json!({"agent_id":"agent/example","session_id":"session/example","limit":1})),
        (THREAD_TIMELINE,"thread-timeline",json!({"agent_id":"agent/example","session_id":"session/example","thread_id":"thread/example","limit":1})),
        (THREAD_START_CONTEXT,"thread-start-context",json!({"agent_id":"agent/example","session_id":"session/example","source_id":"step-run/example","episode":"claim/example","max_response_bytes":16384})),
        (ALERTS_LIST,"attention-rich",json!({})),
        (ALERT_GET,"attention-content",json!({"alert_id":"alert/example"})),
        (ALERT_ANSWER,"propose",json!({"action_id":"action/example-answer","idempotency_key":"example-answer-key",
            "fence":{"snapshot_id":"snapshot/example"},"alert_id":"alert/example","episode":"claim/example","option":"yes","summary":"Approved"})),
        (MISSIONS_LIST,"missions-rich",json!({})),
        (AGENTS_LIST,"agents-rich",json!({"agent_id":"agent/example-reader"})),
        (AVAILABILITY_GET,"availability",json!({})),
        (CONVERSATIONS_LIST,"conversations",json!({})),
        (CONVERSATION_DETAIL,"conversation-detail",json!({"agent_id":"agent/example-reader"})),
        (CONVERSATION_TIMELINE,"conversation-timeline",json!({"agent_id":"agent/example-reader","session_id":"session/example"})),
        (CONVERSATION_SEARCH,"conversation-search",json!({"text":"example"})),
        (CONVERSATION_READ,"conversation-content",json!({"agent_id":"agent/example-reader","session_id":"session/example",
            "reference":"content/example","revision":"revision/example","start":0,"end":1})),
        (MESSAGE_SEND,"propose",json!({"action_id":"action/example-message","idempotency_key":"example-message-key",
            "fence":{"snapshot_id":"snapshot/example"},"to":"agent/example-recipient","title":"Example","content":"Exact example"})),
        (SLO_LIST,"slo",json!({})),
        (SLO_HISTORY,"slo-history",json!({"id":"cpu"})),
    ];
    for (name, route, args) in cases {
        let result = call(&adapter, name, &args).await.unwrap();
        assert_eq!(result, envelope);
        let published = serde_json::to_value(tool_result(Profile::Mcp, result, false)).unwrap();
        assert_eq!(published["structuredContent"], envelope);
        assert_eq!(published["content"][0]["text"], envelope.to_string());
        let (method, uri, headers, body) = received.recv().await.unwrap();
        assert_eq!(uri.path(), format!("/v1/client/assistant/{route}"));
        assert_eq!(headers["authorization"], "Bearer test-only-mcp-credential");
        if route == "propose" {
            assert_eq!(method, axum::http::Method::POST);
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["type"], if name == ALERT_ANSWER {"work.done"} else {"message.send"});
            assert_eq!(body["id"], args["action_id"]);
            assert_eq!(body["idempotency_key"], args["idempotency_key"]);
            assert_eq!(body["fence"], args["fence"]);
            assert!(body.get("principal").is_none());
        } else {
            assert_eq!(method, axum::http::Method::GET);
            assert!(body.is_empty());
            if name == THREAD_GET {
                // Query order is immaterial; retain exact encoded values and duplicate detection.
                let mut query = uri.query().unwrap().split('&').collect::<Vec<_>>();
                query.sort_unstable();
                assert_eq!(query, [
                    "agent_id=agent%2Fexample",
                    "max_response_bytes=16384",
                    "session_id=session%2Fexample",
                    "thread_id=thread%2Fexample",
                ]);
            }
        }
    }
    let chatgpt = Adapter { profile: Profile::ChatGpt, ..adapter.clone() };
    for (adapter, name, id, code) in [
        (&chatgpt, THREAD_GET, "thread/example", "unknown-tool"),
        (&adapter, "st_thread_get", "thread/example", "unknown-tool"),
        (&adapter, THREAD_GET, "thread/a/b", "invalid-arguments"),
    ] {
        assert_eq!(call(adapter, name, &json!({"thread_id":id})).await.unwrap_err()["code"], code);
    }
    assert_eq!(call(&chatgpt, THREAD_START_CONTEXT, &json!({
        "agent_id":"agent/example","session_id":"session/example","source_id":"step-run/example","episode":"claim/example"
    })).await.unwrap_err()["code"], "unknown-tool");
    for args in [
        json!({"agent_id":"agent/example","session_id":"session/example","source_id":"step-run/example"}),
        json!({"agent_id":"agent/example","session_id":"session/example","episode":"claim/example"}),
        json!({"agent_id":"agent/example","session_id":"session/example","source_id":"step-run/example","episode":"claim/example","thread_id":"thread/example"}),
    ] {
        assert_eq!(call(&adapter, THREAD_START_CONTEXT, &args).await.unwrap_err()["code"], "invalid-arguments");
    }
    assert!(received.try_recv().is_err());
    server.abort();
}

#[test]
fn mcp_thread_request_history_schema_requires_exact_selection_and_bounded_pagination() {
    let contract = schema(THREAD_REQUEST_HISTORY);
    assert_eq!(contract["required"], json!(["agent_id","session_id","thread_id"]));
    assert_eq!(contract["additionalProperties"], false);
    assert_eq!(contract["properties"]["thread_id"],
        json!({"type":"string","pattern":"^thread/[A-Za-z0-9_-]{1,128}$","maxLength":135}));
    assert_eq!(contract["properties"]["cursor"], json!({"type":"string"}));
    assert_eq!(contract["properties"]["limit"], json!({"type":"integer","minimum":1,"maximum":50}));
    let args = json!({"agent_id":"agent/example","session_id":"session/example","thread_id":"thread/example"});
    assert!(validate_arguments(THREAD_REQUEST_HISTORY, &args).is_ok());
    for key in ["agent_id", "session_id", "thread_id"] {
        let mut missing = args.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert_eq!(validate_arguments(THREAD_REQUEST_HISTORY, &missing).unwrap_err()["code"], "invalid-arguments");
    }
    for limit in [0, 51] {
        let mut invalid = args.clone();
        invalid["limit"] = json!(limit);
        assert_eq!(validate_arguments(THREAD_REQUEST_HISTORY, &invalid).unwrap_err()["code"], "invalid-arguments");
    }
    let mut invalid = args;
    invalid["thread_id"] = json!("thread/a/b");
    assert_eq!(validate_arguments(THREAD_REQUEST_HISTORY, &invalid).unwrap_err()["code"], "invalid-arguments");
    assert!(!tool_definitions(Profile::ChatGpt).iter().any(|tool| tool.name == THREAD_REQUEST_HISTORY));
    assert_eq!(canonical_tool_name("st_thread_request_history"), "st_thread_request_history");
}

#[tokio::test]
async fn mcp_thread_request_history_is_listed_and_forwards_page_and_opaque_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("fractal-client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let cursor = "opaque+/= %2F?&cursor";
    let envelope = json!({"api_version":"st3.client.v0","request_id":"request/history",
        "snapshot":{"id":"snapshot/history","host_id":"host/example","store_index":1},
        "value":{"items":[{"key":{"source_id":"work/example","episode":"episode/example"},
            "payload":{"availability":"unavailable","reason":"retained-definition-unavailable"},
            "state":{"availability":"available","status":"closed","answers":[]},"complete":false}],
            "relations":[{"predecessor":{"source_id":"work/old","episode":"episode/old"},
                "request":{"source_id":"work/example","episode":"episode/example"},"reason":"reopened"}],
            "source_episodes":[{"source_id":"work/example","episodes":[]}],
            "boundary_items":[],"source_support":null,"next_cursor":"opaque-next+/=","complete":false}});
    let response = envelope.clone();
    let (sent, mut received) = tokio::sync::mpsc::channel(1);
    let gateway = Router::new().route("/v1/client/assistant/thread-request-history", axum::routing::get(
        move |axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
              headers: axum::http::HeaderMap| {
            let sent = sent.clone();
            let response = response.clone();
            async move {
                sent.send((query, headers)).await.unwrap();
                axum::Json(response)
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    let adapter = Adapter { client:reqwest::Client::builder().unix_socket(socket).build().unwrap(),
        bearer:"test-only-history-credential".into(), profile:Profile::Mcp };
    let router = http_router(adapter.clone());
    let request = |method, params| Request::builder().method("POST").uri("/mcp")
        .header("host", "localhost").header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", "2025-03-26")
        .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())).unwrap();
    let listed = router.clone().oneshot(request("tools/list", json!({}))).await.unwrap();
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = serde_json::from_slice(&to_bytes(listed.into_body(), 131072).await.unwrap()).unwrap();
    let tool = listed["result"]["tools"].as_array().unwrap().iter()
        .find(|tool| tool["name"] == THREAD_REQUEST_HISTORY).unwrap();
    assert_eq!(tool["inputSchema"], schema(THREAD_REQUEST_HISTORY));
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["annotations"]["destructiveHint"], false);
    let args = json!({"agent_id":"agent/example","session_id":"session/example","thread_id":"thread/example",
        "cursor":cursor,"limit":2,"max_response_bytes":16384});
    let called = router.oneshot(request("tools/call",
        json!({"name":THREAD_REQUEST_HISTORY,"arguments":args}))).await.unwrap();
    assert_eq!(called.status(), StatusCode::OK);
    let called: Value = serde_json::from_slice(&to_bytes(called.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(called["result"]["isError"], false);
    assert_eq!(called["result"]["structuredContent"], envelope);
    assert_eq!(serde_json::from_str::<Value>(called["result"]["content"][0]["text"].as_str().unwrap()).unwrap(), envelope);
    let (query, headers) = received.recv().await.unwrap();
    assert_eq!(query.len(), args.as_object().unwrap().len());
    for (key, value) in args.as_object().unwrap() {
        assert_eq!(query[key], value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string()));
    }
    assert_eq!(query["cursor"], cursor);
    assert_eq!(headers["authorization"], "Bearer test-only-history-credential");
    let chatgpt = Adapter { profile:Profile::ChatGpt, ..adapter };
    assert_eq!(call(&chatgpt, THREAD_REQUEST_HISTORY, &args).await.unwrap_err()["code"], "unknown-tool");
    assert!(received.try_recv().is_err());
    server.abort();
}

#[test]
fn mcp_uses_the_same_bounded_raw_token_file_and_gateway_socket_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let credential = dir.path().join("credential");
    std::fs::write(&credential, "test-only-mcp-token\n").unwrap();
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600)).unwrap();
    let adapter = Adapter::with_profile(&dir.path().join("fractal-client.sock"), &credential, Profile::Mcp).unwrap();
    assert_eq!(adapter.profile, Profile::Mcp);
    assert_eq!(adapter.bearer, "test-only-mcp-token");
    assert!(Adapter::with_profile(&dir.path().join("st3.sock"), &credential, Profile::Mcp).is_err());
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Adapter::with_profile(&dir.path().join("fractal-client.sock"), &credential, Profile::Mcp).is_err());
}

#[tokio::test]
async fn both_profiles_preserve_gateway_write_denials_without_claiming_authority() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("st3-client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    // Scope authorization belongs to the daemon, not the adapter. This gateway
    // response exercises pass-through, not issuance or real grant admission.
    let denial = json!({"code":"forbidden","message":"missing required scope"});
    let response = denial.clone();
    let (sent, mut received) = tokio::sync::mpsc::channel(1);
    let gateway = Router::new().route("/v1/client/assistant/propose", axum::routing::post(
        move |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| {
            let sent = sent.clone();
            let response = response.clone();
            async move {
                sent.send((headers, body)).await.unwrap();
                (StatusCode::FORBIDDEN, axum::Json(response))
            }
        },
    ));
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    for profile in [Profile::ChatGpt, Profile::Mcp] {
        let adapter = Adapter { client: fractal_tls::client_builder().unix_socket(socket.as_path()).build().unwrap(),
            bearer: "test-only-read-credential".into(), profile };
        for name in [ALERT_ANSWER, MESSAGE_SEND] {
            let arguments = write_arguments(name);
            let error = call(&adapter, name, &arguments).await.unwrap_err();
            assert_eq!(error, json!({"code":"daemon-denied","http_status":403,"daemon":denial}));
            let published = serde_json::to_value(tool_result(profile, error.clone(), true)).unwrap();
            assert_eq!(published["isError"], true);
            assert_eq!(published["content"][0]["text"], error.to_string());
            if profile == Profile::Mcp { assert_eq!(published["structuredContent"], error); }
            else { assert!(published.get("structuredContent").is_none()); }
            let (headers, body) = received.recv().await.unwrap();
            assert_eq!(headers["authorization"], "Bearer test-only-read-credential");
            assert!(body.get("principal").is_none());
            assert!(body.get("scopes").is_none());
        }
    }
    server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_telemetry_has_no_chatgpt_wording() {
    let logs = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt().without_time().with_ansi(false)
        .with_writer(logs.clone()).finish();
    let _capture = tracing::subscriber::set_default(subscriber);
    let mut adapter = disconnected_adapter();
    adapter.profile = Profile::Mcp;
    assert_eq!(adapter.get_info().server_info.name, "fractal-mcp");
    assert_eq!(call(&adapter, "unknown", &json!({})).await.unwrap_err()["code"], "unknown-tool");
    let text = logs.text();
    assert!(text.contains("MCP tool call finished"), "{text}");
    assert!(!text.contains("ChatGPT"), "{text}");
}

#[test]
fn availability_tool_tells_assistants_when_to_park_and_pins_the_closed_value() {
    let tool = serde_json::to_value(tool_definitions(Profile::Mcp).into_iter()
        .find(|tool| tool.name == AVAILABILITY_GET).unwrap()).unwrap();
    let description = tool["description"].as_str().unwrap();
    for phrase in ["away", "interruptions is none", "park blocking asks", "hold-routine", "directive_note", "unreported",
        "directive_note_truncated", "max_response_bytes (up to 16384)"] {
        assert!(description.contains(phrase), "{phrase}: {description}");
    }
    assert_eq!(tool["inputSchema"]["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["max_response_bytes"]);
    let value = &tool["outputSchema"]["oneOf"][0]["properties"]["value"];
    let availability = &value["properties"]["availability"];
    assert_eq!(availability["properties"]["status"], json!({"enum":["available","away"]}));
    assert_eq!(availability["properties"]["status_source"], json!({"enum":["override","presence","unreported"]}));
    assert_eq!(availability["properties"]["presence"], json!({"type":"null"}), "assistants never see raw presence");
    assert_eq!(availability["properties"]["presence_observed_at"], json!({"type":"null"}));
    assert_eq!(availability["properties"]["interruptions"], json!({"enum":["all","urgent","none"]}));
    assert_eq!(availability["properties"]["deadline_clock"], json!({"enum":["run","hold-routine","hold-all"]}));
    assert_eq!(availability["required"].as_array().unwrap().len(), 11);
    assert_eq!(value["properties"]["directive_note"]["type"], json!(["object","null"]));
    assert_eq!(value["properties"]["directive_note_truncated"], json!({"type":"boolean"}));
}

#[tokio::test]
async fn mcp_reads_a_fixture_slo_list_and_history_through_the_assistant_projection() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("fractal-client.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let snapshot = json!({"id":"snapshot/example","host_id":"host/example","store_index":7});
    let page = |items: Value, next_cursor: Value| json!({"api_version":"st3.client.v0",
        "request_id":"request/example","snapshot":snapshot,
        "value":{"kind":"page","collection":"assistant.slo","items":items,
            "page":{"limit":50,"has_more":!next_cursor.is_null(),"next_cursor":next_cursor}}});
    let first = page(json!([
        {"id":"merge-latency/p95","kind":"objective","about":"Pull requests from ready to merged",
         "target":"p95 <= 4h","current":"p95 2h 10m over 31 merges","window":"7d",
         "remaining_percent":61.5,"status":"met","tone":"green","measured_at_unix_ms":1_762_905_000_000_u64}
    ]), json!("cursor/slo-2"));
    let second = page(json!([
        {"id":"codex/b122122b509719b7/weekly","kind":"budget","account":"codex/b122122b509719b7",
         "about":"Codex weekly allowance","target":"100% per week","current":"72% used","window":"weekly",
         "remaining_percent":28.0,"status":"at-risk","tone":"yellow","resets_at_unix_ms":1_763_000_000_000_u64,
         "forecast_used_percent":96.0,"forecast_basis_minutes":360}
    ]), Value::Null);
    let history = json!({"api_version":"st3.client.v0","request_id":"request/example","snapshot":snapshot,
        "value":{"kind":"slo-history","id":"merge-latency/p95","since_ms":1_762_819_200_000_u64,
            "until_ms":1_762_905_600_000_u64,"samples":3,"steps":[70.0,null,61.5]}});
    let (pages, history_body) = ((first.clone(), second.clone()), history.clone());
    let (sent, mut received) = tokio::sync::mpsc::channel(2);
    let gateway = Router::new()
        .route("/v1/client/assistant/slo", get(move |uri: axum::http::Uri| {
            let (sent, (first, second)) = (sent.clone(), pages.clone());
            async move {
                sent.send(uri.to_string()).await.unwrap();
                axum::Json(if uri.query().is_some_and(|query| query.contains("cursor=")) { second } else { first })
            }
        }))
        .route("/v1/client/assistant/slo-history", get(move |uri: axum::http::Uri| {
            let body = history_body.clone();
            async move { assert_eq!(uri.query(), Some("id=merge-latency%2Fp95&steps=3")); axum::Json(body) }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, gateway).await.unwrap() });
    let adapter = Adapter { client: fractal_tls::client_builder().unix_socket(socket).build().unwrap(),
        bearer: "test-only-mcp-credential".into(), profile: Profile::Mcp };

    // A default call reads the first page; its cursor continues until next_cursor is null.
    let mut args = json!({});
    let mut rows = Vec::new();
    let mut results = Vec::new();
    loop {
        let result = call(&adapter, SLO_LIST, &args).await.unwrap();
        let published = serde_json::to_value(tool_result(Profile::Mcp, result.clone(), false)).unwrap();
        assert_eq!(published["structuredContent"], result);
        rows.extend(result["value"]["items"].as_array().unwrap().iter().cloned());
        let next = result["value"]["page"]["next_cursor"].clone();
        results.push(result);
        let Some(cursor) = next.as_str() else { break };
        args = json!({"cursor":cursor});
    }
    assert_eq!(results, [first, second]);
    assert_eq!(received.recv().await.unwrap(), "/v1/client/assistant/slo");
    assert_eq!(received.recv().await.unwrap(), "/v1/client/assistant/slo?cursor=cursor%2Fslo-2");
    assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(),
        ["merge-latency/p95", "codex/b122122b509719b7/weekly"]);

    let result = call(&adapter, SLO_HISTORY, &json!({"id":"merge-latency/p95","steps":3})).await.unwrap();
    assert_eq!(result, history);
    assert_eq!(result["value"]["steps"], json!([70.0, null, 61.5]));
    server.abort();
}

