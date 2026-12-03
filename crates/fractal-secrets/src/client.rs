use std::fmt;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result};
use fractal_client::fabric::FabricEndpoint;
use futures_util::{SinkExt as _, StreamExt as _};
use pty_client::tty::{FdWriter, is_tty};
use pty_client::{
    AttachParams, CURSOR_TO_BOTTOM, ClientIo, Reconnect, RouteRefusedError, TERMINAL_SANITIZE,
    attach,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

#[cfg(test)]
use crate::model::ApiResponse;
use crate::model::{
    ApiErrorResponse, AttachRequest, Attachment, LocalTerminal, MessageSendReceipt,
    MessageSendRequest,
};

#[derive(Clone, Debug)]
pub enum Endpoint {
    Unix(PathBuf),
    DiscoveredUnix(fractal_client::UnixSocketDiscovery),
    Http(String),
    Fabric(FabricEndpoint),
}

impl Endpoint {
    /// Resolve discovery at use time; explicit Unix endpoints remain exact.
    pub fn unix_socket(&self) -> Option<std::borrow::Cow<'_, Path>> {
        match self {
            Self::Unix(path) | Self::DiscoveredUnix(fractal_client::UnixSocketDiscovery::Explicit(path)) =>
                Some(std::borrow::Cow::Borrowed(path)),
            Self::DiscoveredUnix(discovery) => Some(std::borrow::Cow::Owned(discovery.resolve())),
            Self::Http(_) | Self::Fabric(_) => None,
        }
    }
    pub fn parse(value: impl AsRef<str>) -> Result<Self> {
        let value = value.as_ref();
        if value.starts_with("fabric:") {
            Ok(Self::Fabric(FabricEndpoint::parse(value)?))
        } else if value.starts_with("http://") || value.starts_with("https://") {
            Ok(Self::Http(value.trim_end_matches('/').into()))
        } else if let Some(path) = value.strip_prefix("unix://") {
            Ok(Self::Unix(PathBuf::from(format!("/{path}").replace("//", "/"))))
        } else {
            Ok(Self::Unix(PathBuf::from(value)))
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub endpoint: Endpoint,
    pub http: reqwest::Client,
    pub deadlines: ClientDeadlines,
    pub person: Option<String>,
    pub outage_wait: Duration,
    pub announce_outage_wait: bool,
    pub follow_retry: Option<Arc<Mutex<FollowRetry>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub follow_test: Option<Arc<Mutex<FollowTest>>>,
}

/// A client seam for follow-loop tests with Tokio's injected clock, without a live daemon.
#[cfg(any(test, feature = "test-support"))]
pub enum FollowTestReply {
    Value(serde_json::Value),
    Delayed(serde_json::Value, Duration),
    Timeout,
    Disconnect,
    ConnectError(i32),
    Error(u16),
    MissingRoute,
    CursorGap { floor: u64, frontier: u64 },
}

#[cfg(any(test, feature = "test-support"))]
pub struct FollowTest {
    replies: std::collections::VecDeque<(String, FollowTestReply)>,
    requests: Vec<(String, tokio::time::Instant)>,
    messages: Vec<String>,
}

/// A native mailbox subscription's lease fence (`mailbox`).
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct Fence {
    pub subject: String,
    pub incarnation: String,
    pub component: String,
    pub epoch: u64,
    pub token: String,
}

impl Fence {
    pub fn new(subject: &str, incarnation: &str, component: &str) -> Self {
        let mut token = [0_u8; 16];
        getrandom::fill(&mut token).expect("creating a mailbox binding token");
        Self {
            subject: subject.into(),
            incarnation: incarnation.into(),
            component: component.into(),
            epoch: 0,
            token: hex::encode(token),
        }
    }

    /// Initial allocation is idempotent under this random request token. Reexec and reconnect
    /// carry the returned epoch; neither the client's clock nor a lost response changes ownership.
    pub async fn bind(&mut self, client: &Client) -> Result<()> {
        if self.epoch != 0 {
            return Ok(());
        }
        let mut retry = DriverRetry::default();
        loop {
            match client.post("/v1/mailbox/bind", &*self).await {
                Ok(bound) => {
                    *self = bound;
                    return Ok(());
                }
                Err(error) => {
                    let retrying = api_error_code(&error).is_none_or(retryable_mailbox_bind_code);
                    if let Some((status, code, _, _)) = api_error_parts(&error)
                        && mailbox_bind_refusal(status, code)
                    {
                        let action = if retrying { "retrying" } else { "not retrying" };
                        let _ = write_driver_log(&self.subject, &format!("warning: delivery refused: {code} (HTTP {status}); {action}"));
                    }
                    if !retrying { return Err(error); }
                    tokio::time::sleep(retry.failed(&error)).await;
                }
            }
        }
    }
}

fn retryable_mailbox_bind_code(code: &str) -> bool {
    matches!(code, "internal" | "database-busy" | "database-locked"
        | "mailbox-session-starting" | "mailbox-authority-unavailable"
        | "mailbox-runtime-indeterminate")
}

/// Runtime indeterminacy needs an explicit diagnostic even though the channel retries it.
pub fn mailbox_bind_refusal(status: u16, code: &str) -> bool {
    (400..500).contains(&status)
        && !matches!(status, 408 | 429)
        && (!retryable_mailbox_bind_code(code) || code == "mailbox-runtime-indeterminate")
}

/// Driver notes never go to the terminal shared with the provider.
pub fn write_driver_log(subject: &str, line: &str) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let state_home = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .context("no state directory for driver warning")?;
    let directory = state_home.join("st3");
    std::fs::create_dir_all(&directory)?;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).mode(0o600)
        .open(directory.join("driver-api-warnings.log"))?;
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis();
    writeln!(file, "{at} {subject} {}", line.replace('\n', " "))?;
    Ok(())
}


/// The daemon route a replication worker hands a read to when it must forward it.
pub const CLIENT_READ_FORWARD_PATH: &str = "/v1/internal/client-read/forward";
const FOLLOW_OUTAGE_LIMIT: Duration = Duration::from_secs(5 * 60);
const FOLLOW_DEADLINE_PAUSE: Duration = Duration::from_secs(10);
const FOLLOW_DEADLINE_CAP: Duration = Duration::from_secs(60);

/// One viewer owns this state across every read and healthy polling iteration. In particular,
/// a successful read does not undo the deadline backoff: timed-out server work may still run.
pub struct FollowRetry {
    interrupted_since: Option<tokio::time::Instant>,
    unreachable_since: Option<tokio::time::Instant>,
    connect_pause: Duration,
    deadline_pause: Duration,
}

impl Default for FollowRetry {
    fn default() -> Self {
        Self {
            interrupted_since: None,
            unreachable_since: None,
            connect_pause: Duration::from_millis(100),
            deadline_pause: FOLLOW_DEADLINE_PAUSE,
        }
    }
}

impl FollowRetry {
    fn failed(
        &mut self,
        error: &anyhow::Error,
        attempt_started: tokio::time::Instant,
    ) -> Result<(Duration, Option<String>)> {
        let (pause, reason) = if let Some(outage) = daemon_unreachable(error) {
            let since = *self.unreachable_since.get_or_insert(attempt_started);
            let elapsed = since.elapsed();
            if elapsed >= FOLLOW_OUTAGE_LIMIT {
                return Err(outage.clone().after(elapsed).into());
            }
            let pause = jittered(self.connect_pause)
                .min(Duration::from_secs(5))
                .min(FOLLOW_OUTAGE_LIMIT - elapsed);
            self.connect_pause = (self.connect_pause * 2).min(Duration::from_secs(5));
            (pause, outage.summary())
        } else {
            let deadline = error.chain()
                .find_map(|cause| cause.downcast_ref::<DaemonDeadline>())
                .expect("a retryable follow error has a typed reason");
            self.unreachable_since = None;
            let pause = jittered(self.deadline_pause).min(FOLLOW_DEADLINE_CAP);
            self.deadline_pause = (self.deadline_pause * 2).min(FOLLOW_DEADLINE_CAP);
            (pause, deadline.summary())
        };
        let message = if self.interrupted_since.is_none() {
            self.interrupted_since = Some(attempt_started);
            Some(format!(
                "st: follow gap: {reason}; interrupted for {:.1}s, retrying in {:.1}s",
                attempt_started.elapsed().as_secs_f64(), pause.as_secs_f64()
            ))
        } else {
            None
        };
        Ok((pause, message))
    }

    fn recovered(&mut self) -> Option<String> {
        let since = self.interrupted_since.take()?;
        self.unreachable_since = None;
        self.connect_pause = Duration::from_millis(100);
        Some(format!(
            "st: follow recovered after {:.1}s", since.elapsed().as_secs_f64()
        ))
    }
}

/// Where a request stood when the daemon went away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutagePhase {
    /// The daemon accepted no connection, so nothing reached it.
    Connect,
    /// The daemon closed the connection before it answered, so the request may have applied.
    Response,
}

/// The st daemon could not be reached, typically because it is restarting.
///
/// Every caller sees this one error for an outage, so the CLI, the native drivers, and the
/// channels can say the same plain thing and decide how to wait. It never tells anyone to start
/// the daemon: agents cannot do that, and during a deploy the service manager already is.
#[derive(Clone, Debug)]
pub struct DaemonUnreachable {
    endpoint: String,
    reason: String,
    phase: OutagePhase,
    waited: Option<Duration>,
    starting: bool,
    full_replay: bool,
    socket_os_error: Option<i32>,
    /// Refused, and no daemon holds this socket's readiness lock.
    abandoned: bool,
}

impl DaemonUnreachable {
    fn connect(endpoint: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            reason: reason.into(),
            phase: OutagePhase::Connect,
            waited: None,
            starting: false,
            full_replay: false,
            socket_os_error: None,
            abandoned: false,
        }
    }

    fn response(endpoint: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            reason: reason.into(),
            phase: OutagePhase::Response,
            waited: None,
            starting: false,
            full_replay: false,
            socket_os_error: None,
            abandoned: false,
        }
    }

    /// A live local startup is a connect outage, with the phase available without an API call.
    pub fn during_startup(socket: &Path) -> Option<Self> {
        let startup = crate::startup::read(socket)?;
        if startup.status != "starting" {
            return None;
        }
        let mut outage = Self::connect(
            socket.display().to_string(),
            format!("{}; the API is not ready", startup.summary()),
        );
        outage.starting = true;
        outage.full_replay = startup.full_replay();
        Some(outage)
    }

    fn connect_io(endpoint: impl Into<String>, error: &std::io::Error) -> Self {
        let endpoint = endpoint.into();
        if !error.raw_os_error().is_some_and(fractal_drivers::work_claim_failure::is_socket_access_defect)
            && let Some(mut outage) = Self::during_startup(Path::new(&endpoint)) {
            outage.socket_os_error = error.raw_os_error();
            return outage;
        }
        let reason = match error.kind() {
            std::io::ErrorKind::NotFound => "its socket does not exist".to_owned(),
            std::io::ErrorKind::ConnectionRefused => "connection refused".to_owned(),
            _ => error.to_string(),
        };
        let abandoned = error.kind() == std::io::ErrorKind::ConnectionRefused
            && crate::startup::abandoned(Path::new(&endpoint));
        let mut outage = Self::connect(endpoint, reason);
        outage.socket_os_error = error.raw_os_error();
        outage.abandoned = abandoned;
        outage
    }

    /// Where an abandoned socket may have gone: a daemon started with `--socket` elsewhere.
    fn elsewhere(&self) -> &'static str {
        if self.abandoned {
            "; no daemon holds this socket now, so the daemon may also be listening on another socket (name it with `socket` in config.toml or ST3_ENDPOINT)"
        } else {
            ""
        }
    }

    fn after(mut self, waited: Duration) -> Self {
        self.waited = Some(waited);
        self
    }

    pub fn full_replay(&self) -> bool {
        self.full_replay
    }

    pub fn phase(&self) -> OutagePhase {
        self.phase
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn socket_os_error(&self) -> Option<i32> { self.socket_os_error }

    fn permission_denied(&self) -> bool {
        matches!(self.socket_os_error, Some(libc::EPERM | libc::EACCES))
    }

    fn local_connect_defect(&self) -> bool {
        self.socket_os_error.is_some_and(fractal_drivers::work_claim_failure::is_socket_access_defect)
    }

    /// A short present-tense summary without advice, for callers that say what they do next.
    pub fn summary(&self) -> String {
        if self.permission_denied() {
            return format!("access to the st daemon Unix socket {} was denied ({}); inspect sandbox permissions and the socket path. Nothing was sent", self.endpoint, self.reason);
        }
        if self.local_connect_defect() {
            return format!("connecting to the st daemon Unix socket {} failed ({}); inspect the socket path. Nothing was sent", self.endpoint, self.reason);
        }
        if self.starting {
            return self.reason.clone();
        }
        match self.phase {
            OutagePhase::Connect => format!(
                "the st daemon at {} is not reachable ({}); it may be restarting{}",
                self.endpoint, self.reason, self.elsewhere()
            ),
            OutagePhase::Response => format!(
                "the st daemon at {} closed the connection before it answered ({}); it may be restarting, and the request may or may not have been applied",
                self.endpoint, self.reason
            ),
        }
    }
}

impl fmt::Display for DaemonUnreachable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(waited) = self.waited else {
            return formatter.write_str(&self.summary());
        };
        let seconds = waited.as_secs_f64().round() as u64;
        match self.phase {
            OutagePhase::Connect => write!(
                formatter,
                "the st daemon at {} was not reachable for {seconds}s ({}); it may be restarting or stopped{}. Nothing was sent; run the command again once the daemon is back",
                self.endpoint, self.reason, self.elsewhere()
            ),
            OutagePhase::Response => write!(
                formatter,
                "the st daemon at {} stopped answering for {seconds}s ({}); it may be restarting or stopped. The last request may or may not have been applied; check its result once the daemon is back",
                self.endpoint, self.reason
            ),
        }
    }
}

impl std::error::Error for DaemonUnreachable {}

/// The daemon outage in this error's chain, if any.
pub fn daemon_unreachable(error: &anyhow::Error) -> Option<&DaemonUnreachable> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<DaemonUnreachable>())
}
/// One logical mutation, including refused projection-drain attempts. No body, key or
/// identity is exposed; `route` omits the query string.
#[derive(Clone, Copy, Debug)]
pub struct MutationObservation<'a> {
    pub method: &'a str,
    pub route: &'a str,
    pub attempts: u32,
    pub took: Duration,
    pub retry_wait: Duration,
}

type MutationObserver = Box<dyn Fn(&MutationObservation<'_>) + Send + Sync>;
static MUTATION_OBSERVER: std::sync::OnceLock<MutationObserver> = std::sync::OnceLock::new();

/// Install optional per-call diagnostics once, before starting calls. Observing sends nothing.
pub fn set_mutation_observer(
    observer: impl Fn(&MutationObservation<'_>) + Send + Sync + 'static,
) {
    let _ = MUTATION_OBSERVER.set(Box::new(observer));
}


#[derive(Clone, Copy)]
pub struct ClientDeadlines {
    pub connect: Duration,
    pub request: Duration,
    pub bulk: Duration,
    pub event: Duration,
    pub terminal_handshake: Duration,
}

impl Default for ClientDeadlines {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(3),
            request: Duration::from_secs(15),
            bulk: Duration::from_secs(120),
            event: Duration::from_secs(35),
            terminal_handshake: Duration::from_secs(10),
        }
    }
}

impl Client {
    pub fn new(endpoint: Endpoint) -> Self {
        let deadlines = ClientDeadlines::default();
        Self {
            endpoint,
            http: fractal_tls::client_builder()
                .connect_timeout(deadlines.connect)
                .build()
                .expect("the st HTTP client configuration is valid"),
            deadlines,
            person: None,
            outage_wait: Duration::ZERO,
            announce_outage_wait: false,
            follow_retry: None,
            #[cfg(any(test, feature = "test-support"))]
            follow_test: None,
        }
    }

    /// Preserve an endpoint's discovery identity when adding local authority.
    pub fn with_endpoint(mut self, endpoint: Endpoint) -> Self {
        self.endpoint = endpoint;
        self
    }

    /// Keep retrying for up to `wait` while the daemon is unreachable. Only requests that are
    /// safe to repeat are retried: any request that never reached the daemon, and reads.
    /// With `announce`, one line on stderr says what is happening while it waits.
    pub fn with_outage_wait(mut self, wait: Duration, announce: bool) -> Self {
        self.outage_wait = wait;
        self.announce_outage_wait = announce;
        self
    }

    /// Give one viewer a persistent retry policy. Deadlines wait 5–15s initially, then double
    /// up to 60s; this backoff survives successful reads. Unreachable daemons stop after 5min.
    /// Call `follow_recovered` only after the viewer delivers a complete page or snapshot.
    pub fn with_follow_retry(mut self) -> Self {
        self.follow_retry
            .get_or_insert_with(|| Arc::new(Mutex::new(FollowRetry::default())));
        self
    }

    pub fn follow_recovered(&self) {
        if let Some(retry) = &self.follow_retry {
            let message = retry.lock().expect("follow retry lock").recovered();
            if let Some(message) = message {
                self.follow_message(&message);
            }
        }
    }

    fn follow_message(&self, message: &str) {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(test) = &self.follow_test {
            test.lock().expect("follow test lock").messages.push(message.to_owned());
        }
        eprintln!("{message}");
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn scripted_follow_test(replies: Vec<(String, FollowTestReply)>) -> Self {
        let mut client = Self::unix("/tmp/follow-fixture.sock");
        client.follow_test = Some(Arc::new(Mutex::new(FollowTest {
            replies: replies.into(),
            requests: Vec::new(),
            messages: Vec::new(),
        })));
        client
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn follow_test_result(&self) -> (Vec<(String, tokio::time::Instant)>, Vec<String>) {
        let test = self.follow_test.as_ref().expect("scripted follow client").lock().unwrap();
        assert!(test.replies.is_empty(), "the viewer exited before consuming the script");
        (test.requests.clone(), test.messages.clone())
    }

    pub fn unix(path: impl Into<PathBuf>) -> Self {
        Self::new(Endpoint::Unix(path.into()))
    }

    /// A current Unix socket snapshot. Request clients retain the endpoint's discovery identity.
    pub fn socket_path(&self) -> Option<std::borrow::Cow<'_, Path>> {
        self.endpoint.unix_socket()
    }

    /// Name the concrete human authority carried over the trusted Unix boundary.
    /// Ordinary [`Client::unix`] sessions intentionally remain read-only.
    pub fn unix_as(path: impl Into<PathBuf>, person: impl Into<String>) -> Result<Self> {
        let person = person.into();
        anyhow::ensure!(
            person.starts_with("person/")
                && person.matches('/').count() == 1
                && !person.chars().any(char::is_whitespace),
            "Unix person authority must be one concrete `person/<id>` subject"
        );
        let mut client = Self::unix(path);
        client.person = Some(person);
        Ok(client)
    }

    /// Name a program seat over the trusted Unix boundary. The daemon still fences
    /// the caller to its bound harness and checks the seat's enrollment.
    pub fn unix_agent(path: impl Into<PathBuf>, agent: impl Into<String>) -> Result<Self> {
        let agent = agent.into();
        anyhow::ensure!(
            agent.starts_with("agent/") && agent.split('/').all(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }),
            "Unix agent authority must be one concrete `agent/<id>` subject"
        );
        let mut client = Self::unix(path);
        client.person = Some(agent);
        Ok(client)
    }

    /// Name the mission run a program effect acts as over the trusted Unix boundary. The daemon
    /// accepts it only when the caller's run credential binds that run.
    pub fn unix_run(path: impl Into<PathBuf>, run: impl Into<String>) -> Result<Self> {
        let run = run.into();
        anyhow::ensure!(
            run.strip_prefix("mission-run/").is_some_and(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }),
            "Unix run authority must be one concrete `mission-run/<id>` subject"
        );
        let mut client = Self::unix(path);
        client.person = Some(run);
        Ok(client)
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let first_page = path.starts_with("/v1/client/") && !request_has_page_cursor(path);
        for attempt in 0..3 {
            match self.request::<(), T>("GET", path, None).await {
                Ok(value) => return Ok(value),
                Err(error)
                    if first_page
                        && attempt < 2
                        && error
                            .downcast_ref::<ApiResponseError>()
                            .is_some_and(|error| error.code == "page-cursor-expired") =>
                {
                    tokio::task::yield_now().await;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("the bounded first-page retry loop always returns")
    }

    /// Read the validated wire envelope, retaining snapshot metadata for JSON automation.
    pub async fn get_envelope(&self, path: &str) -> Result<serde_json::Value> {
        self.request_decoded::<(), serde_json::Value>(
            "GET", path, None, decode_api_envelope, None,
        ).await
    }

    pub async fn post<I: Serialize, O: DeserializeOwned>(&self, path: &str, body: &I) -> Result<O> {
        self.request("POST", path, Some(body)).await
    }

    /// Carry a local replication receive deadline without changing the exchange body.
    pub async fn post_receive_before<I: Serialize, O: DeserializeOwned>(
        &self,
        path: &str,
        body: &I,
        deadline_unix_ms: Option<u128>,
    ) -> Result<O> {
        self.request_decoded("POST", path, Some(body), decode_api_response, deadline_unix_ms).await
    }

    /// Verify one GO from the local replica; this request must never use HTTP or sync.
    pub async fn verify_deploy_go(
        &self,
        request: &fractal_schema::deploy::VerifyGoRequest,
    ) -> Result<fractal_schema::deploy::VerifyGoReceipt> {
        if !matches!(self.endpoint, Endpoint::Unix(_) | Endpoint::DiscoveredUnix(_)) {
            return Err(crate::model::FractalError::new(
                "deploy-local-only",
                "deploy verification requires the local Unix endpoint",
            ).into());
        }
        self.post("/v1/deploy/verify-go", request).await
    }

    /// Send a message, retrying one unanswered request with the same idempotency key and body.
    /// The receipt says whether the key had already sent it. If both attempts go unanswered the
    /// error is a [`MessageSendUnconfirmed`]: keep this request for a later retry, and ask
    /// [`Client::sent_message`] whether it landed.
    pub async fn send_message(&self, request: &MessageSendRequest) -> Result<MessageSendReceipt> {
        anyhow::ensure!(
            !request.idempotency_key.trim().is_empty(),
            "a message send needs a nonempty idempotency key"
        );
        for attempt in 0..2 {
            match self
                .post::<_, MessageSendReceipt>("/v1/messages", request)
                .await
            {
                Ok(mut receipt) => {
                    // An older daemon answers with the bare message.
                    if receipt.idempotency_key.is_empty() {
                        receipt.idempotency_key = request.idempotency_key.clone();
                    }
                    return Ok(receipt);
                }
                Err(error) if daemon_did_not_answer(&error) => {
                    if attempt == 0 {
                        continue;
                    }
                    return Err(MessageSendUnconfirmed {
                        idempotency_key: request.idempotency_key.clone(),
                        reason: error.to_string(),
                    }
                    .into());
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("the bounded message retry loop always returns")
    }

    /// The message a send's idempotency key landed as, or `None` when nothing was sent with it.
    /// A daemon from before this lookup fails it with a bare 404.
    pub async fn sent_message(&self, idempotency_key: &str) -> Result<Option<MessageSendReceipt>> {
        match self
            .get(&format!(
                "/v1/messages/by-key?key={}",
                urlencoding::encode(idempotency_key)
            ))
            .await
        {
            Ok(receipt) => Ok(Some(receipt)),
            Err(error) if api_error_code(&error) == Some("message-not-sent") => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn request<I: Serialize, O: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&I>,
    ) -> Result<O> {
        self.request_decoded(method, path, body, decode_api_response, None).await
    }

    async fn request_decoded<I: Serialize, O>(
        &self,
        method: &str,
        path: &str,
        body: Option<&I>,
        decode: fn(&[u8]) -> Result<O>,
        receive_deadline_unix_ms: Option<u128>,
    ) -> Result<O> {
        if matches!(self.endpoint, Endpoint::Fabric(_)) {
            FabricEndpoint::validate_path(path)?;
        }
        let bytes = body
            .map(serde_json::to_vec)
            .transpose()?
            .unwrap_or_default();
        let started = tokio::time::Instant::now();
        let mutation = !matches!(method, "GET" | "HEAD" | "OPTIONS");
        let drain_deadline = started + Duration::from_secs(60);
        let mut draining = false;
        let mut attempts = 0;
        let mut retry_wait = Duration::ZERO;
        let mut pause = Duration::from_millis(100);
        let mut announced = false;
        let result = loop {
            attempts += 1;
            let attempt_started = tokio::time::Instant::now();
            let error = match self.request_once(method, path, &bytes, receive_deadline_unix_ms).await {
                Ok(response) => {
                    if let Some(retry) = &self.follow_retry {
                        retry.lock().expect("follow retry lock").unreachable_since = None;
                    }
                    break decode(&response);
                }
                Err(error) => error,
            };
            if mutation && api_error_parts(&error).is_some_and(|(status, code, _, details)| {
                status == 503 && code == "database-busy"
                    && details.get("reason").and_then(serde_json::Value::as_str)
                        == Some("run-projection-drain")
            }) {
                // The completed refusal guarantees the action never ran. Reserve the entire
                // next request deadline; never cancel a sent mutation and return this refusal.
                let remaining = drain_deadline.saturating_duration_since(tokio::time::Instant::now());
                let delay = jittered(pause);
                if remaining < request_deadline(path, self.deadlines) + delay {
                    break Err(error);
                }
                draining = true;
                let slept = tokio::time::Instant::now();
                tokio::time::sleep(delay).await;
                retry_wait += slept.elapsed();
                if drain_deadline.saturating_duration_since(tokio::time::Instant::now())
                    < request_deadline(path, self.deadlines)
                {
                    break Err(error);
                }
                pause = (pause * 2).min(Duration::from_secs(1));
                continue;
            }
            if daemon_unreachable(&error).is_some_and(DaemonUnreachable::local_connect_defect) {
                break Err(error);
            }
            if let Some(retry) = &self.follow_retry
                && method == "GET"
                && daemon_did_not_answer(&error)
            {
                let (pause, message) = retry.lock().expect("follow retry lock")
                    .failed(&error, attempt_started)?;
                if let Some(message) = message {
                    self.follow_message(&message);
                }
                tokio::time::sleep(pause).await;
                continue;
            }
            let Some(outage) = daemon_unreachable(&error) else {
                break Err(error);
            };
            if outage.full_replay && self.announce_outage_wait {
                break Err(error);
            }
            let repeatable = outage.phase() == OutagePhase::Connect || method == "GET";
            let waited = started.elapsed();
            if !repeatable || self.outage_wait.is_zero() {
                break Err(error);
            }
            if waited >= self.outage_wait {
                break Err(outage.clone().after(waited).into());
            }
            if self.announce_outage_wait && !announced {
                eprintln!(
                    "st: {}; retrying for up to {}s",
                    outage.summary(),
                    self.outage_wait.as_secs()
                );
                announced = true;
            }
            let remaining = if draining {
                (self.outage_wait - waited).min(drain_deadline.saturating_duration_since(tokio::time::Instant::now()))
            } else {
                self.outage_wait - waited
            };
            let slept = tokio::time::Instant::now();
            tokio::time::sleep(jittered(pause).min(remaining)).await;
            retry_wait += slept.elapsed();
            if draining && drain_deadline.saturating_duration_since(tokio::time::Instant::now())
                < request_deadline(path, self.deadlines)
            {
                break Err(error);
            }
            pause = (pause * 2).min(Duration::from_secs(1));
        };
        if mutation && let Some(observer) = MUTATION_OBSERVER.get() {
            observer(&MutationObservation {
                method,
                route: path.split('?').next().unwrap_or(path),
                attempts,
                took: started.elapsed(),
                retry_wait,
            });
        }
        result
    }

    async fn request_once(
        &self,
        method: &str,
        path: &str,
        bytes: &[u8],
        receive_deadline_unix_ms: Option<u128>,
    ) -> Result<Vec<u8>> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(test) = &self.follow_test {
            let reply = {
                let mut test = test.lock().expect("follow test lock");
                test.requests.push((path.to_owned(), tokio::time::Instant::now()));
                let (expected, reply) = test.replies.pop_front().expect("unexpected follow request");
                assert_eq!(path, expected);
                reply
            };
            let deadline = request_deadline(path, self.deadlines);
            let (value, delay) = match reply {
                FollowTestReply::Value(value) => (value, Duration::ZERO),
                FollowTestReply::Delayed(value, delay) => (value, delay),
                FollowTestReply::Timeout => (serde_json::Value::Null, deadline * 2),
                FollowTestReply::Disconnect => return Err(DaemonUnreachable::response("fixture", "no response").into()),
                FollowTestReply::ConnectError(errno) => return Err(DaemonUnreachable::connect_io("/tmp/fixture.sock", &std::io::Error::from_raw_os_error(errno)).into()),
                FollowTestReply::Error(status) => return Err(api_error(status, br#"{"code":"fixture-refusal","message":"fixture read refused"}"#)),
                FollowTestReply::MissingRoute => return Err(api_error(404,b"")),
                FollowTestReply::CursorGap {floor,frontier} => return Err(api_error(410,&serde_json::to_vec(&serde_json::json!({
                    "code":"cursor-gap","message":"cursor expired","details":{"resume_floor":floor,"frontier":frontier,"full_resync":true}
                })).unwrap())),
            };
            if !delay.is_zero() {
                tokio::time::timeout(deadline, tokio::time::sleep(delay)).await
                    .map_err(|_| deadline_error("fixture", "request and response", deadline))?;
            }
            return serde_json::to_vec(&serde_json::json!({"api_version":"st3.v1", "value":value}))
                .map_err(Into::into);
        }
        let deadline = request_deadline(path, self.deadlines);
        let response = match &self.endpoint {
            Endpoint::Unix(_) | Endpoint::DiscoveredUnix(_) => {
                let socket = self.endpoint.unix_socket().expect("Unix endpoint");
                unix_request(
                    &socket,
                    method,
                    path,
                    bytes,
                    self.deadlines.connect,
                    deadline,
                    UnixRequestOptions::LocalPerson {
                        person: self.person.as_deref(),
                        receive_deadline_unix_ms,
                    },
                )
                .await?
            }
            Endpoint::Fabric(endpoint) => {
                let credential = std::env::var_os("FRACTAL_CLIENT_CREDENTIAL")
                    .map(|value| {
                        let value = value.into_string().map_err(|_| {
                            anyhow::anyhow!("FRACTAL_CLIENT_CREDENTIAL must contain valid UTF-8")
                        })?;
                        reqwest::header::HeaderValue::from_str(&format!("Bearer {value}"))
                            .map_err(|_| anyhow::anyhow!("FRACTAL_CLIENT_CREDENTIAL is not a valid bearer credential"))
                    })
                    .transpose()?;
                let socket = endpoint.dial().await?;
                unix_request(
                    &socket,
                    method,
                    path,
                    bytes,
                    self.deadlines.connect,
                    deadline,
                    UnixRequestOptions::FabricBearer(credential.as_ref()),
                )
                .await?
            }
            Endpoint::Http(base) => {
                let started = tokio::time::Instant::now();
                let url = format!("{base}{path}");
                let mut request = match method {
                    "GET" => self.http.get(&url),
                    "POST" => self.http.post(&url).body(bytes.to_vec()),
                    other => anyhow::bail!("unsupported HTTP method {other}"),
                }
                .header("content-type", "application/json")
                .header("connection", "close");
                if let Some(deadline) = receive_deadline_unix_ms {
                    request = request.header("x-fractal-receive-deadline-unix-ms", deadline.to_string());
                }
                request = fractal_client::propagation::inject_http(request);
                // TODO(live-migration: arn:lmig:smalltalk:2026-10-16-wire-fractal-accept-both): keep old names until all members accept aliases; sunset 60 days after first shipping release.
                if let Some(person) = self.person.as_deref() {
                    request = request.header("x-st3-person", person);
                }
                let endpoint = url.clone();
                let response = tokio::time::timeout(deadline, request.send())
                    .await
                    .map_err(|_| deadline_error(&endpoint, "request", deadline))?
                    .map_err(|error| http_send_error(base, &endpoint, error))?;
                let status = response.status();
                let remaining = deadline.saturating_sub(started.elapsed());
                let bytes = tokio::time::timeout(remaining, response.bytes())
                    .await
                    .map_err(|_| deadline_error(&endpoint, "response", deadline))??
                    .to_vec();
                if !status.is_success() {
                    return Err(api_error(status.as_u16(), &bytes));
                }
                bytes
            }
        };
        Ok(response)
    }

    /// The running terminal `subject` when this client's daemon runs on this host and owns it,
    /// read without any graph write. `None` leaves the attach to the WebSocket: an HTTP endpoint
    /// can be another host, and a daemon from before direct attachment has no such route.
    pub async fn local_terminal(&self, subject: &str) -> Result<Option<LocalTerminal>> {
        if !matches!(self.endpoint, Endpoint::Unix(_) | Endpoint::DiscoveredUnix(_)) {
            return Ok(None);
        }
        match self
            .get(&format!(
                "/v1/sessions/local-terminal/{}",
                urlencoding::encode(subject)
            ))
            .await
        {
            Ok(terminal) => Ok(Some(terminal)),
            // A missing subject fails the WebSocket attach with the same answer.
            Err(error) if http_status(&error) == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn proxy_terminal(&self, name: &str, path: &str) -> Result<i32> {
        let stream = self.open_terminal_bridge(path).await?;
        proxy_stream_with_io(name, stream, None, ClientIo::default()).await
    }

    /// Keep one interactive terminal attachment alive while the local gateway restarts.
    /// Every reconnect obtains a fresh one-use capability and remains fenced to the original
    /// terminal incarnation.
    pub async fn proxy_terminal_resilient(
        &self,
        subject: &str,
        attachment: &Attachment,
    ) -> Result<i32> {
        self.proxy_terminal_resilient_with_io(subject, attachment, ClientIo::default())
            .await
    }

    pub async fn proxy_terminal_resilient_with_io(
        &self,
        subject: &str,
        attachment: &Attachment,
        io: ClientIo,
    ) -> Result<i32> {
        let expected_incarnation = attachment
            .incarnation_id
            .clone()
            .context("the terminal attachment has no incarnation fence")?;
        let initial = self
            .open_terminal_bridge(&attachment.websocket_path)
            .await?;
        // The attach loop already retries while the gateway restarts. One reconnect must neither
        // wait for the daemon nor print into the attached screen.
        let client = self.clone().with_outage_wait(Duration::ZERO, false);
        let subject = subject.to_owned();
        let name = attachment.runtime_id.clone();
        let handle = tokio::runtime::Handle::current();
        let reconnect: Reconnect = Box::new(move || {
            let next: Attachment = match handle.block_on(client.post(
                &format!("/v1/sessions/attach/{}", urlencoding::encode(&subject)),
                &AttachRequest::default(),
            )) {
                Ok(attachment) => attachment,
                Err(error) if terminal_reconnect_is_refused(&error) => {
                    return Err(RouteRefusedError(error.to_string()));
                }
                Err(_) => return Ok(None),
            };
            if next.incarnation_id.as_deref() != Some(expected_incarnation.as_str()) {
                return Err(RouteRefusedError(format!(
                    "terminal `{subject}` changed incarnation"
                )));
            }
            match handle.block_on(client.open_terminal_bridge(&next.websocket_path)) {
                Ok(stream) => Ok(Some(stream)),
                Err(error) if terminal_reconnect_is_refused(&error) => {
                    Err(RouteRefusedError(error.to_string()))
                }
                Err(_) => Ok(None),
            }
        });
        proxy_stream_with_io(&name, initial, Some(reconnect), io).await
    }

    pub async fn open_mailbox(
        &self,
        fence: &Fence,
    ) -> Result<tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>> {
        let path = self.endpoint.unix_socket()
            .context("native mailbox subscriptions require a local Unix socket")?;
        let stream = tokio::net::UnixStream::connect(path.as_ref()).await?;
        let url = format!(
            "ws://localhost/v1/mailbox?subject={}&incarnation={}&component={}&epoch={}&token={}",
            urlencoding::encode(&fence.subject),
            urlencoding::encode(&fence.incarnation),
            urlencoding::encode(&fence.component),
            fence.epoch,
            urlencoding::encode(&fence.token)
        );
        let mut request = url.into_client_request()?;
        fractal_client::propagation::inject_headers(request.headers_mut());
        let (socket, _) = tokio::time::timeout(
            self.deadlines.terminal_handshake,
            tokio_tungstenite::client_async(request, stream),
        )
        .await?
        .map_err(|error| match error {
            tokio_tungstenite::tungstenite::Error::Http(response) =>
                api_error(response.status().as_u16(), response.body().as_deref().unwrap_or_default()),
            error => error.into(),
        })?;
        Ok(socket)
    }

    async fn open_terminal_bridge(&self, path: &str) -> Result<StdUnixStream> {
        match &self.endpoint {
            Endpoint::Fabric(_) => {
                anyhow::bail!("native Fabric endpoints do not support WebSocket requests");
            }
            Endpoint::Unix(_) | Endpoint::DiscoveredUnix(_) => {
                let socket = self.endpoint.unix_socket().expect("Unix endpoint");
                let endpoint = socket.display().to_string();
                let stream = tokio::time::timeout(
                    self.deadlines.connect,
                    tokio::net::UnixStream::connect(socket.as_ref()),
                )
                .await
                .map_err(|_| connect_deadline_error(&endpoint, self.deadlines.connect))?
                .map_err(|error| DaemonUnreachable::connect_io(&endpoint, &error))?;
                let request = terminal_request(&format!("ws://localhost{path}"))?;
                let (websocket, _) = tokio::time::timeout(
                    self.deadlines.terminal_handshake,
                    tokio_tungstenite::client_async(request, stream),
                )
                .await
                .map_err(|_| {
                    deadline_error(
                        &endpoint,
                        "terminal WebSocket handshake",
                        self.deadlines.terminal_handshake,
                    )
                })??;
                spawn_terminal_bridge(websocket)
            }
            Endpoint::Http(base) => {
                fractal_tls::install_provider();
                let base = base
                    .strip_prefix("http://")
                    .map(|value| format!("ws://{value}"))
                    .or_else(|| {
                        base.strip_prefix("https://")
                            .map(|value| format!("wss://{value}"))
                    })
                    .context("a terminal endpoint must use http or https")?;
                let endpoint = format!("{base}{path}");
                let request = terminal_request(&endpoint)?;
                let (websocket, _) = tokio::time::timeout(
                    self.deadlines.terminal_handshake,
                    tokio_tungstenite::connect_async(request),
                )
                .await
                .map_err(|_| {
                    deadline_error(
                        &endpoint,
                        "terminal WebSocket handshake",
                        self.deadlines.terminal_handshake,
                    )
                })??;
                spawn_terminal_bridge(websocket)
            }
        }
    }
}

/// Attach this terminal straight to a PTY session on this host. Nothing goes through the st
/// daemon, so a busy daemon cannot stall or end the attachment. It never starts or restarts the
/// session: when the session ends, the attachment ends.
pub async fn attach_local_terminal(terminal: &LocalTerminal) -> Result<i32> {
    attach_local_terminal_with_io(terminal, ClientIo::default()).await
}

async fn attach_local_terminal_with_io(terminal: &LocalTerminal, io: ClientIo) -> Result<i32> {
    let stream = open_local_terminal(terminal).await?;
    proxy_stream_with_io(&terminal.runtime_id, stream, None, io).await
}

use fractal_terminal_direct::connect_pty_session;
pub use fractal_terminal_direct::open_local_terminal;

/// Attach this terminal straight to a PTY session that only the PTY registry named, for when the
/// st daemon cannot say which incarnation it selected. The kernel must still name the session's
/// live PTY daemon, as the registry records it, as the process serving the socket, so a session
/// replaced after the registry was read receives nothing. It never starts or restarts anything.
pub async fn attach_unconsulted_terminal(
    pty_root: &Path,
    subject: &str,
    session: &TaggedPtySession,
) -> Result<i32> {
    attach_unconsulted_terminal_with_io(pty_root, subject, session, ClientIo::default()).await
}

async fn attach_unconsulted_terminal_with_io(
    pty_root: &Path,
    subject: &str,
    session: &TaggedPtySession,
    io: ClientIo,
) -> Result<i32> {
    let (stream, peer) = connect_pty_session(pty_root, &session.runtime_id, subject).await?;
    anyhow::ensure!(
        peer == session.pid,
        "PTY session `{}` of `{subject}` changed: its registry names PTY daemon {}, but process {peer} serves it",
        session.runtime_id,
        session.pid
    );
    proxy_stream_with_io(&session.runtime_id, stream, None, io).await
}

/// A running PTY session under a PTY root that is tagged as one st subject's terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaggedPtySession {
    pub runtime_id: String,
    pub created_at: String,
    /// The session's live PTY daemon, as the registry records it.
    pub pid: i32,
}

/// The running PTY sessions under `pty_root` tagged as `subject`'s, newest first, read from the
/// PTY registry alone. Only the daemon knows which incarnation it selected; without it, the
/// newest session is the best guess.
pub fn tagged_pty_sessions(pty_root: &Path, subject: &str) -> Vec<TaggedPtySession> {
    let mut sessions: Vec<_> =
        pty_core::registry::list_sessions_in(pty_root, &pty_core::registry::ListOptions::default())
            .into_iter()
            .filter(pty_core::registry::SessionInfo::is_running)
            .filter_map(|session| {
                let pid = session.pid?;
                let metadata = session.metadata?;
                let tagged = metadata.tags.as_ref()?.get("st3.subject")? == subject;
                tagged.then_some(TaggedPtySession {
                    runtime_id: session.name,
                    created_at: metadata.created_at,
                    pid,
                })
            })
            .collect();
    sessions.sort_by(|left, right| right.created_at.cmp(&left.created_at));
    sessions
}

/// Whether an API call failed because the requested subject does not exist on this host.
pub fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiResponseError>()
        .is_some_and(|error| error.status == 404 || error.code == "not-found")
}

/// An unimplemented route on an older daemon, distinct from a typed subject/auth refusal.
pub fn is_missing_route(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<UnexpectedResponse>()
        .is_some_and(|error| error.status == 404)
}

/// Exactly the answer a daemon without the route gives: Axum's 404 with no body. A 404 that says
/// anything, malformed or not, is an answer from a route that exists.
pub fn is_absent_route(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<UnexpectedResponse>()
        .is_some_and(|error| error.status == 404 && error.empty)
}

/// The HTTP status an API call failed with, including an answer without an error body.
pub fn http_status(error: &anyhow::Error) -> Option<u16> {
    error
        .downcast_ref::<ApiResponseError>()
        .map(|error| error.status)
        .or_else(|| {
            error
                .downcast_ref::<UnexpectedResponse>()
                .map(|error| error.status)
        })
}

/// The code of the API error that an API call failed with, if it failed with one.
pub fn api_error_code(error: &anyhow::Error) -> Option<&str> {
    error
        .downcast_ref::<ApiResponseError>()
        .map(|error| error.code.as_str())
}

/// The status, code, message, and details of the API error that an API call failed with, if it
/// did.
pub fn api_error_parts(
    error: &anyhow::Error,
) -> Option<(u16, &str, &str, &serde_json::Map<String, serde_json::Value>)> {
    error.downcast_ref::<ApiResponseError>().map(|error| {
        (
            error.status,
            error.code.as_str(),
            error.message.as_str(),
            &error.details,
        )
    })
}

fn terminal_reconnect_is_refused(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiResponseError>()
        .is_some_and(|error| {
            matches!(
                error.code.as_str(),
                "not-found" | "stale-incarnation" | "runtime-not-local" | "unsupported-capability"
            )
        })
}

fn request_has_page_cursor(path: &str) -> bool {
    path.split_once('?').is_some_and(|(_, query)| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .any(|(name, _)| name == "cursor")
    })
}

#[derive(Debug)]
struct ApiResponseError {
    status: u16,
    code: String,
    message: String,
    details: serde_json::Map<String, serde_json::Value>,
}

impl fmt::Display for ApiResponseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "st API returned {} {}: {}",
            self.status, self.code, self.message
        )
    }
}

impl std::error::Error for ApiResponseError {}

/// A failed answer without an st error body, such as an unknown route on an older daemon.
#[derive(Debug)]
struct UnexpectedResponse {
    status: u16,
    body: String,
    /// Whether the answer had no bytes at all; `body` is trimmed for display.
    empty: bool,
}

impl fmt::Display for UnexpectedResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "st API returned {}: {}", self.status, self.body)
    }
}

impl std::error::Error for UnexpectedResponse {}

fn terminal_request(url: &str) -> Result<tokio_tungstenite::tungstenite::http::Request<()>> {
    let mut request = url.into_client_request()?;
    fractal_client::propagation::inject_headers(request.headers_mut());
    // LIVE-MIGRATION BRIDGE arn:lmig:smalltalk:2026-10-16-wire-fractal-accept-both: deploy only after every receiver runs #3430; sunset 2026-11-01.
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        "fractal.terminal.v1"
            .parse()
            .expect("the protocol header is valid"),
    );
    Ok(request)
}

#[cfg(any(test, feature = "test-support"))]
pub async fn proxy_websocket_with_io<S>(
    name: &str,
    websocket: tokio_tungstenite::WebSocketStream<S>,
    io: ClientIo,
) -> Result<i32>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (client_stream, bridge_stream) = StdUnixStream::pair()?;
    bridge_stream.set_nonblocking(true)?;
    let bridge_stream = tokio::net::UnixStream::from_std(bridge_stream)?;
    let bridge = tokio::spawn(bridge_terminal_protocol(websocket, bridge_stream));
    let name = name.to_owned();
    let outcome = tokio::task::spawn_blocking(move || {
        let outcome = attach(AttachParams::new(&name, client_stream), &io);
        sanitize_interactive_terminal(io);
        outcome
    })
    .await
    .context("join the terminal client")?;
    bridge.abort();
    Ok(outcome.exit_code())
}

fn spawn_terminal_bridge<S>(
    websocket: tokio_tungstenite::WebSocketStream<S>,
) -> Result<StdUnixStream>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (client_stream, bridge_stream) = StdUnixStream::pair()?;
    bridge_stream.set_nonblocking(true)?;
    let bridge_stream = tokio::net::UnixStream::from_std(bridge_stream)?;
    tokio::spawn(async move {
        let _ = bridge_terminal_protocol(websocket, bridge_stream).await;
    });
    Ok(client_stream)
}

/// Run the interactive attach client over a socket that already speaks the PTY session protocol.
pub async fn attach_socket_with_io(name: &str, stream: StdUnixStream, io: ClientIo) -> Result<i32> {
    proxy_stream_with_io(name, stream, None, io).await
}

pub async fn proxy_stream_with_io(
    name: &str,
    stream: StdUnixStream,
    reconnect: Option<Reconnect>,
    io: ClientIo,
) -> Result<i32> {
    let name = name.to_owned();
    let outcome = tokio::task::spawn_blocking(move || {
        let mut params = AttachParams::new(&name, stream);
        params.reconnect = reconnect;
        let outcome = attach(params, &io);
        sanitize_interactive_terminal(io);
        outcome
    })
    .await
    .context("join the terminal client")?;
    Ok(outcome.exit_code())
}

fn sanitize_interactive_terminal(io: ClientIo) {
    if is_tty(io.stdout) {
        use std::io::Write as _;
        let mut output = FdWriter(io.stdout);
        let _ = output.write_all(TERMINAL_SANITIZE.as_bytes());
        // TERMINAL_SANITIZE leaves the alternate screen. Repeating that cleanup after the
        // underlying attach client returns can restore a saved cursor in the middle of the old
        // main-screen content. Always reposition afterwards so the caller's prompt starts below
        // the attached session, matching the standalone pty client's detach behavior.
        let _ = output.write_all(CURSOR_TO_BOTTOM.as_bytes());
        let _ = output.write_all(b"\r\n");
    }
}

async fn bridge_terminal_protocol<S>(
    websocket: tokio_tungstenite::WebSocketStream<S>,
    stream: tokio::net::UnixStream,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut writer, mut reader) = websocket.split();
    let (mut input, mut output) = stream.into_split();
    let mut bytes = vec![0_u8; 65_536];
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    loop {
        tokio::select! {
            read = input.read(&mut bytes) => {
                let count = read?;
                if count == 0 {
                    writer.close().await?;
                    break;
                }
                writer.send(tokio_tungstenite::tungstenite::Message::Binary(bytes[..count].to_vec().into())).await?;
            }
            message = reader.next() => {
                match message {
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Binary(bytes))) => {
                        output.write_all(&bytes).await?;
                    }
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) => {
                        output.write_all(text.as_bytes()).await?;
                    }
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Err(error.into()),
                }
            }
        }
    }
    Ok(())
}

/// A tunneled request cannot claim local-person authority or carry a local receive deadline.
enum UnixRequestOptions<'a> {
    LocalPerson {
        person: Option<&'a str>,
        receive_deadline_unix_ms: Option<u128>,
    },
    FabricBearer(Option<&'a reqwest::header::HeaderValue>),
}

async fn unix_request(
    socket: &Path,
    method: &str,
    path: &str,
    body: &[u8],
    connect_deadline: Duration,
    deadline: Duration,
    options: UnixRequestOptions<'_>,
) -> Result<Vec<u8>> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let (person, authorization, receive_deadline_unix_ms) = match options {
        UnixRequestOptions::LocalPerson { person, receive_deadline_unix_ms } => {
            (person, None, receive_deadline_unix_ms)
        }
        UnixRequestOptions::FabricBearer(credential) => (None, credential, None),
    };

    let started = tokio::time::Instant::now();
    let endpoint = socket.display().to_string();
    let mut stream = tokio::time::timeout(
        connect_deadline.min(deadline),
        tokio::net::UnixStream::connect(socket),
    )
    .await
    .map_err(|_| connect_deadline_error(&endpoint, connect_deadline))?
    .map_err(|error| DaemonUnreachable::connect_io(&endpoint, &error))?;
    let remaining = deadline.saturating_sub(started.elapsed());
    let response = tokio::time::timeout(remaining, async {
        let person_header = person
            .map(|person| format!("X-St3-Person: {person}\r\n"))
            .unwrap_or_default();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{person_header}Content-Length: {}\r\nConnection: close\r\n",
            body.len()
        )
        .into_bytes();
        if let Some(authorization) = authorization {
            request.extend_from_slice(b"Authorization: ");
            request.extend_from_slice(authorization.as_bytes());
            request.extend_from_slice(b"\r\n");
        }
        if let Some(deadline) = receive_deadline_unix_ms {
            request.extend_from_slice(b"x-fractal-receive-deadline-unix-ms: ");
            request.extend_from_slice(deadline.to_string().as_bytes());
            request.extend_from_slice(b"\r\n");
        }
        fractal_client::propagation::inject_current_context(|key, value| {
            request.extend_from_slice(key.as_bytes());
            request.extend_from_slice(b": ");
            request.extend_from_slice(value.as_bytes());
            request.extend_from_slice(b"\r\n");
        });
        request.extend_from_slice(b"\r\n");
        // A handler may answer without consuming its body. Keep small bodies in the same
        // write as their headers to avoid a separate body write racing Connection: close.
        request.extend_from_slice(body);
        stream.write_all(&request).await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        Ok::<_, std::io::Error>(response)
    })
    .await
    .map_err(|_| deadline_error(&endpoint, "request and response", deadline))?
    .map_err(|error| match error.kind() {
        std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::BrokenPipe
        | std::io::ErrorKind::UnexpectedEof => {
            anyhow::Error::from(DaemonUnreachable::response(&endpoint, error.to_string()))
        }
        _ => anyhow::Error::from(error),
    })?;
    // A daemon that exits between accepting and answering closes the socket without a byte.
    if response.is_empty() {
        return Err(DaemonUnreachable::response(&endpoint, "no response").into());
    }
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .context("the st API returned an incomplete HTTP response")?;
    let header = std::str::from_utf8(&response[..header_end])?;
    let status = header
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .context("the st API returned an invalid HTTP status")?;
    let mut body = response[(header_end + 4)..].to_vec();
    if header
        .lines()
        .any(|line| line.eq_ignore_ascii_case("transfer-encoding: chunked"))
    {
        body = decode_chunked(&body)?;
    } else if let Some(length) = header.lines().find_map(|line| {
        line.split_once(':').and_then(|(name, value)| {
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
    }) {
        anyhow::ensure!(
            body.len() >= length,
            "the st API returned an incomplete HTTP response: expected {length} body bytes, received {}",
            body.len()
        );
        body.truncate(length);
    }
    if !(200..300).contains(&status) {
        return Err(api_error(status, &body));
    }
    Ok(body)
}

fn request_deadline(path: &str, deadlines: ClientDeadlines) -> Duration {
    if path.starts_with("/v1/internal/resources/") && path.split('?').next().is_some_and(|path| path.ends_with("/wait")) {
        // This is a reactive subscription, cancelled by its caller, not a finite HTTP read.
        return Duration::MAX;
    }
    if path.starts_with("/v1/internal/replication/")
        && path.split('?').next().is_some_and(|path| path.ends_with("/revision"))
    {
        // Store revision waits are caller-cancelled subscriptions, not periodic reads.
        return Duration::MAX;
    }
    if path.starts_with("/v1/internal/replication/export")
        || path.starts_with("/v1/internal/replication/receive")
        || path.starts_with(CLIENT_READ_FORWARD_PATH)
    {
        // A forwarded client read is bounded by the relay's own per-hop timeouts.
        deadlines.bulk
    } else if path == "/v1/doctor" || path.starts_with("/v1/doctor?") {
        // Mirror the server's bulk read budget in read_deadline.rs.
        deadlines.bulk
    } else if (path.starts_with("/v1/events?") || path.starts_with("/v1/events/page?"))
        && path.contains("wait=true")
    {
        deadlines.event
    } else {
        deadlines.request
    }
}

/// The native delivery curve, indexed by consecutive failures before this attempt.
pub fn driver_retry_base(failures: u32) -> Duration {
    Duration::from_secs((1_u64 << failures.min(5)).min(30))
}

/// Retry state belongs to one driver operation, never to the whole client. A refused or missing
/// socket stays on the restart cadence; a daemon that accepts work but cannot answer gets relief.
#[derive(Default)]
pub struct DriverRetry {
    failures: u32,
    retry_at: Option<tokio::time::Instant>,
    lease_deadline: Option<tokio::time::Instant>,
}

impl DriverRetry {
    pub fn ready(&self) -> bool {
        self.retry_at.is_none_or(|at| tokio::time::Instant::now() >= at)
    }

    /// Wake for regular local work or the exact retry deadline. A periodic timer alone can
    /// round a refused-socket wait up to almost two seconds when a call ends between ticks.
    pub async fn tick(&mut self, interval: &mut tokio::time::Interval) {
        tokio::select! {
            _ = interval.tick() => {},
            _ = async {
                match self.retry_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            } => {},
        }
        if self.retry_at.is_some_and(|at| tokio::time::Instant::now() >= at) {
            // Consuming a due wake does not clear failures. An idle tick is not success.
            self.retry_at = None;
        }
    }

    pub fn succeeded(&mut self) {
        self.failures = 0;
        self.retry_at = None;
    }

    /// Keep renewal retry waits inside half of the last known remaining lease.
    /// The deadline survives success because the next read can fail.
    pub fn lease_margin(&mut self, remaining: Duration) {
        self.lease_deadline = Some(tokio::time::Instant::now() + remaining);
    }

    /// Only an authoritative selection with no held work can retire its old lease bound.
    pub fn clear_lease_margin(&mut self) {
        self.lease_deadline = None;
    }

    pub fn failed(&mut self, error: &anyhow::Error) -> Duration {
        let refused = daemon_unreachable(error).is_some_and(|outage| {
            matches!(outage.socket_os_error(), Some(libc::ECONNREFUSED | libc::ENOENT))
        }) || error.chain().any(|cause| {
            cause.downcast_ref::<std::io::Error>().is_some_and(|error| {
                matches!(error.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound)
            })
        });
        let pause = if refused {
            // Keep restart discovery within one second, including the random share.
            self.failures = 0;
            jittered(Duration::from_secs(1)).min(Duration::from_secs(1))
        } else {
            let base = driver_retry_base(self.failures);
            self.failures = self.failures.saturating_add(1);
            jittered(base).min(Duration::from_secs(30))
        };
        let pause = self.lease_deadline.map_or(pause, |deadline| {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                pause.min(Duration::from_secs(1))
            } else {
                pause.min(remaining / 2)
            }
        });
        self.retry_at = Some(tokio::time::Instant::now() + pause);
        pause
    }
}

/// A completed WebSocket upgrade is transport establishment, not a successful mailbox read.
/// Preserve the established stream's original recovery cadence without resetting open failures.
#[derive(Default)]
pub struct MailboxRetry {
    opening: DriverRetry,
    upgraded: bool,
}

impl MailboxRetry {
    pub fn begin_attempt(&mut self) {
        self.upgraded = false;
    }

    pub fn upgraded(&mut self) {
        self.upgraded = true;
    }

    pub fn received_frame(&mut self) {
        self.opening.succeeded();
    }

    pub fn failed(&mut self, error: &anyhow::Error) -> Duration {
        if self.upgraded {
            // A peer that accepts and drops every stream retains this fixed cadence forever.
            jittered(Duration::from_secs(1))
        } else {
            self.opening.failed(error)
        }
    }
}

/// The window over which drivers re-executed by one deploy spread what their seats' delivery does
/// not need. At one host's 07:30:58Z restart, about 60 drivers sent their harness events, presence
/// diagnostics and native sessions in the new daemon's first eight seconds. Those requests added
/// about seven seconds of writer time to those eight, and write-acks queued behind them. Over 30
/// seconds the same work takes under a quarter of the writer. The shared harness observation
/// freshness window exceeds this settling interval, so nothing ages out while a driver waits.
pub const RESUME_SETTLE: Duration = Duration::from_secs(30);

/// How long a driver re-executed into a new binary waits before it sends what its seat's delivery
/// does not need: a random share of [`RESUME_SETTLE`].
pub fn resume_settle_pause() -> Duration {
    let mut share = [0_u8; 2];
    if getrandom::fill(&mut share).is_err() {
        return RESUME_SETTLE / 2;
    }
    RESUME_SETTLE.mul_f64(f64::from(u16::from_le_bytes(share)) / 65536.0)
}

/// Half to one and a half times `pause`. Every seat and command waiting out one daemon restart
/// retries on the same doubling schedule; without a random share they would all reach the daemon
/// in the same instant it starts to listen.
fn jittered(pause: Duration) -> Duration {
    let mut share = [0_u8; 1];
    if getrandom::fill(&mut share).is_err() {
        return pause;
    }
    pause.mul_f64(0.5 + f64::from(share[0]) / 255.0)
}

/// A connect that times out never delivered the request, so it is an outage, not a slow answer.
fn connect_deadline_error(endpoint: &str, deadline: Duration) -> anyhow::Error {
    DaemonUnreachable::connect(
        endpoint,
        format!(
            "it accepted no connection within {} ms",
            deadline.as_millis()
        ),
    )
    .into()
}

fn http_send_error(base: &str, url: &str, error: reqwest::Error) -> anyhow::Error {
    if error.is_connect() {
        let reason = std::error::Error::source(&error)
            .and_then(|source| {
                let mut cause = Some(source);
                while let Some(current) = cause {
                    if let Some(io) = current.downcast_ref::<std::io::Error>() {
                        return Some(DaemonUnreachable::connect_io(base, io).reason);
                    }
                    cause = current.source();
                }
                None
            })
            .unwrap_or_else(|| error.to_string());
        return DaemonUnreachable::connect(base, reason).into();
    }
    anyhow::Error::from(error).context(format!("send the request to the st API at {url}"))
}

fn deadline_error(endpoint: &str, phase: &str, deadline: Duration) -> anyhow::Error {
    DaemonDeadline {
        endpoint: endpoint.to_owned(),
        phase: phase.to_owned(),
        deadline,
    }
    .into()
}

/// The daemon took a request but did not answer it in time.
#[derive(Debug)]
struct DaemonDeadline {
    endpoint: String,
    phase: String,
    deadline: Duration,
}

impl DaemonDeadline {
    fn summary(&self) -> String {
        format!(
            "st API endpoint `{}` exceeded the {} limit of {} ms",
            self.endpoint, self.phase, self.deadline.as_millis()
        )
    }
}

impl fmt::Display for DaemonDeadline {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}; the service may be busy or unavailable, retry the command",
            self.summary()
        )
    }
}

impl std::error::Error for DaemonDeadline {}

/// Whether the daemon accepted a request but exceeded the client's response ceiling.
pub fn daemon_deadline_exceeded(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.downcast_ref::<DaemonDeadline>().is_some())
}

/// A message send st never answered, so it may or may not have been sent. The same request with
/// the same key sends it at most once.
#[derive(Debug)]
pub struct MessageSendUnconfirmed {
    pub idempotency_key: String,
    reason: String,
}

impl MessageSendUnconfirmed {
    /// Why the last attempt went unanswered.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl fmt::Display for MessageSendUnconfirmed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "st did not answer; the message may have been sent. Retry with the same recipient, sender, body and options, and --idempotency-key {:?}. Delivery is unconfirmed: {}",
            self.idempotency_key, self.reason
        )
    }
}

impl std::error::Error for MessageSendUnconfirmed {}

/// Whether an API call failed because the daemon did not answer: it was unreachable, or it took
/// the request and ran out of time. A refusal is an answer.
pub fn daemon_did_not_answer(error: &anyhow::Error) -> bool {
    daemon_unreachable(error).is_some() || daemon_deadline_exceeded(error)
}

fn decode_chunked(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut cursor = 0;
    let mut output = Vec::new();
    loop {
        let end = bytes[cursor..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .map(|position| cursor + position)
            .context("invalid chunked API response")?;
        let length = usize::from_str_radix(std::str::from_utf8(&bytes[cursor..end])?.trim(), 16)?;
        cursor = end + 2;
        if length == 0 {
            break;
        }
        anyhow::ensure!(
            cursor + length <= bytes.len(),
            "truncated chunked API response"
        );
        output.extend_from_slice(&bytes[cursor..cursor + length]);
        cursor += length + 2;
    }
    Ok(output)
}

fn api_error(status: u16, bytes: &[u8]) -> anyhow::Error {
    if let Ok(error) = serde_json::from_slice::<ApiErrorResponse>(bytes) {
        return ApiResponseError {
            status,
            code: error.code,
            message: error.message,
            details: error.details,
        }
        .into();
    }
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes)
        && let Some(message) = value.get("message").and_then(|value| value.as_str())
    {
        if let Some(code) = value.get("code").and_then(|value| value.as_str()) {
            return ApiResponseError {
                status,
                code: code.into(),
                message: message.into(),
                details: value
                    .get("details")
                    .and_then(serde_json::Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
            }
            .into();
        }
        return anyhow::anyhow!("st API returned {status}: {message}");
    }
    UnexpectedResponse {
        status,
        body: String::from_utf8_lossy(bytes).trim().to_owned(),
        empty: bytes.is_empty(),
    }
    .into()
}

fn decode_api_envelope(bytes: &[u8]) -> Result<serde_json::Value> {
    let envelope: serde_json::Value =
        serde_json::from_slice(bytes).context("decode the st API response envelope")?;
    let version = envelope
        .get("api_version")
        .and_then(serde_json::Value::as_str)
        .context("the st API response envelope has no api_version")?;
    // LIVE-MIGRATION BRIDGE arn:lmig:smalltalk:2026-10-16-wire-fractal-accept-both — DELETE at contraction.
    // Receive transport labels only; keep sender names until every member accepts aliases.
    // Sunset: 60 days after the first release shipping this bridge.
    anyhow::ensure!(
        matches!(version, "st3.v1" | "fractal.v1" | "st3.client.v0" | "fractal.client.v0"),
        "the st API returned unsupported version {version}"
    );
    // LIVE-MIGRATION END arn:lmig:smalltalk:2026-10-16-wire-fractal-accept-both
    anyhow::ensure!(envelope.get("value").is_some(), "the st API response envelope has no value");
    Ok(envelope)
}

fn decode_api_response<O: DeserializeOwned>(bytes: &[u8]) -> Result<O> {
    let mut envelope = decode_api_envelope(bytes)?;
    let value = envelope["value"].take();
    serde_json::from_value(value).context("decode the st API response value")
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn answer_receive_deadline_request<S>(mut stream: S, expected: Option<u128>)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(stream.read_u8().await.unwrap());
        }
        let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
        assert!(headers.starts_with("post /v1/internal/replication/receive http/1.1\r\n"));
        let deadline = headers.lines()
            .filter_map(|line| line.strip_prefix("x-fractal-receive-deadline-unix-ms: "))
            .collect::<Vec<_>>();
        let expected = expected.map(|value| value.to_string());
        assert_eq!(deadline, expected.as_deref().into_iter().collect::<Vec<_>>());
        let length = headers.lines().find_map(|line| line.strip_prefix("content-length: "))
            .unwrap().parse::<usize>().unwrap();
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"exchange": "unchanged"}));
        let body = br#"{"api_version":"fractal.v1","value":{"accepted":true}}"#;
        stream.write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len(),
        ).as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
    }

    async fn exercise_receive_deadline_posts(client: Client) {
        let path = "/v1/internal/replication/receive";
        let body = json!({"exchange": "unchanged"});
        for deadline in [None, Some(u128::MAX)] {
            let response: Value = client.post_receive_before(path, &body, deadline).await.unwrap();
            assert_eq!(response, json!({"accepted": true}));
        }
        let response: Value = client.post(path, &body).await.unwrap();
        assert_eq!(response, json!({"accepted": true}));
    }

    #[tokio::test]
    async fn unix_receive_deadline_header_is_optional_and_per_call() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("receive.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            for expected in [None, Some(u128::MAX), None] {
                let (stream, _) = listener.accept().await.unwrap();
                answer_receive_deadline_request(stream, expected).await;
            }
        });
        exercise_receive_deadline_posts(Client::unix(socket)).await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn http_receive_deadline_header_is_optional_and_per_call() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(Endpoint::Http(format!("http://{}", listener.local_addr().unwrap())));
        let server = tokio::spawn(async move {
            for expected in [None, Some(u128::MAX), None] {
                let (stream, _) = listener.accept().await.unwrap();
                answer_receive_deadline_request(stream, expected).await;
            }
        });
        exercise_receive_deadline_posts(client).await;
        server.await.unwrap();
    }

    #[test]
    fn daemon_ceiling_predicate_uses_the_typed_error_chain() {
        let error = deadline_error("local", "response", Duration::from_secs(1))
            .context("receive failed");
        assert!(daemon_deadline_exceeded(&error));
        assert!(daemon_did_not_answer(&error));
        assert!(!daemon_deadline_exceeded(&anyhow::anyhow!("{error}")));
        assert!(!daemon_deadline_exceeded(&connect_deadline_error("local", Duration::from_secs(1))));
        assert!(!daemon_deadline_exceeded(&api_error(503, br#"{"code":"replication-overloaded","message":"busy"}"#)));
    }

    #[test]
    fn a_unix_run_client_names_exactly_one_mission_run() {
        let client = Client::unix_run("/tmp/socket", "mission-run/0123abcd").unwrap();
        assert_eq!(client.person.as_deref(), Some("mission-run/0123abcd"));
        for run in ["mission-run/", "mission-run/a/b", "person/operator", "mission-run/a b"] {
            assert!(Client::unix_run("/tmp/socket", run).is_err(), "{run}");
        }
    }

    #[tokio::test]
    async fn bind_422_warns_and_keeps_retrying() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        if std::env::var_os("FRACTAL_BIND_WARNING_TEST").is_none() {
            let root = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "client::tests::bind_422_warns_and_keeps_retrying", "--nocapture"])
                .env("FRACTAL_BIND_WARNING_TEST", "1")
                .env("XDG_STATE_HOME", root.path())
                .output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            let log = std::fs::read_to_string(root.path().join("st3/driver-api-warnings.log")).unwrap();
            assert!(log.contains("delivery refused: mailbox-runtime-indeterminate (HTTP 422)"), "{log}");
            return;
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint::Http(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 4096];
            let _ = stream.read(&mut bytes).await.unwrap();
            let body = r#"{"code":"mailbox-runtime-indeterminate","message":"forced refusal","details":{}}"#;
            stream.write_all(format!("HTTP/1.1 422 Unprocessable Entity\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        });
        let mut fence = Fence::new("agent/example/refused-bind", "current", "delivery");
        assert!(tokio::time::timeout(Duration::from_millis(250), fence.bind(&Client::new(endpoint))).await.is_err());
        assert_eq!(fence.epoch, 0);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn fabric_unix_http_roundtrip_carries_bearer_without_local_authority() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("fabric.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let byte = stream.read_u8().await.unwrap();
                request.push(byte);
                if request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with("GET /v1/client/capabilities HTTP/1.1\r\n"));
            assert!(request.contains("\r\nAuthorization: Bearer paired-test-token\r\n"));
            assert!(!request.to_ascii_lowercase().contains("x-st3-person:"));
            let body = br#"{"api_version":"st3.client.v0","value":{"accepted":true}}"#;
            let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
        });
        let credential = reqwest::header::HeaderValue::from_static("Bearer paired-test-token");
        let bytes = unix_request(
            &socket, "GET", "/v1/client/capabilities", &[],
            Duration::from_secs(1), Duration::from_secs(1),
            UnixRequestOptions::FabricBearer(Some(&credential)),
        ).await.unwrap();
        assert_eq!(decode_api_response::<Value>(&bytes).unwrap(), json!({"accepted": true}));
        server.await.unwrap();
    }

    #[test]
    fn endpoint_parsing_preserves_local_and_http_and_roundtrips_fabric() {
        assert!(matches!(Endpoint::parse("/run/fractal.sock").unwrap(),
            Endpoint::Unix(path) if path == Path::new("/run/fractal.sock")));
        assert!(matches!(Endpoint::parse("unix:///run/fractal.sock").unwrap(),
            Endpoint::Unix(path) if path == Path::new("/run/fractal.sock")));
        assert!(matches!(Endpoint::parse("https://example.invalid/").unwrap(),
            Endpoint::Http(base) if base == "https://example.invalid"));
        for target in ["devbox", "DEVBOX", "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123"] {
            let value = format!("fabric://{target}/st3-client-v0");
            let Endpoint::Fabric(endpoint) = Endpoint::parse(&value).unwrap() else {
                panic!("a Fabric URI must not become a Unix socket");
            };
            assert_eq!(endpoint.to_string(), value);
            assert!(matches!(Endpoint::parse(endpoint.to_string()).unwrap(),
                Endpoint::Fabric(parsed) if parsed == endpoint));
        }
        for value in [
            "fabric:", "fabric://", "fabric://devbox", "fabric://devbox/",
            "fabric://devbox/other", "fabric://devbox/st3-client-v0/extra",
            "fabric://devbox/st3-client-v0?token=secret",
            "fabric://devbox/st3-client-v0#fragment",
        ] {
            assert!(Endpoint::parse(value).is_err(), "{value}");
        }
    }

    #[tokio::test]
    async fn fabric_refuses_private_paths_and_websockets_before_dialing() {
        let client = Client::new(Endpoint::parse("fabric://unresolved/st3-client-v0").unwrap());
        assert!(client.socket_path().is_none());
        assert!(client.local_terminal("agent/test").await.unwrap().is_none());
        for path in [
            "/v1/status", "/v1/backup", "/v1/mailbox", "/v1/claims",
            "/v1/internal/client-read/forward", "/v1/clientish/actions",
            "/v1/client/../claims", "/v1/client/%2e%2e/claims",
            "/v1/client/%252e%252e/claims", "/v1/client/%2f..%2fclaims",
            "//v1/client/actions", "https://example.invalid/v1/client/actions",
        ] {
            let error = client.get::<Value>(path).await.unwrap_err();
            assert!(error.downcast_ref::<fractal_client::ClientError>().is_some(), "{path}: {error:#}");
            assert!(daemon_unreachable(&error).is_none(), "{path}: {error:#}");
        }
        let error = client.open_terminal_bridge("/v1/client/terminal/stream").await.unwrap_err();
        assert!(error.to_string().contains("do not support WebSocket"));
        let error = client.open_mailbox(&Fence::default()).await.unwrap_err();
        assert!(error.to_string().contains("require a local Unix socket"));
    }

    #[test]
    fn local_api_transport_envelopes_accept_old_and_fractal_versions() {
        for version in ["st3.v1", "fractal.v1", "st3.client.v0", "fractal.client.v0"] {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "api_version": version, "value": {"accepted": true}
            })).unwrap();
            assert_eq!(decode_api_response::<serde_json::Value>(&bytes).unwrap(),
                serde_json::json!({"accepted": true}));
        }
        for version in ["fractal.v2", "fractal.client.v1"] {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "api_version": version, "value": {}
            })).unwrap();
            assert!(decode_api_response::<serde_json::Value>(&bytes).is_err());
        }
    }

    #[test]
    fn otel_disabled_client_sends_no_trace_headers() {
        tracing::subscriber::with_default(tracing_subscriber::registry(), || {
            let span = tracing::info_span!("without_sdk");
            let _entered = span.enter();
            let websocket = terminal_request("ws://localhost/v1/terminal").unwrap();
            let http = fractal_client::propagation::inject_http(
                fractal_tls::client().get("http://localhost/v1/health"),
            ).build().unwrap();
            for headers in [websocket.headers(), http.headers()] {
                assert!(!headers.contains_key("traceparent"));
                assert!(!headers.contains_key("tracestate"));
            }
            fractal_client::propagation::inject_current_context(|_, _| {
                panic!("the Unix header writer must not be called without a valid context");
            });
        });
    }

    

    

    

    

    

    use serde_json::{Value, json};

    use std::sync::atomic::{AtomicUsize, Ordering};

    use std::sync::{Arc, Mutex};

    use tokio::net::UnixListener;

    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    fn test_envelope(value: Value) -> ApiResponse<Value> {
        ApiResponse {
            api_version: "st3.v1".into(),
            request_id: "test-request".into(),
            snapshot_host: "test-node".into(),
            store_index: 1,
            value,
        }
    }

    fn test_client_envelope(value: Value) -> Value {
        json!({
            "api_version": "st3.client.v0",
            "request_id": "test-client-request",
            "snapshot": {
                "id": "snapshot/test-node/1/test",
                "host_id": "host/test-node",
                "store_index": 1,
                "projection_version": "client-projection.v0",
                "created_at": "2026-09-21T00:00:00.000Z"
            },
            "value": value
        })
    }

    #[test]
    fn response_decoding_accepts_internal_and_client_envelopes() {
        let internal = serde_json::to_vec(&test_envelope(json!({"kind": "internal"}))).unwrap();
        let client = serde_json::to_vec(&test_client_envelope(json!({"kind": "client"}))).unwrap();

        assert_eq!(
            decode_api_response::<Value>(&internal).unwrap(),
            json!({"kind": "internal"})
        );
        assert_eq!(
            decode_api_response::<Value>(&client).unwrap(),
            json!({"kind": "client"})
        );
    }

    #[test]
    fn response_decoding_rejects_unknown_versions_and_missing_values() {
        let unknown = serde_json::to_vec(&json!({
            "api_version": "st3.future.v9",
            "value": {}
        }))
        .unwrap();
        assert!(
            decode_api_response::<Value>(&unknown)
                .unwrap_err()
                .to_string()
                .contains("unsupported version")
        );

        let missing = serde_json::to_vec(&json!({"api_version": "st3.client.v0"})).unwrap();
        assert!(
            decode_api_response::<Value>(&missing)
                .unwrap_err()
                .to_string()
                .contains("has no value")
        );
    }

    fn fast_client(endpoint: Endpoint) -> Client {
        let deadlines = ClientDeadlines {
            connect: Duration::from_millis(20),
            request: Duration::from_millis(30),
            bulk: Duration::from_millis(40),
            event: Duration::from_millis(50),
            terminal_handshake: Duration::from_millis(30),
        };
        Client {
            endpoint,
            http: fractal_tls::client_builder()
                .connect_timeout(deadlines.connect)
                .build()
                .unwrap(),
            deadlines,
            person: None,
            outage_wait: Duration::ZERO,
            announce_outage_wait: false,
            follow_retry: None,
            follow_test: None,
        }
    }

    #[test]
    fn claim_socket_permission_denial_is_not_a_restart_outage() {
        for errno in [libc::EPERM, libc::EACCES] {
            let outage = DaemonUnreachable::connect_io("/tmp/st.sock", &std::io::Error::from_raw_os_error(errno));
            assert!(outage.permission_denied());
            assert!(outage.local_connect_defect());
            assert_eq!(outage.socket_os_error(), Some(errno));
            assert!(outage.summary().contains("was denied"));
            assert!(!outage.summary().contains("restarting"));
        }
        let outage = DaemonUnreachable::connect_io("/tmp/st.sock", &std::io::Error::from_raw_os_error(libc::ECONNREFUSED));
        assert!(!outage.permission_denied());
        assert!(!outage.local_connect_defect());
        assert_eq!(outage.phase(), OutagePhase::Connect);
        let invalid_path = DaemonUnreachable::connect_io("/tmp/st.sock", &std::io::Error::from_raw_os_error(libc::ENAMETOOLONG));
        assert!(invalid_path.local_connect_defect());
        assert_eq!(invalid_path.socket_os_error(), Some(libc::ENAMETOOLONG));
    }

    #[tokio::test(start_paused = true)]
    async fn claim_socket_access_defects_skip_wait_and_follow_but_pressure_keeps_existing_wait() {
        for errno in [libc::EPERM, libc::EACCES, libc::EINVAL, libc::ENAMETOOLONG,
            libc::ENOTDIR, libc::ENOTSOCK, libc::ELOOP] {
            for follow in [false, true] {
                let mut client = Client::scripted_follow_test(vec![
                    ("/v1/test".into(), FollowTestReply::ConnectError(errno)),
                ]).with_outage_wait(Duration::from_secs(30), false);
                if follow { client = client.with_follow_retry(); }
                let started = tokio::time::Instant::now();
                let error = client.get::<Value>("/v1/test").await.unwrap_err();
                assert_eq!(daemon_unreachable(&error).unwrap().socket_os_error(), Some(errno));
                assert_eq!(client.follow_test_result().0.len(), 1);
                assert_eq!(started.elapsed(), Duration::ZERO);
            }
        }
        for errno in [libc::EMFILE, libc::ENFILE, libc::ENOMEM, libc::ENOBUFS, libc::EIO,
            libc::ENOENT, libc::ECONNREFUSED, libc::EINTR, libc::EAGAIN, libc::ETIMEDOUT] {
            for follow in [false, true] {
                let mut client = Client::scripted_follow_test(vec![
                    ("/v1/test".into(), FollowTestReply::ConnectError(errno)),
                    ("/v1/test".into(), FollowTestReply::Value(json!({"recovered": true}))),
                ]).with_outage_wait(Duration::from_secs(30), false);
                if follow { client = client.with_follow_retry(); }
                let value = client.get::<Value>("/v1/test").await.unwrap();
                assert_eq!(value, json!({"recovered": true}));
                let (requests, _) = client.follow_test_result();
                assert_eq!(requests.len(), 2);
                assert!(requests[1].1 > requests[0].1, "existing backoff was skipped for errno {errno}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn claim_socket_path_defect_is_not_hidden_by_a_live_startup() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("loop");
        std::os::unix::fs::symlink("loop", &socket).unwrap();
        let _startup = crate::startup::Startup::begin(&socket).unwrap();
        let client = Client::unix(&socket).with_outage_wait(Duration::from_secs(30), false);
        let error = tokio::time::timeout(Duration::from_secs(1), client.get::<Value>("/v1/health"))
            .await.expect("a local path defect was hidden by startup wait").unwrap_err();
        let outage = daemon_unreachable(&error).unwrap();
        assert_eq!(outage.socket_os_error(), Some(libc::ELOOP));
        assert!(outage.local_connect_defect());
        assert!(!outage.starting);
        assert!(outage.summary().contains("inspect the socket path"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_socket_no_daemon_holds_says_the_daemon_may_listen_elsewhere() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("st3.sock");
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        let refused = std::io::Error::from_raw_os_error(libc::ECONNREFUSED);
        let outage = || DaemonUnreachable::connect_io(socket.display().to_string(), &refused);
        // No daemon ever observed startup here: refused, as before.
        assert!(!outage().summary().contains("another socket"), "{}", outage().summary());
        {
            let startup = crate::startup::Startup::begin(&socket).unwrap();
            startup.serving();
            // A daemon holds it: a restart or a slow accept, not a socket left behind.
            assert!(!outage().summary().contains("another socket"), "{}", outage().summary());
        }
        // That daemon has exited and nothing holds the socket.
        let summary = outage().summary();
        assert!(summary.contains("it may be restarting; no daemon holds this socket now"), "{summary}");
        assert!(summary.contains("`socket` in config.toml or ST3_ENDPOINT"), "{summary}");
        let waited = outage().after(Duration::from_secs(30)).to_string();
        assert!(waited.contains("restarting or stopped; no daemon holds this socket now"), "{waited}");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn interactive_startup_fails_promptly_but_drivers_keep_a_connect_outage() {
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("api.sock");
        let startup = crate::startup::Startup::begin(&socket).unwrap();
        startup.phase("full-replay/resources");
        let interactive = Client::unix(&socket).with_outage_wait(Duration::from_secs(600), true);
        let error = tokio::time::timeout(
            Duration::from_secs(1),
            interactive.get::<serde_json::Value>("/v1/health"),
        )
        .await
        .unwrap()
        .unwrap_err();
        let outage = daemon_unreachable(&error).unwrap();
        assert_eq!(outage.phase(), OutagePhase::Connect);
        assert!(outage.summary().contains("daemon starting"));
        assert!(outage.summary().contains("full-replay/resources"));
        let error = Client::unix(&socket)
            .get::<serde_json::Value>("/v1/health")
            .await
            .unwrap_err();
        assert_eq!(
            daemon_unreachable(&error).unwrap().phase(),
            OutagePhase::Connect
        );
    }

    #[test]
    fn request_classes_have_distinct_bounded_deadlines() {
        let deadlines = ClientDeadlines::default();
        for path in [
            "/v1/internal/replication/revision",
            "/v1/internal/replication/shard/messages/revision",
            "/v1/internal/replication/shard/messages/peers/revision",
        ] {
            assert_eq!(request_deadline(path, deadlines), Duration::MAX);
        }
        assert_eq!(
            request_deadline("/v1/status", deadlines),
            deadlines.request
        );
        assert_eq!(
            request_deadline("/v1/events?wait=true&timeout_ms=30000", deadlines),
            Duration::from_secs(35)
        );
        assert_eq!(
            request_deadline("/v1/internal/replication/export", deadlines),
            Duration::from_secs(120)
        );
        for path in ["/v1/doctor", "/v1/doctor?verbose=true"] {
            assert_eq!(request_deadline(path, deadlines), deadlines.bulk);
        }
        for path in [
            "/v1/doctors",
            "/v1/doctor/checks",
            "/v1/doctor-extra?verbose=true",
        ] {
            assert_eq!(request_deadline(path, deadlines), deadlines.request);
        }
    }

    #[tokio::test]
    async fn a_stalled_unix_response_fails_with_a_retryable_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
        let error = fast_client(Endpoint::Unix(socket))
            .get::<Value>("/v1/status")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("request and response"));
        assert!(error.contains("retry the command"));
        server.abort();
    }

    fn assert_plain_outage(error: &anyhow::Error, phase: OutagePhase) {
        let outage = daemon_unreachable(error).expect("the error is a daemon outage");
        assert_eq!(outage.phase(), phase);
        let message = format!("{error:#}");
        assert!(message.contains("st daemon"), "{message}");
        assert!(message.contains("restarting"), "{message}");
        assert!(!message.contains("st up"), "{message}");
    }

    #[tokio::test(start_paused = true)]
    async fn follow_connect_outages_stop_after_five_minutes() {
        let mut retry = FollowRetry::default();
        let error = DaemonUnreachable::connect("fixture", "connection refused").into();
        let (pause, message) = retry.failed(&error, tokio::time::Instant::now()).unwrap();
        assert!((Duration::from_millis(50)..=Duration::from_millis(150)).contains(&pause));
        assert!(message.unwrap().contains("follow gap"));
        tokio::time::advance(FOLLOW_OUTAGE_LIMIT).await;
        let error = retry.failed(&error, tokio::time::Instant::now()).unwrap_err();
        assert!(error.to_string().contains("was not reachable for 300s"));
    }

    #[tokio::test]
    async fn follow_retry_does_not_repeat_a_write_that_times_out() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        let client = fast_client(Endpoint::Unix(socket)).with_follow_retry();
        let error = tokio::time::timeout(
            Duration::from_secs(1),
            client.post::<_, Value>("/v1/test", &json!({"mutation": true})),
        )
        .await
        .expect("follow retry repeated a write")
        .unwrap_err();
        assert!(daemon_did_not_answer(&error));
        server.abort();
    }

    #[tokio::test]
    async fn an_absent_or_refusing_daemon_is_one_plain_outage() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let absent = Client::unix(&socket)
            .get::<Value>("/v1/status")
            .await
            .unwrap_err();
        assert_plain_outage(&absent, OutagePhase::Connect);
        assert!(format!("{absent:#}").contains("socket does not exist"));

        // A daemon that exited leaves its socket file behind until the next one binds it.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        let refused = Client::unix(&socket)
            .post::<_, Value>("/v1/claims", &json!({}))
            .await
            .unwrap_err();
        assert_plain_outage(&refused, OutagePhase::Connect);
        assert!(format!("{refused:#}").contains("connection refused"));

        // Hold the port without listening on it: a connection is refused, and no test running
        // at the same time can bind the port and answer in the meantime.
        let reserved = tokio::net::TcpSocket::new_v4().unwrap();
        reserved.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = reserved.local_addr().unwrap();
        let http = fast_client(Endpoint::Http(format!("http://{address}")))
            .get::<Value>("/v1/status")
            .await
            .unwrap_err();
        assert_plain_outage(&http, OutagePhase::Connect);
        drop(reserved);
    }

    #[test]
    fn restart_retries_are_spread_around_their_pause() {
        let pause = Duration::from_millis(400);
        let pauses = (0..64).map(|_| jittered(pause)).collect::<Vec<_>>();
        assert!(pauses.iter().all(|jittered| {
            (Duration::from_millis(200)..=Duration::from_millis(600)).contains(jittered)
        }));
        assert!(
            pauses
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                > 8
        );
    }

    #[test]
    fn driver_retry_timeout_sequence_has_bounded_jitter() {
        let error = deadline_error("test", "GET /v1/work", Duration::from_secs(30));
        let mut retry = DriverRetry::default();
        for seconds in [1, 2, 4, 8, 16, 30, 30, 30] {
            assert_eq!(driver_retry_base(retry.failures), Duration::from_secs(seconds));
            let base = Duration::from_secs(seconds);
            let pause = retry.failed(&error);
            assert!((base / 2..=(base * 3 / 2).min(Duration::from_secs(30))).contains(&pause));
        }
    }
    #[test]
    fn mailbox_bind_retries_only_transient_authority_failures() {
        for code in [
            "internal",
            "database-busy",
            "database-locked",
            "mailbox-session-starting",
            "mailbox-authority-unavailable",
            "mailbox-runtime-indeterminate",
        ] {
            assert!(retryable_mailbox_bind_code(code), "{code}");
        }
        for code in ["stale-mailbox-session", "unbound-mailbox", "forbidden"] {
            assert!(!retryable_mailbox_bind_code(code), "{code}");
        }
    }

    #[test]
    fn driver_retry_typed_conflict_uses_the_timeout_curve() {
        let error = api_error(409, br#"{"code":"conflict","message":"fixture refusal","details":{}}"#);
        assert_eq!(api_error_code(&error), Some("conflict"));
        assert!(daemon_unreachable(&error).is_none());
        let mut retry = DriverRetry::default();
        for (failures, seconds) in [1, 2, 4, 8, 16, 30, 30].into_iter().enumerate() {
            let base = Duration::from_secs(seconds);
            let pause = retry.failed(&error);
            assert!((base / 2..=(base * 3 / 2).min(Duration::from_secs(30))).contains(&pause));
            assert_eq!(retry.failures, failures as u32 + 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn mailbox_retry_three_upgraded_stream_failures_keep_the_original_curve() {
        let mut retry = MailboxRetry::default();
        let started = tokio::time::Instant::now();
        for _ in 0..3 {
            retry.begin_attempt();
            retry.upgraded();
            // A snapshot error can close the accepted connection before its first frame.
            let pause = retry.failed(&anyhow::anyhow!("stream ended before its first frame"));
            assert!((Duration::from_millis(500)..=Duration::from_millis(1500)).contains(&pause));
            assert_eq!(retry.opening.failures, 0);
            tokio::time::advance(pause).await;
        }
        assert!(started.elapsed() <= Duration::from_millis(4500));
    }

    #[test]
    fn mailbox_retry_open_and_handshake_failures_keep_the_exponential_and_refusal_curves() {
        let failures = [
            deadline_error("fixture", "mailbox handshake", Duration::from_secs(15)),
            api_error(503, br#"{"code":"internal","message":"handshake refused","details":{}}"#),
        ];
        for error in failures {
            let mut retry = MailboxRetry::default();
            for (count, seconds) in [1, 2, 4, 8, 16, 30].into_iter().enumerate() {
                retry.begin_attempt();
                let base = Duration::from_secs(seconds);
                let pause = retry.failed(&error);
                assert!((base / 2..=(base * 3 / 2).min(Duration::from_secs(30))).contains(&pause));
                assert_eq!(retry.opening.failures, count as u32 + 1);
            }
            for errno in [libc::ECONNREFUSED, libc::ENOENT] {
                retry.begin_attempt();
                let refused = DaemonUnreachable::connect_io(
                    "fixture",
                    &std::io::Error::from_raw_os_error(errno),
                );
                let pause = retry.failed(&refused.into());
                assert!((Duration::from_millis(500)..=Duration::from_secs(1)).contains(&pause));
                assert_eq!(retry.opening.failures, 0);
            }
        }
    }

    #[test]
    fn mailbox_retry_upgrade_then_error_preserves_the_next_reopen_base() {
        let mut retry = MailboxRetry::default();
        let error = anyhow::anyhow!("handshake did not answer");
        for _ in 0..2 {
            retry.begin_attempt();
            retry.failed(&error);
        }
        retry.begin_attempt();
        retry.upgraded();
        assert_eq!(retry.opening.failures, 2, "HTTP 101 is not a decoded frame");
        let pause = retry.failed(&anyhow::anyhow!("initial report write failed"));
        assert!((Duration::from_millis(500)..=Duration::from_millis(1500)).contains(&pause));
        assert_eq!(retry.opening.failures, 2);
        retry.begin_attempt();
        let pause = retry.failed(&error);
        assert!((Duration::from_secs(2)..=Duration::from_secs(6)).contains(&pause));
        assert_eq!(retry.opening.failures, 3, "the next open failure used base four");
    }

    #[test]
    fn mailbox_retry_decoded_frame_resets_the_next_reopen_base() {
        let mut retry = MailboxRetry::default();
        let error = anyhow::anyhow!("handshake did not answer");
        for _ in 0..2 {
            retry.begin_attempt();
            retry.failed(&error);
        }
        retry.begin_attempt();
        retry.upgraded();
        retry.received_frame();
        assert_eq!(retry.opening.failures, 0);
        let pause = retry.failed(&anyhow::anyhow!("stream ended after its snapshot"));
        assert!((Duration::from_millis(500)..=Duration::from_millis(1500)).contains(&pause));
        retry.begin_attempt();
        let pause = retry.failed(&error);
        assert!((Duration::from_millis(500)..=Duration::from_millis(1500)).contains(&pause));
        assert_eq!(retry.opening.failures, 1, "the next open failure used base one");
    }

    #[test]
    fn driver_retry_resets_on_first_success() {
        let error = anyhow::anyhow!("request timed out");
        let mut retry = DriverRetry::default();
        for _ in 0..8 { retry.failed(&error); }
        retry.succeeded();
        assert!(retry.ready());
        assert_eq!(retry.failures, 0);
        assert!((Duration::from_millis(500)..=Duration::from_millis(1500)).contains(&retry.failed(&error)));
    }

    #[test]
    fn driver_retry_refused_socket_stays_on_restart_floor() {
        for errno in [libc::ECONNREFUSED, libc::ENOENT] {
            let mut retry = DriverRetry::default();
            for _ in 0..8 { retry.failed(&anyhow::anyhow!("timeout")); }
            let error = DaemonUnreachable::connect_io("test", &std::io::Error::from_raw_os_error(errno));
            for _ in 0..8 {
                let pause = retry.failed(&error.clone().into());
                assert!((Duration::from_millis(500)..=Duration::from_secs(1)).contains(&pause));
            }
            assert_eq!(retry.failures, 0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn driver_retry_waits_until_due_without_blocking_other_work() {
        let mut retry = DriverRetry::default();
        let pause = retry.failed(&deadline_error("test", "response", Duration::from_secs(30)));
        assert!(!retry.ready());
        tokio::time::advance(pause - Duration::from_millis(1)).await;
        assert!(!retry.ready());
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(retry.ready());
        retry.failed(&anyhow::anyhow!("timeout"));
        retry.succeeded();
        assert!(retry.ready());
    }

    #[tokio::test(start_paused = true)]
    async fn driver_retry_cancelled_tick_preserves_the_pending_attempt() {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.tick().await;
        let mut retry = DriverRetry::default();
        for _ in 0..6 {
            retry.failed(&anyhow::anyhow!("response timeout"));
        }
        let due = retry.retry_at;
        // A different select branch can cancel this wait; it must not consume the retry.
        assert!(tokio::time::timeout(
            Duration::from_millis(10),
            retry.tick(&mut interval),
        )
        .await
        .is_err());
        assert_eq!(retry.retry_at, due);
        assert_eq!(retry.failures, 6);
        assert!(!retry.ready());
        retry.tick(&mut interval).await;
        assert!(retry.ready());
        assert_eq!(retry.retry_at, None);
        assert_eq!(retry.failures, 6);
    }

    #[tokio::test(start_paused = true)]
    async fn driver_retry_stays_inside_known_lease_margin() {
        let mut retry = DriverRetry::default();
        retry.lease_margin(Duration::from_secs(20));
        let error = deadline_error("test", "response", Duration::from_secs(30));
        for _ in 0..8 {
            assert!(retry.failed(&error) <= Duration::from_secs(10));
        }
        tokio::time::advance(Duration::from_secs(18)).await;
        assert!(retry.failed(&error) <= Duration::from_secs(1));
        retry.succeeded();
        assert!(retry.failed(&error) <= Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn driver_retry_keeps_idle_ticks_and_other_successes_from_clearing_failure() {
        let mut renewal = DriverRetry::default();
        let mut control = DriverRetry::default();
        let error = deadline_error("test", "response", Duration::from_secs(30));
        for _ in 0..6 { renewal.failed(&error); }
        let due = renewal.retry_at.unwrap();
        for _ in 0..10 {
            // A control tick can succeed while renewal is not due or has no scheduled minute.
            control.succeeded();
            assert!(!renewal.ready());
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(renewal.failures, 6);
        assert_eq!(renewal.retry_at, Some(due));
        assert!(control.ready(), "unrelated delivery and control work stays runnable");
        tokio::time::advance(Duration::from_secs(30)).await;
        assert!(renewal.ready());
        renewal.succeeded();
        assert_eq!(renewal.failures, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn driver_retry_refused_wakes_between_regular_ticks() {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        let mut retry = DriverRetry::default();
        retry.tick(&mut interval).await;
        tokio::time::advance(Duration::from_millis(750)).await;
        let failed_at = tokio::time::Instant::now();
        let error = DaemonUnreachable::connect_io("test", &std::io::Error::from_raw_os_error(libc::ECONNREFUSED));
        let pause = retry.failed(&error.into());
        // The regular tick at one second must not round the retry to two seconds.
        loop {
            retry.tick(&mut interval).await;
            if retry.ready() { break; }
        }
        // Tokio rounds sub-millisecond deadlines up to its next timer tick.
        assert!(failed_at.elapsed() >= pause, "a retry must not wake early");
        assert!(failed_at.elapsed() <= pause + Duration::from_millis(1));
        assert!(failed_at.elapsed() <= Duration::from_secs(1));
        let after_retry = tokio::time::Instant::now();
        retry.tick(&mut interval).await;
        assert!(after_retry.elapsed() > Duration::ZERO, "a consumed retry cannot busy-loop");
    }

    #[test]
    fn resume_settles_are_spread_across_the_window() {
        let pauses = (0..256).map(|_| resume_settle_pause()).collect::<Vec<_>>();
        assert!(pauses.iter().all(|pause| *pause < RESUME_SETTLE));
        assert!(pauses.iter().any(|pause| *pause < RESUME_SETTLE / 4));
        assert!(pauses.iter().any(|pause| *pause > RESUME_SETTLE * 3 / 4));
    }

    #[tokio::test]
    async fn an_outage_wait_ends_by_saying_how_long_it_waited_and_that_nothing_was_sent() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let started = tokio::time::Instant::now();
        let error = Client::unix(&socket)
            .with_outage_wait(Duration::from_millis(300), false)
            .post::<_, Value>("/v1/claims", &json!({}))
            .await
            .unwrap_err();
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert_plain_outage(&error, OutagePhase::Connect);
        let message = format!("{error:#}");
        assert!(message.contains("was not reachable for 0s"), "{message}");
        assert!(message.contains("Nothing was sent"), "{message}");
    }

    #[tokio::test]
    async fn default_discovery_retries_a_legacy_daemon_restored_during_the_wait() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let directory = tempfile::tempdir().unwrap();
        let primary = directory.path().join("fractal.sock");
        let legacy = directory.path().join("st3.sock");
        let discovery = fractal_client::UnixSocketDiscovery::Defaults {
            runtime: primary.clone(),
            published: primary.clone(),
        };
        assert_eq!(discovery.resolve(), primary);
        let client = Client::new(Endpoint::DiscoveredUnix(discovery))
            .with_outage_wait(Duration::from_secs(2), false);
        let request = tokio::spawn(async move { client.get::<usize>("/v1/test").await });
        tokio::time::sleep(Duration::from_millis(150)).await;
        let listener = UnixListener::bind(&legacy).unwrap();
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = [0; 4096];
                if stream.read(&mut bytes).await.unwrap() == 0 {
                    continue; // Discovery probes do not issue an HTTP request.
                }
                let body = r#"{"api_version":"st3.v1","value":42}"#;
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len(),
                ).as_bytes()).await.unwrap();
                break;
            }
        });
        assert_eq!(request.await.unwrap().unwrap(), 42);
        server.await.unwrap();
        assert!(!primary.exists());
        assert!(Client::unix(primary).with_outage_wait(Duration::from_millis(50), false)
            .get::<usize>("/v1/test").await.is_err());
    }

    #[tokio::test]
    async fn a_request_the_daemon_dropped_is_repeated_only_when_it_is_a_read() {
        use tokio::io::AsyncReadExt as _;

        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let server_accepted = accepted.clone();
        // Every connection is read and then closed without an answer, as by a daemon that exits.
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                server_accepted.fetch_add(1, Ordering::SeqCst);
                let mut request = [0_u8; 4096];
                let _ = stream.read(&mut request).await;
            }
        });
        let client = Client::unix(&socket).with_outage_wait(Duration::from_millis(500), false);
        let post = client
            .post::<_, Value>("/v1/claims", &json!({}))
            .await
            .unwrap_err();
        assert_plain_outage(&post, OutagePhase::Response);
        assert_eq!(accepted.load(Ordering::SeqCst), 1, "a POST was repeated");

        let get = client.get::<Value>("/v1/status").await.unwrap_err();
        assert_plain_outage(&get, OutagePhase::Response);
        assert!(format!("{get:#}").contains("may or may not have been applied"));
        assert!(
            accepted.load(Ordering::SeqCst) > 2,
            "a GET was not repeated"
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_short_unix_response_reports_incomplete_body_before_json_decode() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"api_version\":\"st3.v1\"",
                )
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
        });
        let error = Client::unix(&socket)
            .get::<Value>("/v1/messages/page")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("incomplete HTTP response"), "{error}");
        assert!(error.contains("expected 100 body bytes"), "{error}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_stalled_http_response_fails_with_a_retryable_deadline() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
        });
        let error = fast_client(Endpoint::Http(format!("http://{address}")))
            .get::<Value>("/v1/status")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("request"));
        assert!(error.contains("retry the command"));
        server.abort();
    }

    #[test]
    fn an_explicit_page_cursor_is_never_treated_as_a_first_page() {
        assert!(!request_has_page_cursor("/v1/client/work"));
        assert!(!request_has_page_cursor("/v1/client/work?limit=50"));
        assert!(request_has_page_cursor(
            "/v1/client/work?limit=50&cursor=page%2Fnext"
        ));
    }

    #[allow(clippy::result_large_err)]
    #[tokio::test]
    async fn the_unix_terminal_transport_completes_a_real_websocket_handshake() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let observed = Arc::new(Mutex::new(None));
        let server_observed = observed.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut websocket = tokio_tungstenite::accept_hdr_async(
                stream,
                move |request: &Request, mut response: Response| {
                    *server_observed.lock().unwrap() = Some((
                        request.uri().path().to_owned(),
                        request
                            .headers()
                            .get("Sec-WebSocket-Protocol")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
                    ));
                    response
                        .headers_mut()
                        .insert("Sec-WebSocket-Protocol", "fractal.terminal.v1".parse().unwrap());
                    Ok(response)
                },
            )
            .await
            .unwrap();
            websocket.close(None).await.unwrap();
        });

        Client::unix(&socket)
            .proxy_terminal("demo", "/v1/pty/agent%2Fdemo/attach")
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(
            *observed.lock().unwrap(),
            Some((
                "/v1/pty/agent%2Fdemo/attach".into(),
                Some("fractal.terminal.v1".into())
            ))
        );
    }

    #[allow(clippy::result_large_err)]
    #[tokio::test]
    async fn terminal_socket_eof_restores_and_sanitizes_the_callers_tty() {
        use std::fs::File;
        use std::io::Read as _;
        use std::os::fd::{AsRawFd as _, FromRawFd as _};

        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("st3.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut websocket = tokio_tungstenite::accept_hdr_async(
                stream,
                |_request: &Request, mut response: Response| {
                    response
                        .headers_mut()
                        .insert("Sec-WebSocket-Protocol", "fractal.terminal.v1".parse().unwrap());
                    Ok(response)
                },
            )
            .await
            .unwrap();
            websocket.close(None).await.unwrap();
        });

        let mut master_fd = -1;
        let mut slave_fd = -1;
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master_fd,
                    &mut slave_fd,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        let mut master = unsafe { File::from_raw_fd(master_fd) };
        let slave = unsafe { File::from_raw_fd(slave_fd) };
        let mut original = unsafe { std::mem::zeroed::<libc::termios>() };
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut original) },
            0
        );

        let stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
        let request = terminal_request("ws://localhost/v1/terminal-eof").unwrap();
        let (websocket, _) = tokio_tungstenite::client_async(request, stream)
            .await
            .unwrap();
        let io = ClientIo {
            stdin: slave.as_raw_fd(),
            stdout: slave.as_raw_fd(),
            stderr: slave.as_raw_fd(),
        };
        // macOS can discard unread PTY output when the final slave descriptor closes.
        let output_reader = std::thread::spawn(move || {
            let mut output = Vec::new();
            if let Err(error) = master.read_to_end(&mut output) {
                assert_eq!(error.raw_os_error(), Some(libc::EIO));
            }
            output
        });
        proxy_websocket_with_io("demo", websocket, io)
            .await
            .unwrap();

        let mut restored = unsafe { std::mem::zeroed::<libc::termios>() };
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut restored) },
            0
        );
        assert_eq!(restored.c_iflag, original.c_iflag);
        assert_eq!(restored.c_oflag, original.c_oflag);
        assert_eq!(restored.c_cflag, original.c_cflag);
        // macOS may set PENDIN while processing the queued PTY input. It is a kernel-owned
        // pending-input bit, not a terminal mode changed by the attachment.
        #[cfg(target_os = "macos")]
        assert_eq!(
            restored.c_lflag & !libc::PENDIN,
            original.c_lflag & !libc::PENDIN
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(restored.c_lflag, original.c_lflag);

        drop(slave);
        let output = output_reader.join().unwrap();
        assert!(
            output
                .windows(TERMINAL_SANITIZE.len())
                .any(|window| window == TERMINAL_SANITIZE.as_bytes()),
            "terminal sanitizer missing from EOF output: {output:?}"
        );
        let final_sanitize = output
            .windows(TERMINAL_SANITIZE.len())
            .rposition(|window| window == TERMINAL_SANITIZE.as_bytes())
            .expect("the final terminal sanitizer is present");
        let after_sanitize = &output[final_sanitize + TERMINAL_SANITIZE.len()..];
        assert!(
            after_sanitize.starts_with(CURSOR_TO_BOTTOM.as_bytes())
                && after_sanitize.ends_with(b"\n"),
            "terminal cleanup did not return the prompt below stale content: {output:?}"
        );
        server.await.unwrap();
    }

    #[allow(clippy::result_large_err)]
    #[tokio::test]
    async fn the_http_terminal_transport_completes_a_real_websocket_handshake() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let observed = Arc::new(Mutex::new(None));
        let server_observed = observed.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut websocket = tokio_tungstenite::accept_hdr_async(
                stream,
                move |request: &Request, mut response: Response| {
                    *server_observed.lock().unwrap() = Some((
                        request.uri().path().to_owned(),
                        request
                            .headers()
                            .get("Sec-WebSocket-Protocol")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
                    ));
                    response
                        .headers_mut()
                        .insert("Sec-WebSocket-Protocol", "fractal.terminal.v1".parse().unwrap());
                    Ok(response)
                },
            )
            .await
            .unwrap();
            websocket.close(None).await.unwrap();
        });

        Client::new(Endpoint::Http(format!("http://{address}")))
            .proxy_terminal("demo", "/v1/pty/agent%2Fdemo/attach")
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(
            *observed.lock().unwrap(),
            Some((
                "/v1/pty/agent%2Fdemo/attach".into(),
                Some("fractal.terminal.v1".into())
            ))
        );
    }

    fn pty_session(
        root: &Path,
        runtime_id: &str,
        created_at: &str,
    ) -> std::thread::JoinHandle<Vec<u8>> {
        pty_session_with_tail(
            root,
            runtime_id,
            created_at,
            pty_core::protocol::encode_exit(0),
            false,
        )
    }

    fn pty_session_with_tail(
        root: &Path,
        runtime_id: &str,
        created_at: &str,
        tail: Vec<u8>,
        close: bool,
    ) -> std::thread::JoinHandle<Vec<u8>> {
        use std::io::{Read as _, Write as _};
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(
            root.join(format!("{runtime_id}.json")),
            json!({ "createdAt": created_at }).to_string(),
        )
        .unwrap();
        let listener =
            std::os::unix::net::UnixListener::bind(root.join(format!("{runtime_id}.sock")))
                .unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut received = Vec::new();
            let mut reader = pty_core::protocol::PacketReader::new();
            let mut bytes = [0_u8; 4096];
            loop {
                let count = stream.read(&mut bytes).unwrap_or(0);
                if count == 0 {
                    return received;
                }
                received.extend_from_slice(&bytes[..count]);
                let packets = reader.feed(&bytes[..count]).unwrap();
                if packets
                    .iter()
                    .any(|packet| packet.type_ == pty_core::protocol::MessageType::Attach)
                {
                    stream
                        .write_all(&pty_core::protocol::encode_screen(b"straight from the pty"))
                        .unwrap();
                    stream.write_all(&tail).unwrap();
                    if close {
                        return received;
                    }
                }
            }
        })
    }

    fn silent_io() -> (ClientIo, std::fs::File, std::fs::File) {
        use std::os::fd::AsRawFd as _;
        let input = std::fs::File::open("/dev/null").unwrap();
        let output = tempfile::tempfile().unwrap();
        let io = ClientIo {
            stdin: input.as_raw_fd(),
            stdout: output.as_raw_fd(),
            stderr: output.as_raw_fd(),
        };
        (io, input, output)
    }

    #[tokio::test]
    async fn a_local_terminal_attaches_to_its_pty_session_without_the_daemon() {
        use std::io::{Read as _, Seek as _};
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("pty");
        let session = pty_session(&root, "worker", "2026-09-29T08:00:00.000Z");
        let terminal = LocalTerminal {
            subject: "agent/worker".into(),
            runtime_id: "worker".into(),
            // The stand-in session is served by this process.
            incarnation_id: format!("{}:2026-09-29T08:00:00.000Z", std::process::id()),
            pty_root: root,
        };
        let (io, _input, mut output) = silent_io();

        let exit = attach_local_terminal_with_io(&terminal, io).await.unwrap();

        assert_eq!(exit, 0);
        let received = session.join().unwrap();
        let packets = pty_core::protocol::PacketReader::new()
            .feed(&received)
            .unwrap();
        assert_eq!(
            packets.first().map(|packet| packet.type_),
            Some(pty_core::protocol::MessageType::Attach),
            "the client must open with ATTACH: {received:?}"
        );
        let mut shown = String::new();
        output.rewind().unwrap();
        output.read_to_string(&mut shown).unwrap();
        assert!(shown.contains("straight from the pty"), "{shown:?}");
    }

    #[tokio::test]
    async fn a_local_attachment_loss_never_claims_that_the_child_exited() {
        use std::io::{Read as _, Seek as _};
        for tail in [Vec::new(), vec![12, 0, 0], vec![12, 0, 0, 0, 1, 0]] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("pty");
            let session = pty_session_with_tail(
                &root,
                "worker",
                "2026-09-29T08:00:00.000Z",
                tail.clone(),
                true,
            );
            let terminal = LocalTerminal {
                subject: "agent/worker".into(),
                runtime_id: "worker".into(),
                incarnation_id: format!("{}:2026-09-29T08:00:00.000Z", std::process::id()),
                pty_root: root,
            };
            let (io, _input, mut output) = silent_io();
            let exit = attach_local_terminal_with_io(&terminal, io).await.unwrap();
            session.join().unwrap();
            let mut shown = String::new();
            output.rewind().unwrap();
            output.read_to_string(&mut shown).unwrap();
            assert_eq!(exit, 1, "attachment tail {tail:?}: {shown:?}");
            assert!(shown.contains("connection lost"), "{shown:?}");
            assert!(!shown.contains("session ended"), "{shown:?}");
            assert!(!shown.contains("exited with code"), "{shown:?}");
            if tail.len() == 6 {
                assert!(shown.contains("client too slow"), "{shown:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_local_attach_sends_nothing_to_a_pty_session_of_another_incarnation() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("pty");
        // The session was replaced after st observed it: same path, new start.
        let session = pty_session(&root, "worker", "2026-09-29T09:30:00.000Z");
        let terminal = LocalTerminal {
            subject: "agent/worker".into(),
            runtime_id: "worker".into(),
            incarnation_id: format!("{}:2026-09-29T08:00:00.000Z", std::process::id()),
            pty_root: root,
        };
        let (io, _input, _output) = silent_io();

        let error = attach_local_terminal_with_io(&terminal, io)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("changed incarnation"), "{error}");
        assert!(
            session.join().unwrap().is_empty(),
            "a fenced-out session must receive nothing"
        );
    }

    #[tokio::test]
    async fn an_attach_without_st_reaches_the_pty_session_its_registry_names() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("pty");
        let session = pty_session(&root, "worker", "2026-09-29T08:00:00.000Z");
        let tagged = TaggedPtySession {
            runtime_id: "worker".into(),
            created_at: "2026-09-29T08:00:00.000Z".into(),
            // The stand-in session is served by this process.
            pid: std::process::id() as i32,
        };
        let (io, _input, _output) = silent_io();

        let exit = attach_unconsulted_terminal_with_io(&root, "agent/worker", &tagged, io)
            .await
            .unwrap();

        assert_eq!(exit, 0);
        assert!(!session.join().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_attach_without_st_sends_nothing_to_a_socket_another_process_serves() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("pty");
        let session = pty_session(&root, "worker", "2026-09-29T08:00:00.000Z");
        // The registry named another PTY daemon; a replacement now serves the same path.
        let tagged = TaggedPtySession {
            runtime_id: "worker".into(),
            created_at: "2026-09-29T08:00:00.000Z".into(),
            pid: std::process::id() as i32 + 1,
        };
        let (io, _input, _output) = silent_io();

        let error = attach_unconsulted_terminal_with_io(&root, "agent/worker", &tagged, io)
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("changed"), "{error}");
        assert!(
            session.join().unwrap().is_empty(),
            "a session the registry did not name must receive nothing"
        );
    }
}

#[cfg(test)]
mod absent_route_tests {
    use super::*;

    /// Only Axum's empty 404 says a route is absent; a 404 with any body comes from a route that
    /// exists, and another status is not about routes.
    #[test]
    fn only_an_empty_404_is_an_absent_route() {
        // Through the decoder that builds the error from the answer's bytes.
        let answer = |status, body: &[u8]| api_error(status, body);
        assert!(is_absent_route(&answer(404, b"")));
        assert!(!is_absent_route(&answer(404, b"not json")));
        assert!(!is_absent_route(&answer(404, b"  \n")), "a body of whitespace is still a body");
        assert!(!is_absent_route(&answer(500, b"")));
        assert!(!is_absent_route(&anyhow::anyhow!("another failure")));
    }

}
