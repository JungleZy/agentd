use super::*;

pub type ProcessId = Uuid;

pub(crate) const OUTPUT_LIMIT_BYTES: usize = 256 * 1024;
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Host environment variables used to configure the process manager created by
/// `agentd`.  These names deliberately describe only numeric resource guards.
/// Commands, paths, credentials, and other process inputs are not accepted as
/// part of this configuration surface.
pub const OUTPUT_LIMIT_BYTES_ENV: &str = "AGENTD_EXECUTION_OUTPUT_LIMIT_BYTES";
pub const MAX_OUTPUT_BYTES_ENV: &str = "AGENTD_EXECUTION_MAX_OUTPUT_BYTES";
pub const IDLE_TIMEOUT_MS_ENV: &str = "AGENTD_EXECUTION_IDLE_TIMEOUT_MS";
pub const TOTAL_WAIT_TIMEOUT_MS_ENV: &str = "AGENTD_EXECUTION_TOTAL_WAIT_TIMEOUT_MS";
pub const STOP_TIMEOUT_MS_ENV: &str = "AGENTD_EXECUTION_STOP_TIMEOUT_MS";
pub const OUTPUT_DRAIN_TIMEOUT_MS_ENV: &str = "AGENTD_EXECUTION_OUTPUT_DRAIN_TIMEOUT_MS";

/// The largest output window accepted from host configuration.
pub const MAX_CONFIG_OUTPUT_LIMIT_BYTES: usize = OUTPUT_LIMIT_BYTES;
/// The largest cumulative output guard accepted from host configuration.
pub const MAX_CONFIG_MAX_OUTPUT_BYTES: usize = 1024 * 1024 * 1024;
/// The largest process lifetime or idle timeout accepted from host
/// configuration.
pub const MAX_CONFIG_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
/// The largest shutdown wait accepted from host configuration.
pub const MAX_CONFIG_STOP_TIMEOUT_MS: u64 = 30 * 1000;
/// The largest output drain wait accepted from host configuration.
pub const MAX_CONFIG_OUTPUT_DRAIN_TIMEOUT_MS: u64 = 30 * 1000;

/// A malformed or out-of-range host guard setting.
///
/// The error contains the setting name but never the supplied value.  This
/// keeps callers from accidentally writing configuration values into logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ExecutionGuardsConfigError {
    #[error("invalid execution guard value for {key}")]
    InvalidValue { key: &'static str },
    #[error("execution guard value for {key} is outside the supported range")]
    OutOfRange { key: &'static str },
}

/// Resource limits applied to a managed process.
///
/// The default keeps the behaviour of the original process manager. Retained
/// output is bounded to [`OUTPUT_LIMIT_BYTES`], while the optional hard output,
/// idle, and total wait guards remain disabled until configured explicitly.
/// Durations are represented as integer milliseconds when this value is
/// serialized. Unknown fields are ignored by serde so older configuration
/// files remain usable when newer guards are added.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ExecutionGuards {
    /// Maximum number of bytes retained in the replay window.
    pub output_limit_bytes: usize,
    /// Optional hard cap on bytes read from all output streams. Reaching this
    /// cap requests an idempotent process stop. A zero cap stops on the first
    /// non-empty output chunk.
    #[serde(alias = "output_guard_bytes")]
    pub max_output_bytes: Option<usize>,
    /// Stop a process after this much time without output activity.
    #[serde(with = "optional_duration_millis")]
    pub idle_timeout: Option<Duration>,
    /// Stop a process after this much total runtime. This also bounds a caller
    /// waiting on a process that never exits.
    #[serde(
        alias = "total_timeout",
        alias = "wait_timeout",
        with = "optional_duration_millis"
    )]
    pub total_wait_timeout: Option<Duration>,
    /// Maximum time spent waiting for a child to be reaped during stop.
    #[serde(with = "duration_millis")]
    pub stop_timeout: Duration,
    /// Maximum time spent draining readers after the child exits or is stopped.
    #[serde(with = "duration_millis")]
    pub output_drain_timeout: Duration,
}

impl Default for ExecutionGuards {
    fn default() -> Self {
        Self {
            output_limit_bytes: OUTPUT_LIMIT_BYTES,
            max_output_bytes: None,
            idle_timeout: None,
            total_wait_timeout: None,
            stop_timeout: STOP_TIMEOUT,
            output_drain_timeout: OUTPUT_DRAIN_TIMEOUT,
        }
    }
}

impl ExecutionGuards {
    /// Build guards from a deterministic collection of host configuration
    /// values.
    ///
    /// Only the `AGENTD_EXECUTION_*` keys declared above are considered.
    /// Unknown keys are ignored so a caller can pass a broader configuration
    /// collection without coupling it to this crate.  Values are decimal
    /// integers in bytes or milliseconds.  A zero `max_output_bytes` stops on
    /// the first non-empty output chunk, while zero timeout values stop as soon
    /// as their guard is evaluated.  Omitting a key retains the compatibility
    /// default, including disabled optional guards.
    pub fn from_env_values<I, K, V>(values: I) -> Result<Self, ExecutionGuardsConfigError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut guards = Self::default();
        for (key, value) in values {
            let key = key.as_ref();
            let value = value.as_ref();
            match key {
                OUTPUT_LIMIT_BYTES_ENV => {
                    guards.output_limit_bytes =
                        parse_bounded_usize(key, value, MAX_CONFIG_OUTPUT_LIMIT_BYTES)?;
                }
                MAX_OUTPUT_BYTES_ENV => {
                    guards.max_output_bytes = Some(parse_bounded_usize(
                        key,
                        value,
                        MAX_CONFIG_MAX_OUTPUT_BYTES,
                    )?);
                }
                IDLE_TIMEOUT_MS_ENV => {
                    guards.idle_timeout = Some(Duration::from_millis(parse_bounded_u64(
                        key,
                        value,
                        MAX_CONFIG_TIMEOUT_MS,
                    )?));
                }
                TOTAL_WAIT_TIMEOUT_MS_ENV => {
                    guards.total_wait_timeout = Some(Duration::from_millis(parse_bounded_u64(
                        key,
                        value,
                        MAX_CONFIG_TIMEOUT_MS,
                    )?));
                }
                STOP_TIMEOUT_MS_ENV => {
                    guards.stop_timeout = Duration::from_millis(parse_bounded_u64(
                        key,
                        value,
                        MAX_CONFIG_STOP_TIMEOUT_MS,
                    )?);
                }
                OUTPUT_DRAIN_TIMEOUT_MS_ENV => {
                    guards.output_drain_timeout = Duration::from_millis(parse_bounded_u64(
                        key,
                        value,
                        MAX_CONFIG_OUTPUT_DRAIN_TIMEOUT_MS,
                    )?);
                }
                _ => {}
            }
        }
        Ok(guards)
    }

    /// Load guards from the six dedicated host environment variables.
    ///
    /// Missing or malformed host values fall back to the compatibility
    /// defaults.  This function intentionally does not emit diagnostics.  A
    /// service can therefore opt into these settings without logging values
    /// from its process environment.  Tests and other deterministic callers
    /// should use [`Self::from_env_values`] instead of mutating global
    /// environment state.
    pub fn from_environment() -> Self {
        let keys = [
            OUTPUT_LIMIT_BYTES_ENV,
            MAX_OUTPUT_BYTES_ENV,
            IDLE_TIMEOUT_MS_ENV,
            TOTAL_WAIT_TIMEOUT_MS_ENV,
            STOP_TIMEOUT_MS_ENV,
            OUTPUT_DRAIN_TIMEOUT_MS_ENV,
        ];
        let values = keys
            .into_iter()
            .filter_map(|key| std::env::var(key).ok().map(|value| (key, value)));
        Self::from_env_values(values).unwrap_or_default()
    }

    pub fn with_output_limit_bytes(mut self, output_limit_bytes: usize) -> Self {
        self.output_limit_bytes = output_limit_bytes;
        self
    }

    pub fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = Some(max_output_bytes);
        self
    }

    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = Some(idle_timeout);
        self
    }

    pub fn with_total_wait_timeout(mut self, total_wait_timeout: Duration) -> Self {
        self.total_wait_timeout = Some(total_wait_timeout);
        self
    }

    pub fn with_total_timeout(self, total_timeout: Duration) -> Self {
        self.with_total_wait_timeout(total_timeout)
    }

    pub(crate) fn effective_output_limit_bytes(&self) -> usize {
        self.output_limit_bytes.min(OUTPUT_LIMIT_BYTES)
    }

    pub(crate) fn effective_max_output_bytes(&self) -> Option<usize> {
        self.max_output_bytes
    }

    /// Return the bounded total lifetime guard used by the runtime.
    ///
    /// Callers can construct this value directly, so the environment parser is
    /// not the only input boundary.  Clamp deserialized and programmatic
    /// values here as well so a malformed configuration can never turn a
    /// lifecycle wait into an unbounded one.
    pub(crate) fn effective_total_wait_timeout(&self) -> Option<Duration> {
        self.total_wait_timeout
            .map(|timeout| timeout.min(Duration::from_millis(MAX_CONFIG_TIMEOUT_MS)))
    }

    pub(crate) fn effective_idle_timeout(&self) -> Option<Duration> {
        self.idle_timeout
            .map(|timeout| timeout.min(Duration::from_millis(MAX_CONFIG_TIMEOUT_MS)))
    }

    pub(crate) fn effective_stop_timeout(&self) -> Duration {
        self.stop_timeout
            .min(Duration::from_millis(MAX_CONFIG_STOP_TIMEOUT_MS))
    }

    pub(crate) fn effective_output_drain_timeout(&self) -> Duration {
        self.output_drain_timeout
            .min(Duration::from_millis(MAX_CONFIG_OUTPUT_DRAIN_TIMEOUT_MS))
    }

    /// Set the bounded child-reap timeout used by stop and shutdown.
    pub fn with_stop_timeout(mut self, stop_timeout: Duration) -> Self {
        self.stop_timeout = stop_timeout;
        self
    }

    /// Set the bounded output-drain timeout used after child exit.
    pub fn with_output_drain_timeout(mut self, output_drain_timeout: Duration) -> Self {
        self.output_drain_timeout = output_drain_timeout;
        self
    }
}

fn parse_bounded_u64(
    key: &str,
    value: &str,
    maximum: u64,
) -> Result<u64, ExecutionGuardsConfigError> {
    let value =
        value
            .trim()
            .parse::<u64>()
            .map_err(|_| ExecutionGuardsConfigError::InvalidValue {
                key: config_key(key),
            })?;
    if value > maximum {
        return Err(ExecutionGuardsConfigError::OutOfRange {
            key: config_key(key),
        });
    }
    Ok(value)
}

fn parse_bounded_usize(
    key: &str,
    value: &str,
    maximum: usize,
) -> Result<usize, ExecutionGuardsConfigError> {
    let value = parse_bounded_u64(key, value, maximum as u64)?;
    usize::try_from(value).map_err(|_| ExecutionGuardsConfigError::OutOfRange {
        key: config_key(key),
    })
}

fn config_key(key: &str) -> &'static str {
    match key {
        OUTPUT_LIMIT_BYTES_ENV => OUTPUT_LIMIT_BYTES_ENV,
        MAX_OUTPUT_BYTES_ENV => MAX_OUTPUT_BYTES_ENV,
        IDLE_TIMEOUT_MS_ENV => IDLE_TIMEOUT_MS_ENV,
        TOTAL_WAIT_TIMEOUT_MS_ENV => TOTAL_WAIT_TIMEOUT_MS_ENV,
        STOP_TIMEOUT_MS_ENV => STOP_TIMEOUT_MS_ENV,
        OUTPUT_DRAIN_TIMEOUT_MS_ENV => OUTPUT_DRAIN_TIMEOUT_MS_ENV,
        _ => "AGENTD_EXECUTION_GUARD",
    }
}

mod duration_millis {
    use super::*;

    pub(super) fn serialize<S>(value: &Duration, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_u64(value.as_millis().min(u128::from(u64::MAX)) as u64)
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Duration, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let millis = u64::deserialize(deserializer)?;
        Ok(Duration::from_millis(millis))
    }
}

mod optional_duration_millis {
    use super::*;

    pub(super) fn serialize<S>(value: &Option<Duration>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        value
            .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
            .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Option<Duration>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Option::<u64>::deserialize(deserializer).map(|millis| millis.map(Duration::from_millis))
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum ProcessStatus {
    Starting,
    Running,
    Exited(Option<i32>),
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum GuardTrigger {
    OutputLimit,
    IdleTimeout,
    TotalWaitTimeout,
}

/// A read-only diagnostic view of a managed process.
///
/// This snapshot intentionally contains process identity, lifecycle state, and
/// output accounting only. It never includes environment variables, stdin, or
/// any other input-sensitive process data.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ProcessTreeIdentity {
    pub root_os_pid: Option<u32>,
    pub unix_process_group_id: Option<u32>,
    pub windows_tree_identity: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ProcessSnapshot {
    pub process_id: ProcessId,
    pub run_id: Option<RunId>,
    pub status: ProcessStatus,
    pub is_pty: bool,
    pub os_pid: Option<u32>,
    pub process_tree: ProcessTreeIdentity,
    pub buffered_bytes: usize,
    /// Total bytes observed from all output streams before redaction. This is
    /// a count only and never contains process output or secrets.
    pub total_output_bytes: usize,
    /// Whether bytes have been evicted from the bounded output window.
    pub output_truncated: bool,
    /// The first sequence still available in the bounded output window.
    pub first_sequence: Option<u64>,
    pub last_sequence: u64,
    /// Whether a stop request has been recorded, independent of the terminal
    /// status published to observers.
    pub stop_requested: bool,
    /// Lifecycle checkpoints useful while diagnosing a bounded shutdown.
    pub child_reaped: bool,
    pub readers_done: bool,
    /// A resource guard that requested the terminal stop, if any. This value
    /// intentionally contains no command, path, environment, or output data.
    pub guard_triggered: Option<GuardTrigger>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
    Pty,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutputChunk {
    pub process_id: ProcessId,
    pub run_id: Option<RunId>,
    pub stream: OutputStream,
    pub sequence: u64,
    pub data: Vec<u8>,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub enum ProcessEvent {
    Started {
        process_id: ProcessId,
        run_id: Option<RunId>,
    },
    Output(OutputChunk),
    Exited {
        process_id: ProcessId,
        run_id: Option<RunId>,
        status: ProcessStatus,
    },
}

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("process {0} was not found")]
    NotFound(ProcessId),
    #[error("process command is empty")]
    EmptyCommand,
    #[error("process I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("process stdin is unavailable")]
    StdinUnavailable,
    #[error("process does not have a PTY")]
    PtyUnavailable,
    #[error("PTY operation failed: {0}")]
    Pty(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub rows: u16,
    pub cols: u16,
    pub pixel_width: u16,
    pub pixel_height: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

pub struct TerminalAttachment {
    pub chunks: Vec<OutputChunk>,
    pub status: ProcessStatus,
    pub events: broadcast::Receiver<ProcessEvent>,
}

pub(crate) struct Completion {
    remaining: AtomicUsize,
    done: AtomicBool,
    notify: Notify,
}

impl Completion {
    pub(crate) fn new(remaining: usize) -> Self {
        Self {
            remaining: AtomicUsize::new(remaining),
            done: AtomicBool::new(remaining == 0),
            notify: Notify::new(),
        }
    }

    pub(crate) fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    pub(crate) fn finish_one(&self) {
        loop {
            let current = self.remaining.load(Ordering::Acquire);
            if current == 0 {
                return;
            }
            match self.remaining.compare_exchange(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(1) => {
                    self.done.store(true, Ordering::Release);
                    self.notify.notify_waiters();
                    return;
                }
                Ok(_) => return,
                Err(_) => continue,
            }
        }
    }

    pub(crate) fn cancel(&self) {
        self.remaining.store(0, Ordering::Release);
        self.done.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub(crate) async fn wait(&self) {
        loop {
            if self.is_done() {
                return;
            }
            self.notify.notified().await;
        }
    }
}

pub(crate) enum ProcessStopper {
    Pipe {
        stop: watch::Sender<bool>,
        identity: ProcessTreeIdentity,
    },
    Pty {
        killer: Arc<StdMutex<Box<dyn ChildKiller + Send + Sync>>>,
        identity: ProcessTreeIdentity,
    },
}

pub(crate) enum WaitableChild {
    Pipe {
        child: Box<Child>,
        stop: watch::Receiver<bool>,
    },
    Pty {
        child: Box<dyn PtyChild + Send + Sync>,
    },
}

type SharedPtyMaster = Arc<StdMutex<Option<Box<dyn MasterPty + Send>>>>;

pub(crate) struct ManagedProcess {
    pub(crate) process_id: ProcessId,
    pub(crate) run_id: Option<RunId>,
    pub(crate) stopper: ProcessStopper,
    pub(crate) input: ProcessInput,
    pub(crate) pty_master: Option<SharedPtyMaster>,
    pub(crate) output: Arc<Mutex<VecDeque<OutputChunk>>>,
    pub(crate) next_sequence: AtomicU64,
    pub(crate) status: Arc<Mutex<ProcessStatus>>,
    pub(crate) stop_requested: AtomicBool,
    pub(crate) child_reaped: Completion,
    pub(crate) readers_done: Completion,
    pub(crate) finished: Completion,
    pub(crate) events: broadcast::Sender<ProcessEvent>,
    pub(crate) output_redactor: Option<Arc<StdMutex<OutputRedactor>>>,
    pub(crate) reader_tasks: Mutex<Vec<JoinHandle<()>>>,
    pub(crate) waiter_task: Mutex<Option<JoinHandle<()>>>,
    pub(crate) active_counter: Arc<AtomicUsize>,
    pub(crate) completion_reported: AtomicBool,
    pub(crate) output_truncated: AtomicBool,
    pub(crate) last_sequence: AtomicU64,
    pub(crate) guards: ExecutionGuards,
    pub(crate) total_output_bytes: AtomicUsize,
    pub(crate) started_at: Instant,
    pub(crate) activity_at: StdMutex<Instant>,
    pub(crate) activity_notify: Notify,
    pub(crate) guard_signal: watch::Sender<Option<GuardTrigger>>,
    pub(crate) guard_triggered: StdMutex<Option<GuardTrigger>>,
    pub(crate) guard_task: Mutex<Option<JoinHandle<()>>>,
    /// Serialize stop requests for one process.  A stop initiated by a
    /// resource guard and a concurrent user/shutdown stop must share one
    /// bounded lifecycle instead of racing to kill and finalize independently.
    pub(crate) stop_lock: Mutex<()>,
}

pub(crate) struct OutputRedactor {
    values: Vec<Vec<u8>>,
    max_value_len: usize,
    pending_stdout: Vec<u8>,
    pending_stderr: Vec<u8>,
    pending_pty: Vec<u8>,
}

impl OutputRedactor {
    pub(crate) fn new(values: &[String]) -> Option<Arc<StdMutex<Self>>> {
        let values = values
            .iter()
            .filter(|value| !value.is_empty())
            .map(|value| value.as_bytes().to_vec())
            .collect::<Vec<_>>();
        if values.is_empty() {
            return None;
        }
        let max_value_len = values.iter().map(Vec::len).max().unwrap_or_default();
        Some(Arc::new(StdMutex::new(Self {
            values,
            max_value_len,
            pending_stdout: Vec::new(),
            pending_stderr: Vec::new(),
            pending_pty: Vec::new(),
        })))
    }

    pub(crate) fn redact(&mut self, input: &[u8], stream: OutputStream) -> Vec<u8> {
        let pending = match stream {
            OutputStream::Stdout => &mut self.pending_stdout,
            OutputStream::Stderr => &mut self.pending_stderr,
            OutputStream::Pty => &mut self.pending_pty,
        };
        pending.extend_from_slice(input);
        redact_pending(&self.values, self.max_value_len, pending)
    }

    pub(crate) fn finish(&mut self) -> Vec<(Vec<u8>, OutputStream)> {
        [
            (OutputStream::Stdout, &mut self.pending_stdout),
            (OutputStream::Stderr, &mut self.pending_stderr),
            (OutputStream::Pty, &mut self.pending_pty),
        ]
        .into_iter()
        .filter_map(|(stream, pending)| {
            let mut output = redact_pending(&self.values, self.max_value_len, pending);
            output.append(pending);
            (!output.is_empty()).then_some((output, stream))
        })
        .collect()
    }
}

fn redact_pending(values: &[Vec<u8>], max_value_len: usize, pending: &mut Vec<u8>) -> Vec<u8> {
    let mut output = Vec::new();
    loop {
        let match_position = values
            .iter()
            .filter_map(|value| {
                pending
                    .windows(value.len())
                    .position(|window| window == value.as_slice())
                    .map(|position| (position, value.len()))
            })
            .min_by_key(|(position, _)| *position);
        let Some((position, value_len)) = match_position else {
            let keep = max_value_len.saturating_sub(1);
            if pending.len() > keep {
                let split = pending.len() - keep;
                output.extend(pending.drain(..split));
            }
            break;
        };
        output.extend(pending.drain(..position));
        output.extend_from_slice(b"[REDACTED]");
        pending.drain(..value_len);
    }
    output
}

#[derive(Clone)]
pub(crate) enum ProcessInput {
    Pipe(Arc<Mutex<Option<ChildStdin>>>),
    Pty(Arc<StdMutex<Option<Box<dyn Write + Send>>>>),
}
