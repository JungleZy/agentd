use super::*;

pub type ProcessId = Uuid;

pub(crate) const OUTPUT_LIMIT_BYTES: usize = 256 * 1024;
pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum ProcessStatus {
    Starting,
    Running,
    Exited(Option<i32>),
    Failed,
    Stopped,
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
        pid: Option<u32>,
    },
    Pty {
        killer: Arc<StdMutex<Box<dyn ChildKiller + Send + Sync>>>,
        pid: Option<u32>,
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

pub(crate) struct ManagedProcess {
    pub(crate) process_id: ProcessId,
    pub(crate) run_id: Option<RunId>,
    pub(crate) stopper: ProcessStopper,
    pub(crate) input: ProcessInput,
    pub(crate) pty_master: Option<Arc<StdMutex<Box<dyn MasterPty + Send>>>>,
    pub(crate) output: Arc<Mutex<VecDeque<OutputChunk>>>,
    pub(crate) next_sequence: AtomicU64,
    pub(crate) status: Arc<Mutex<ProcessStatus>>,
    pub(crate) stop_requested: AtomicBool,
    pub(crate) child_reaped: Completion,
    pub(crate) readers_done: Completion,
    pub(crate) finished: Completion,
    pub(crate) events: broadcast::Sender<ProcessEvent>,
    pub(crate) reader_tasks: Mutex<Vec<JoinHandle<()>>>,
    pub(crate) waiter_task: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Clone)]
pub(crate) enum ProcessInput {
    Pipe(Arc<Mutex<Option<ChildStdin>>>),
    Pty(Arc<StdMutex<Option<Box<dyn Write + Send>>>>),
}
