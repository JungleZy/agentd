use agentd_domain::RunId;
use chrono::{DateTime, Utc};
use portable_pty::{
    native_pty_system, Child as PtyChild, ChildKiller, CommandBuilder, MasterPty, PtySize,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::{Duration, Instant},
};
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, Command},
    runtime::Handle,
    sync::{broadcast, watch, Mutex, Notify},
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;

mod lifecycle;
mod manager;
mod types;

pub(crate) use lifecycle::*;
pub use manager::ProcessManager;
#[allow(unused_imports)]
pub(crate) use types::{
    Completion, ManagedProcess, OutputRedactor, ProcessInput, ProcessStopper, WaitableChild,
    OUTPUT_DRAIN_TIMEOUT, OUTPUT_LIMIT_BYTES, STOP_TIMEOUT,
};
pub use types::{
    ExecutionGuards, GuardTrigger, OutputChunk, OutputStream, ProcessError, ProcessEvent,
    ProcessId, ProcessSnapshot, ProcessStatus, ProcessTreeIdentity, TerminalAttachment,
    TerminalSize,
};

#[cfg(test)]
mod tests;
