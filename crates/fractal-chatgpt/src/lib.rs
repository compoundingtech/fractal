//! Closed-tool MCP adapter for the paired client gateway.
//! HTTP and stdio share the same handler and input contracts; neither exposes daemon control.
use axum::{Router, http::StatusCode, routing::get};
use rmcp::{ServerHandler, RoleServer, ErrorData, model::*, service::RequestContext};
use rmcp::transport::streamable_http_server::{StreamableHttpService, StreamableHttpServerConfig, session::local::LocalSessionManager};
use serde_json::{Value, json};
use std::{io::{self, Read}, path::Path, os::unix::fs::{OpenOptionsExt, MetadataExt}};

pub mod cli;

/// Wire-compatible adapter profiles. Authority always comes from the paired
/// credential's daemon grant, never from this local presentation setting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Profile {
    server_name: &'static str,
    assistant_principal: &'static str,
    tool_descriptions: &'static [(&'static str, &'static str)],
    structured_output: bool,
}
impl Profile {
    // Keep profile selection spelled consistently with the original variants.
    #[allow(non_upper_case_globals)]
    pub const ChatGpt: Self = Self {
        server_name: "fractal-chatgpt",
        assistant_principal: "assistant/chatgpt",
        tool_descriptions: &[],
        structured_output: false,
    };
    #[allow(non_upper_case_globals)]
    pub const Mcp: Self = Self {
        server_name: "fractal-mcp",
        assistant_principal: "assistant/mcp",
        tool_descriptions: &[
            (MESSAGE_SEND, "Send one exact message to an existing agent under write.assistant.messages and the paired assistant/mcp grant. Obtain human confirmation before calling. Person recipients are refused."),
            (ALERT_ANSWER, "Execute one typed person-ask answer under write.assistant.answers and the paired assistant/mcp grant using the alert's current episode and fence. Obtain human confirmation before calling."),
        ],
        structured_output: true,
    };
    pub const fn server_name(self) -> &'static str { self.server_name }
    pub const fn assistant_principal(self) -> &'static str { self.assistant_principal }
    const fn structured_output(self) -> bool { self.structured_output }
    fn description(self, name: &str, legacy: &'static str) -> &'static str {
        self.tool_descriptions.iter().find(|(tool, _)| *tool == name)
            .map_or(legacy, |(_, description)| *description)
    }
}

#[derive(Clone)]
pub struct Adapter { client: reqwest::Client, bearer: String, profile: Profile }
impl Adapter {
    pub fn new(socket: &Path, credential_file: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_profile(socket, credential_file, Profile::ChatGpt)
    }
    pub fn with_profile(socket: &Path, credential_file: &Path, profile: Profile) -> Result<Self, Box<dyn std::error::Error>> {
        let permitted = socket.file_name().and_then(|name| name.to_str()) == Some("fractal-client.sock");
        // LIVE-MIGRATION BRIDGE arn:lmig:smalltalk:2026-11-01-socket-names-fractal — DELETE at contraction
        let permitted = permitted || socket.file_name().and_then(|name| name.to_str()) == Some("st3-client.sock");
        // LIVE-MIGRATION END arn:lmig:smalltalk:2026-11-01-socket-names-fractal
        if !permitted {
            return Err("only the paired gateway fractal-client.sock is permitted".into());
        }
        let bearer = read_credential(credential_file)?;
        let client = fractal_tls::client_builder().unix_socket(socket).build()?;
        Ok(Self { client, bearer, profile })
    }
}

/// Read an owner-only regular file without following a final-component symlink.
/// Check the opened descriptor, not path metadata, and bound reads even if the file grows.
fn read_credential(path: &Path) -> io::Result<String> {
    const MAX_BYTES: u64 = 4096;
    let file = std::fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC).open(path)?;
    let metadata = file.metadata()?;
    // SAFETY: geteuid takes no arguments and has no memory-safety preconditions.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_file() || metadata.uid() != uid || metadata.mode() & 0o077 != 0 || metadata.len() > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,
            "credential must be an owner-only regular file of at most 4096 bytes"));
    }
    let mut source = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut source)?;
    let bearer = source.trim();
    if source.len() > MAX_BYTES as usize || bearer.is_empty()
        || !bearer.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "credential must contain one nonempty ASCII bearer token"));
    }
    Ok(bearer.to_owned())
}

// Canonical MCP names: discovery, schemas and dispatch all use these constants.
pub const ALERTS_LIST: &str = "fractal_alerts_list";
pub const ALERT_GET: &str = "fractal_alert_get";
pub const ALERT_ANSWER: &str = "fractal_alert_answer";
pub const MISSIONS_LIST: &str = "fractal_missions_list";
pub const AGENTS_LIST: &str = "fractal_agents_list";
pub const AVAILABILITY_GET: &str = "fractal_availability_get";
pub const CONVERSATIONS_LIST: &str = "fractal_conversations_list";
pub const CONVERSATION_DETAIL: &str = "fractal_conversation_detail";
pub const CONVERSATION_TIMELINE: &str = "fractal_conversation_timeline";
pub const CONVERSATION_SEARCH: &str = "fractal_conversation_search";
pub const CONVERSATION_READ: &str = "fractal_conversation_read";
pub const THREADS_LIST: &str = "fractal_threads_list";
pub const THREAD_TIMELINE: &str = "fractal_thread_timeline";
pub const THREAD_GET: &str = "fractal_thread_get";
pub const THREAD_START_CONTEXT: &str = "fractal_thread_start_context";
pub const THREAD_REQUEST_HISTORY: &str = "fractal_thread_request_history";
pub const MESSAGE_SEND: &str = "fractal_message_send";
pub const SLO_LIST: &str = "fractal_slo_list";
pub const SLO_HISTORY: &str = "fractal_slo_history";

// Deprecated for the 0.1.0 adapter release; remove in fractal-chatgpt 0.2.0.
// Johannes's ChatGPT connector caches tools/list. Keep old calls working without
// advertising duplicate tools to refreshed connectors. No allocation on either path.
fn canonical_tool_name(name: &str) -> &str {
    let Some(rest) = name.strip_prefix("st_") else { return name };
    TOOLS.iter().filter(|(canonical, _, _)| !matches!(*canonical, THREADS_LIST | THREAD_GET | THREAD_TIMELINE | THREAD_START_CONTEXT | THREAD_REQUEST_HISTORY)).find_map(|(canonical, _, _)|
        (canonical.strip_prefix("fractal_") == Some(rest)).then_some(*canonical))
        .unwrap_or(name)
}

const TOOLS: &[(&str, &str, bool)] = &[
    (ALERTS_LIST, "List bounded owner alerts with actionable question/options, episode, target and evidence when present. Set agent_id to an exact canonical agent ID to select its published alerts. An empty page does not mean no work. Use fractal_alert_get only when further exact detail is needed.", true),
    (ALERT_GET, "Read one exact owner alert, including its episode and named answer options.", true),
    (ALERT_ANSWER, "Execute one typed person-ask answer under write.assistant.answers using the alert's current episode and fence.", false),
    (MISSIONS_LIST, "List mission metadata.", true),
    (AGENTS_LIST, "List agent metadata. For a known canonical agent ID, set agent_id to avoid paging through the fleet. This does not read priorities or conversation content.", true),
    (AVAILABILITY_GET, "Read the grant person's own availability and current directive note. availability.status is the effective status (available or away; status_source says whether a manual override, valid until status_until, or device presence set it, or is unreported when no device has reported within 24 hours, which means available); raw device presence is never shown to assistants, so presence and presence_observed_at are always null; interruptions is all, urgent or none; deadline_clock is run, hold-routine or hold-all and says whether ask deadlines are paused. directive_note is the person's current standing instruction, or null. Its text is cut on a character boundary to fit max_response_bytes and directive_note_truncated is then true; read again with a larger max_response_bytes (up to 16384) for the whole note. The availability fields are never cut. While the person is away or interruptions is none, park blocking asks instead of interrupting them.", true),
    (CONVERSATIONS_LIST, "Discover source-bounded conversation metadata and read handles without conversation content. Each value.items entry supplies agent_id and session_id for fractal_conversation_timeline and a read object containing all fractal_conversation_read arguments (null when the bounded current timeline page has no readable text handle; use timeline to continue). Pass read unchanged to fractal_conversation_read; use value.page.next_cursor to page this list. Pages fit max_response_bytes; an item that cannot fit alone is named in the error.", true),
    (CONVERSATION_DETAIL, "Read one agent's current conversation with bounded chat excerpts and revision-pinned read handles. Use agent_id from fractal_conversations_list; pass each non-null timeline item's read object unchanged to fractal_conversation_read. Content may be sensitive.", true),
    (CONVERSATION_TIMELINE, "Page bounded chat excerpts and revision-pinned read handles. Copy agent_id and session_id from fractal_conversations_list to select the discovered session; omit session_id only to select the current session. Pass each non-null value.items[].read object unchanged to fractal_conversation_read, and use value.page.next_cursor only to continue this timeline. Content may be sensitive.", true),
    (CONVERSATION_SEARCH, "Search bounded plain conversation text snippets. Content may be sensitive.", true),
    (CONVERSATION_READ, "Read one bounded revision-pinned conversation content range. Pass a non-null value.items[].read object from fractal_conversations_list or fractal_conversation_timeline unchanged; conversation detail also supplies timeline read handles. Each read object contains agent_id, session_id, reference, revision, start and end. Never invent handles or substitute a pagination cursor for a content reference. Content may contain sensitive material.", true),
    (MESSAGE_SEND, "Send one exact message to any existing agent, authorized by write.assistant.messages and the ChatGPT confirmation card. Person recipients are refused.", false),
    (SLO_LIST, "List every Fractal objective and budget row the daemon reports. An objective row (kind objective) states a service-level target, its current measurement, the window it is measured over, and remaining_percent: how much of its error budget is left. A budget row (kind budget, with an account) states an allowance, current use, the window until it resets, and how much remains, with a forecast when one is known. status and tone say whether the row is met and how urgent it is. Rows arrive in pages that fit max_response_bytes; while value.page.next_cursor is non-null, call again with that cursor to read the next rows.", true),
    (SLO_HISTORY, "Chart what was left (remaining_percent) of one objective or budget row across a period. Copy id exactly from fractal_slo_list. since_ms and until_ms are Unix milliseconds (default: the last 24 hours, at most 7 days); steps (1 to 1000, default 120) is how many equal steps to answer in; each step holds its lowest reading and is null when nothing was read.", true),
    (THREADS_LIST, "List threads for one exact conversation. Use the agent and current session returned by conversation discovery, and next_cursor from the previous page.", true),
    (THREAD_TIMELINE, "Page messages and accepted rename, close and reopen events for one exact thread, newest first. Messages can include thread_quote_id. Use next_cursor for older events. If a message has next_content_cursor, call this tool with that value as cursor, the same agent, session and thread, and no limit to fetch the remaining text.", true),
    (THREAD_GET, "Read the title and lifecycle state of one known thread under the existing conversation read grant. Use its exact thread ID. Content may be sensitive.", true),
    (THREAD_START_CONTEXT, "Read metadata-only first-Start recipient proof for an exact already-known source_id and episode. Select the recipient's exact current agent_id and session_id from conversation discovery. This preview does not authorize a send or expose source prose.", true),
    (THREAD_REQUEST_HISTORY, "Read retained request history for one exact thread under the existing conversation read grant. Use the agent and current session from conversation discovery. Copy next_cursor unchanged to fetch the next page. History is not current work or unread state; content may be sensitive.", true),
];

// Discovery and local admission share these rules; ASCII keys also satisfy daemon byte bounds.
const ACTION_ID_PREFIX: &str = "action/";
const IDEMPOTENCY_KEY_MIN_LENGTH: usize = 16;
const IDEMPOTENCY_KEY_MAX_LENGTH: usize = 256;
const IDEMPOTENCY_KEY_CHAR_RANGE: std::ops::RangeInclusive<u8> = b' '..=b'~';

fn idempotency_key_pattern() -> String {
    format!("^[{}-{}]{{{IDEMPOTENCY_KEY_MIN_LENGTH},{IDEMPOTENCY_KEY_MAX_LENGTH}}}$",
        char::from(*IDEMPOTENCY_KEY_CHAR_RANGE.start()), char::from(*IDEMPOTENCY_KEY_CHAR_RANGE.end()))
}

fn action_id_schema() -> Value {
    json!({"type":"string","pattern":format!("^{ACTION_ID_PREFIX}"),
        "description":"Unique per intended action, e.g. action/<short-slug>; reuse the same value on a retry"})
}
fn idempotency_key_schema() -> Value {
    json!({"type":"string","pattern":idempotency_key_pattern(),
        "description":format!("{IDEMPOTENCY_KEY_MIN_LENGTH}-{IDEMPOTENCY_KEY_MAX_LENGTH} printable ASCII chars only (stricter than daemon byte-length bounds); reuse the exact value on retries of the same action")})
}
fn fence_schema() -> Value {
    json!({"type":"object","description":"Use the snapshot returned by the preceding read. Copy subject revisions from that snapshot to fence writes against changed resources.",
        "properties":{
            "snapshot_id":{"type":"string","description":"The snapshot id from the immediately preceding read result."},
            "subject_revisions":{"type":"object","description":"Resource subject identifiers mapped to their opaque revision strings; omitted means no subject-specific revisions.","additionalProperties":{"type":"string"}}
        },"required":["snapshot_id"],"additionalProperties":false})
}
fn schema(name: &str) -> Value {
    let props = match name {
        ALERT_ANSWER => json!({"action_id":action_id_schema(),"idempotency_key":idempotency_key_schema(),"fence":fence_schema(),"alert_id":{"type":"string"},"episode":{"type":"string"},"option":{"type":"string"},"summary":{"type":"string"}}),
        MESSAGE_SEND => json!({"action_id":action_id_schema(),"idempotency_key":idempotency_key_schema(),"fence":fence_schema(),"to":{"type":"string"},"title":{"type":"string"},"content":{"type":"string"}}),
        AVAILABILITY_GET => json!({"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        ALERT_GET => json!({"alert_id":{"type":"string"},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        THREADS_LIST | THREAD_GET | THREAD_TIMELINE | THREAD_START_CONTEXT | THREAD_REQUEST_HISTORY => {
            let mut props = json!({
                "agent_id":{"type":"string","description":"Exact agent ID from the conversation."},
                "session_id":{"type":"string","description":"Exact current session ID from the same conversation."},
                "max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}
            });
            if name == THREAD_START_CONTEXT {
                props["source_id"] = json!({"type":"string"});
                props["episode"] = json!({"type":"string"});
            } else if name != THREADS_LIST {
                props["thread_id"] = json!({"type":"string","pattern":"^thread/[A-Za-z0-9_-]{1,128}$","maxLength":135});
            }
            if matches!(name, THREADS_LIST | THREAD_TIMELINE | THREAD_REQUEST_HISTORY) {
                props["cursor"] = json!({"type":"string"});
                props["limit"] = json!({"type":"integer","minimum":1,"maximum":50});
            }
            props
        },
        CONVERSATION_DETAIL => json!({"agent_id":{"type":"string"},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        CONVERSATION_TIMELINE => json!({"agent_id":{"type":"string","description":"Copy value.items[].agent_id from fractal_conversations_list."},"session_id":{"type":"string","description":"Copy the same conversation item's session_id to pin the discovered session; omitted selects the current session."},"cursor":{"type":"string","description":"Copy value.page.next_cursor from the preceding timeline page; omit for the first page."},"limit":{"type":"integer","minimum":1},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        CONVERSATION_SEARCH => json!({"text":{"type":"string"},"agent_id":{"type":"string"},"cursor":{"type":"string"},"limit":{"type":"integer","minimum":1},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        CONVERSATION_READ => json!({"agent_id":{"type":"string","description":"Copy read.agent_id from a discovered conversation or timeline item."},"session_id":{"type":"string","description":"Copy read.session_id from the same handle; do not infer from agent_id."},"reference":{"type":"string","description":"Copy read.reference, an opaque content reference, not a pagination cursor."},"revision":{"type":"string","description":"Copy read.revision paired with this content reference to pin the source version."},"start":{"type":"integer","minimum":0,"description":"Copy read.start, the inclusive range start."},"end":{"type":"integer","minimum":0,"description":"Copy read.end, the exclusive range end."},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        ALERTS_LIST => json!({"agent_id":{"type":"string","pattern":"^agent/[A-Za-z0-9/._:@+=~-]+$","maxLength":256,"description":"Exact canonical agent ID, not an alias or display name."},"limit":{"type":"integer","minimum":1},"cursor":{"type":"string"},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        AGENTS_LIST => json!({"agent_id":{"type":"string","pattern":"^agent/[A-Za-z0-9/._:@+=~-]+$","maxLength":256,"description":"Exact canonical agent ID, not an alias or display name."},"limit":{"type":"integer","minimum":1},"cursor":{"type":"string"},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        SLO_HISTORY => json!({"id":{"type":"string","pattern":"^[A-Za-z0-9/._:@+=~-]+$","maxLength":256,"description":"Exact objective or budget id from fractal_slo_list."},"since_ms":{"type":"integer","minimum":0,"description":"Period start in Unix milliseconds; defaults to 24 hours before until_ms."},"until_ms":{"type":"integer","minimum":0,"description":"Period end in Unix milliseconds; defaults to now."},"steps":{"type":"integer","minimum":1,"maximum":1000,"description":"Equal steps to answer in; defaults to 120."},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
        _ => json!({"limit":{"type":"integer","minimum":1},"cursor":{"type":"string"},"max_response_bytes":{"type":"integer","minimum":1,"maximum":16384}}),
    };
    let required = match name {
        ALERT_ANSWER => vec!["action_id","idempotency_key","fence","alert_id","episode","option","summary"],
        MESSAGE_SEND => vec!["action_id","idempotency_key","fence","to","title","content"],
        ALERT_GET => vec!["alert_id"],
        THREADS_LIST => vec!["agent_id","session_id"],
        THREAD_GET | THREAD_TIMELINE | THREAD_REQUEST_HISTORY => vec!["agent_id","session_id","thread_id"],
        THREAD_START_CONTEXT => vec!["agent_id","session_id","source_id","episode"],
        CONVERSATION_DETAIL | CONVERSATION_TIMELINE => vec!["agent_id"],
        CONVERSATION_SEARCH => vec!["text"],
        CONVERSATION_READ => vec!["agent_id","session_id","reference","revision","start","end"],
        SLO_HISTORY => vec!["id"],
        _ => vec![],
    };
    json!({"type":"object","properties":props,"required":required,"additionalProperties":false})
}

/// Validate the structural JSON Schema vocabulary used by the published contracts.
/// Action string constraints are checked by validate_arguments with rule-specific errors.
fn matches_schema(value: &Value, contract: &Value) -> bool {
    match contract["type"].as_str() {
        Some("string") => value.is_string(),
        Some("integer") => value.as_u64().is_some_and(|number| {
            contract["minimum"].as_u64().is_none_or(|minimum| number >= minimum)
                && contract["maximum"].as_u64().is_none_or(|maximum| number <= maximum)
        }),
        Some("object") => value.as_object().is_some_and(|object| {
            let required_present = contract["required"].as_array().is_none_or(|required| {
                required.iter().all(|key| key.as_str().is_some_and(|key| object.contains_key(key)))
            });
            required_present && object.iter().all(|(key, value)| {
                if let Some(property) = contract["properties"].get(key) {
                    matches_schema(value, property)
                } else {
                    match &contract["additionalProperties"] {
                        Value::Bool(false) => false,
                        Value::Object(_) => matches_schema(value, &contract["additionalProperties"]),
                        _ => false,
                    }
                }
            })
        }),
        _ => false,
    }
}
fn validate_arguments(name: &str, args: &Value) -> Result<(), Value> {
    if !TOOLS.iter().any(|(tool, _, _)| *tool == name) {
        return Err(json!({"code":"unknown-tool"}));
    }
    if !matches_schema(args, &schema(name)) {
        return Err(json!({"code":"invalid-arguments","message":"Use the exact published tool schema."}));
    }
    if matches!(name, ALERTS_LIST | AGENTS_LIST)
        && let Some(id) = args.get("agent_id").and_then(Value::as_str)
        && (!(7..=256).contains(&id.len()) || !id.starts_with("agent/")
            || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"/._:-@+=~".contains(&byte))) {
        return Err(json!({"code":"invalid-arguments","message":"agent_id must be an exact canonical agent identifier, not an alias."}));
    }
    if matches!(name, THREAD_GET | THREAD_TIMELINE | THREAD_REQUEST_HISTORY) {
        let id = args["thread_id"].as_str().expect("validated thread ID string");
        let valid = id.strip_prefix("thread/").is_some_and(|suffix| {
            (1..=128).contains(&suffix.len())
                && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        });
        if !valid {
            return Err(json!({"code":"invalid-arguments","message":"thread_id must be an exact canonical thread identifier."}));
        }
    }
    if matches!(name, ALERT_ANSWER | MESSAGE_SEND) {
        let action_id = args["action_id"].as_str().expect("validated action ID string");
        if !action_id.starts_with(ACTION_ID_PREFIX) {
            return Err(json!({"code":"invalid-arguments",
                "message":format!("action_id must match ^{ACTION_ID_PREFIX} (start with {ACTION_ID_PREFIX}).")}));
        }
        let key = args["idempotency_key"].as_str().expect("validated idempotency key string");
        if !(IDEMPOTENCY_KEY_MIN_LENGTH..=IDEMPOTENCY_KEY_MAX_LENGTH).contains(&key.len())
            || !key.bytes().all(|byte| IDEMPOTENCY_KEY_CHAR_RANGE.contains(&byte)) {
            return Err(json!({"code":"invalid-arguments",
                "message":format!("idempotency_key must match {}: {IDEMPOTENCY_KEY_MIN_LENGTH}-{IDEMPOTENCY_KEY_MAX_LENGTH} printable ASCII chars only.", idempotency_key_pattern())}));
        }
    }
    Ok(())
}
fn tool_definitions(profile: Profile) -> Vec<Tool> {
    TOOLS.iter().filter(|(name, _, _)| !matches!(*name, THREADS_LIST | THREAD_GET | THREAD_TIMELINE | THREAD_START_CONTEXT | THREAD_REQUEST_HISTORY) || profile == Profile::Mcp).map(|(name,description,read)| {
        let mut definition = json!({
            "name":name,"description":profile.description(name, description),"inputSchema":schema(name),
            "annotations":{"readOnlyHint":read,"destructiveHint":*name==ALERT_ANSWER,"idempotentHint":true,"openWorldHint":*name==MESSAGE_SEND}
        });
        if profile.structured_output() { definition["outputSchema"] = output_schema(name); }
        serde_json::from_value(definition).expect("static tool definition")
    }).collect()
}

/// Describe the gateway envelope, retaining its provenance rather than wrapping it
/// in a second success envelope. Item records remain extensible daemon contracts.
fn output_schema(name: &str) -> Value {
    let page = json!({"type":"object","properties":{
        "limit":{"type":["integer","null"]},"has_more":{"type":"boolean"},
        "next_cursor":{"type":["string","null"]},"cursor_expires_at":{"type":["string","null"]}
    },"required":["limit","has_more","next_cursor"]});
    let value = match name {
        ALERT_GET => json!({"type":"object","properties":{
            "id":{"type":["string","null"]},"episode":{"type":["string","null"]},
            "kind":{"type":["string","null"]},"title":{},"detail":{},"request":{}
        },"required":["id","episode","kind","title","detail","request"]}),
        ALERT_ANSWER | MESSAGE_SEND => json!({"type":"object","properties":{
            "kind":{"const":"action-result"},"action_id":{"type":"string"},
            "operation_id":{"type":"string"},"status":{"type":"string"},
            "affected_ids":{"type":"array","items":{"type":"string"}},"snapshot_id":{"type":"string"}
        },"required":["kind","action_id","status"]}),
        AVAILABILITY_GET => {
            let at = json!({"type":["string","null"],"format":"date-time"});
            json!({"type":"object","properties":{
                "kind":{"const":"person-availability"},
                "availability":{"type":"object","properties":{
                    "person":{"type":"string","pattern":"^person/[^/\\s]+$"},
                    "status":{"enum":["available","away"]},"status_source":{"enum":["override","presence","unreported"]},
                    "status_until":at,"presence":{"type":"null"},
                    "presence_observed_at":{"type":"null"},"interruptions":{"enum":["all","urgent","none"]},
                    "interruptions_until":at,"deadline_clock":{"enum":["run","hold-routine","hold-all"]},
                    "deadline_clock_since":at,"deadline_clock_until":at
                },"required":["person","status","status_source","status_until","presence","presence_observed_at",
                    "interruptions","interruptions_until","deadline_clock","deadline_clock_since","deadline_clock_until"]},
                "directive_note":{"type":["object","null"],"properties":{
                    "person":{"type":"string"},"author":{"type":"string"},"time":{"type":"string"},
                    "text":{"type":"string"},"expires_at":at,"revision":{"type":"string"}
                },"required":["person","author","time","text","expires_at","revision"]},
                "directive_note_truncated":{"type":"boolean"}
            },"required":["kind","availability","directive_note","directive_note_truncated"]})
        }
        THREADS_LIST | THREAD_TIMELINE => json!({"type":"object","properties":{
            "items":{"type":"array","items":{"type":"object"}},"next_cursor":{"type":["string","null"]}
        },"required":["items","next_cursor"]}),
        THREAD_REQUEST_HISTORY => json!({"type":"object","properties":{
            "items":{"type":"array","items":{"type":"object"}},
            "relations":{"type":"array","items":{"type":"object"}},
            "source_episodes":{"type":"array","items":{"type":"object"}},
            "boundary_items":{"type":"array","items":{"type":"object"}},
            "source_support":{"enum":["person-step","unsupported-source",null]},
            "next_cursor":{"type":["string","null"]},"complete":{"type":"boolean"}
        },"required":["items","relations","source_episodes","boundary_items","source_support","next_cursor","complete"]}),
        THREAD_GET => json!({"type":"object","properties":{
            "id":{"type":"string"},"agent_id":{"type":"string"},"title":{"type":"string"},
            "title_revision":{"type":"string"},"revision":{"type":"string"},"state":{"enum":["open","closed"]}
        },"required":["id","agent_id","title","title_revision","revision","state"]}),
        THREAD_START_CONTEXT => json!({"type":"object","properties":{
            "kind":{"const":"thread-start-context"},"source_id":{"type":"string"},"episode":{"type":"string"},
            "start_recipient":{"type":"object","properties":{
                "agent_id":{"type":"string"},"basis":{"type":"object"}
            },"required":["agent_id","basis"]}
        },"required":["kind","source_id","episode","start_recipient"]}),
        CONVERSATION_READ => json!({"type":"object","properties":{
            "kind":{"const":"assistant-conversation-content"},"agent_id":{"type":"string"},
            "session_id":{"type":"string"},"reference":{"type":"string"},"revision":{"type":"string"},
            "start":{"type":"integer","minimum":0},"end":{"type":"integer","minimum":0},
            "text":{"type":"string"},"returned_bytes":{"type":"integer","minimum":0},
            "truncated":{"type":"boolean"},"next_range":{"type":["object","null"]}
        },"required":["kind","agent_id","session_id","reference","revision","start","end","text","returned_bytes","truncated","next_range"]}),
        SLO_HISTORY => json!({"type":"object","properties":{
            "kind":{"const":"slo-history"},"id":{"type":"string"},
            "since_ms":{"type":"integer","minimum":0},"until_ms":{"type":"integer","minimum":0},
            "samples":{"type":"integer","minimum":0},"steps":{"type":"array","items":{"type":["number","null"]}}
        },"required":["kind","id","since_ms","until_ms","samples","steps"]}),
        _ => {
            let mut result = json!({"type":"object","properties":{
                "kind":{"type":"string"},"items":{"type":"array","items":{"type":"object"}},"page":page
            },"required":["kind","items","page"]});
            if matches!(name, CONVERSATION_DETAIL | CONVERSATION_TIMELINE) {
                result["properties"]["kind"] = json!({"const":if name == CONVERSATION_DETAIL {"conversation-detail"} else {"conversation-timeline"}});
                for key in ["agent_id", "session_id", "current_session_id"] {
                    result["properties"][key] = json!({"type":"string"});
                    result["required"].as_array_mut().expect("array").push(json!(key));
                }
            }
            else {
                result["properties"]["kind"] = json!({"const":if name == CONVERSATION_SEARCH {"conversation-search"} else {"page"}});
            }
            result
        }
    };
    json!({"type":"object","title":format!("{name} result"),"oneOf":[
        {"type":"object","properties":{
            "api_version":{"const":"st3.client.v0"},"request_id":{"type":"string"},
            "snapshot":{"type":"object","properties":{"id":{"type":"string"},"host_id":{"type":"string"},"store_index":{"type":"integer","minimum":0}}},
            "value":value
        },"required":["api_version","request_id","snapshot","value"]},
        {"type":"object","properties":{
            "code":{"enum":["unknown-tool","invalid-arguments","unavailable","invalid-daemon-response","incomplete","daemon-denied"]},
            "message":{"type":"string"},"http_status":{"type":"integer"},"daemon":{}
        },"required":["code"],"additionalProperties":false}
    ]})
}

fn tool_result(profile: Profile, value: Value, error: bool) -> CallToolResult {
    if profile.structured_output() {
        // MCP 2025-11-25 tools/structured-content SHOULD also serialize the
        // JSON in a TextContent block for older clients. rmcp 3.5.1's structured
        // constructors implement that exact mirror for success and errors.
        if error { CallToolResult::structured_error(value) } else { CallToolResult::structured(value) }
    } else if error { CallToolResult::error(vec![ContentBlock::text(value.to_string())]) }
    else { CallToolResult::success(vec![ContentBlock::text(value.to_string())]) }
}
/// Only closed tool names and locally selected codes enter telemetry. A dropped
/// dispatch future emits cancellation too, without retaining any tool arguments.
struct CallObservation {
    tool: &'static str,
    profile: Profile,
    started: std::time::Instant,
    outcome: &'static str,
    code: &'static str,
    request_id: Option<String>,
    response_bytes: Option<u64>,
}
impl CallObservation {
    fn new(name: &str, profile: Profile) -> Self {
        Self {
            profile,
            tool: TOOLS.iter().find(|(tool, _, _)| *tool == name)
                .map_or("unknown", |(tool, _, _)| *tool),
            started: std::time::Instant::now(),
            outcome: "cancelled",
            code: "cancelled",
            request_id: None,
            response_bytes: None,
        }
    }
    fn response(&mut self, value: &Value) {
        // Daemon IDs are request/<UUID>. Reject arbitrary text even in this
        // metadata field: a compromised/malformed gateway must not inject logs.
        if let Some(id) = value["request_id"].as_str()
            && let Some(uuid) = id.strip_prefix("request/")
            && uuid.len() == 36
            && uuid.bytes().enumerate().all(|(i, byte)| {
                if matches!(i, 8 | 13 | 18 | 23) { byte == b'-' }
                else { byte.is_ascii_hexdigit() }
            })
        {
            self.request_id = Some(id.to_owned());
        }
    }
}
impl Drop for CallObservation {
    fn drop(&mut self) {
        tracing::info!(target: "fractal_chatgpt::call",
            tool = self.tool, outcome = self.outcome, code = self.code,
            daemon_request_id = self.request_id.as_deref(),
            duration_ms = self.started.elapsed().as_secs_f64() * 1000.0,
            response_bytes = self.response_bytes,
            "{}", if self.profile.structured_output() { "MCP tool call finished" } else { "ChatGPT tool call finished" });
    }
}
async fn call(adapter: &Adapter, name: &str, args: &Value) -> Result<Value,Value> {
    let name = canonical_tool_name(name);
    let mut observation = CallObservation::new(name, adapter.profile);
    let result = dispatch(adapter, name, args, &mut observation).await;
    observation.outcome = if result.is_ok() { "success" } else { "error" };
    observation.code = match &result {
        Ok(_) => "ok",
        Err(value) => match value["code"].as_str() {
            Some("unknown-tool") => "unknown-tool",
            Some("invalid-arguments") => "invalid-arguments",
            Some("unavailable") => "unavailable",
            Some("invalid-daemon-response") => "invalid-daemon-response",
            Some("incomplete") => "incomplete",
            _ => "daemon-denied",
        },
    };
    result
}
async fn dispatch(adapter: &Adapter, name: &str, args: &Value, observation: &mut CallObservation) -> Result<Value,Value> {
    if matches!(name, THREADS_LIST | THREAD_GET | THREAD_TIMELINE | THREAD_START_CONTEXT | THREAD_REQUEST_HISTORY) && adapter.profile != Profile::Mcp {
        return Err(json!({"code":"unknown-tool"}));
    }
    validate_arguments(name, args)?;
    let object = args.as_object().expect("validated tool object");
    let write = matches!(name,ALERT_ANSWER|MESSAGE_SEND);
    let route = match name {
        ALERTS_LIST => "attention-rich",
        ALERT_GET => "attention-content",
        MISSIONS_LIST => "missions-rich",
        AGENTS_LIST => "agents-rich",
        AVAILABILITY_GET => "availability",
        CONVERSATIONS_LIST => "conversations",
        THREAD_GET => "thread-detail",
        THREAD_TIMELINE => "thread-timeline",
        THREADS_LIST => "threads",
        THREAD_START_CONTEXT => "thread-start-context",
        THREAD_REQUEST_HISTORY => "thread-request-history",
        CONVERSATION_DETAIL => "conversation-detail",
        CONVERSATION_TIMELINE => "conversation-timeline",
        CONVERSATION_SEARCH => "conversation-search",
        CONVERSATION_READ => "conversation-content",
        SLO_LIST => "slo",
        SLO_HISTORY => "slo-history",
        _ => "propose",
    };
    let url = format!("http://localhost/v1/client/assistant/{route}");
    let request = if write {
        let parameters = if name == ALERT_ANSWER {
            json!({"target_id":args["alert_id"],"episode":args["episode"],"summary":args["summary"],"answer":{"id":args["option"]}})
        } else {json!({"to":args["to"],"title":args["title"],"content":args["content"]})};
        adapter.client.post(url).json(&json!({"api_version":"st3.client.v0","id":args["action_id"],"type":if name==ALERT_ANSWER {"work.done"} else {"message.send"},"idempotency_key":args["idempotency_key"],"fence":args["fence"],"parameters":parameters}))
    } else {
        let query: Vec<_> = object.iter().map(|(k,v)| (k.as_str(),v.as_str().map(str::to_owned).unwrap_or_else(||v.to_string()))).collect();
        adapter.client.get(url).query(&query)
    };
    let response = request.header("x-st3-client", concat!("fractal-chatgpt ", env!("CARGO_PKG_VERSION")))
        .bearer_auth(&adapter.bearer).send().await.map_err(|_| json!({"code":"unavailable","message":"The paired Fractal daemon is unavailable."}))?;
    let status = response.status();
    // reqwest's JSON decoder already buffers the body. Reuse that exact buffer
    // for byte accounting, without reserializing content or trusting Content-Length.
    let bytes = response.bytes().await.map_err(|_|json!({"code":"invalid-daemon-response"}))?;
    observation.response_bytes = Some(bytes.len() as u64);
    let value: Value = serde_json::from_slice(&bytes).map_err(|_|json!({"code":"invalid-daemon-response"}))?;
    if adapter.profile.structured_output() && !value.is_object() {
        return Err(json!({"code":"invalid-daemon-response"}));
    }
    observation.response(&value);
    if status.is_success() {Ok(value)} else {Err(json!({"code":if status.as_u16()==413 {"incomplete"} else {"daemon-denied"},"http_status":status.as_u16(),"daemon":value}))}
}
impl ServerHandler for Adapter {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(self.profile.server_name(),env!("CARGO_PKG_VERSION")))
    }
    async fn list_tools(&self, _:Option<PaginatedRequestParams>, _:RequestContext<RoleServer>) -> Result<ListToolsResult,ErrorData> {
        Ok(ListToolsResult { tools: tool_definitions(self.profile), ..Default::default() })
    }
    async fn call_tool(&self, request:CallToolRequestParams, _:RequestContext<RoleServer>) -> Result<CallToolResponse,ErrorData> {
        let args=request.arguments.map(Value::Object).unwrap_or_else(||json!({}));
        let (value,error)=match call(self,&request.name,&args).await {Ok(v)=>(v,false),Err(v)=>(v,true)};
        let result=tool_result(self.profile,value,error);
        Ok(result.into())
    }
}
/// Stateless Streamable HTTP: only POST /mcp is a protocol endpoint.
pub fn http_router(adapter: Adapter) -> Router {
    let service=StreamableHttpService::new(move ||Ok(adapter.clone()),std::sync::Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_legacy_session_mode(false).with_json_response(true));
    Router::new().route("/mcp",get(||async {StatusCode::METHOD_NOT_ALLOWED}).post_service(service))
        .fallback(||async {StatusCode::NOT_FOUND})
}

#[cfg(test)]
mod tests;
