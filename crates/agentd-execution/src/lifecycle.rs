use super::*;

pub(crate) async fn stop_process(process: &Arc<ManagedProcess>) -> Result<(), ProcessError> {
    // A guard task can request a stop at the same time as an explicit user
    // stop or manager shutdown.  Serialize the whole bounded lifecycle so
    // only one caller owns the kill, drain, and terminal transition.
    let _stop_guard = process.stop_lock.lock().await;
    if process.finished.is_done() {
        return Ok(());
    }

    let stop_deadline = Instant::now() + process.guards.effective_stop_timeout();
    // Closing input is part of the stop boundary. It lets a process blocked on
    // stdin observe EOF while stdout, stderr, and PTY master handles remain
    // open long enough to drain already-produced tail output.
    process.close_input_handle();
    if !process.stop_requested.swap(true, Ordering::AcqRel) {
        if let Err(error) = request_stop_until(process, stop_deadline).await {
            process.stop_requested.store(false, Ordering::Release);
            return Err(error);
        }
    }

    if timeout(remaining_until(stop_deadline), process.child_reaped.wait())
        .await
        .is_err()
    {
        // Retry the tree kill once inside the same deadline.  This covers a
        // transient taskkill/native-killer race while remaining bounded.
        let _ = request_stop_until(process, stop_deadline).await;
        // A child that does not report an exit in time must not keep the
        // manager or shutdown path blocked forever. Drop readers and publish
        // the terminal state after the bounded kill attempt. The waiter is
        // aborted below because it still owns the child handle.
        process.close_pty_handles();
        process.abort_readers().await;
        process.finalize(ProcessStatus::Stopped).await;
        if let Some(task) = process.waiter_task.lock().await.take() {
            task.abort();
        }
        return Ok(());
    }

    if timeout(
        process.guards.effective_output_drain_timeout(),
        process.finished.wait(),
    )
    .await
    .is_err()
    {
        // Reader cancellation is deliberately bounded.  In particular,
        // portable-pty readers run on the blocking pool and cannot be awaited
        // indefinitely after a descendant inherited the PTY.
        process.close_pty_handles();
        process.abort_readers().await;
        if timeout(
            process.guards.effective_output_drain_timeout(),
            process.finished.wait(),
        )
        .await
        .is_err()
        {
            process.finalize(ProcessStatus::Stopped).await;
            if let Some(task) = process.waiter_task.lock().await.take() {
                task.abort();
            }
        }
    }
    Ok(())
}

fn remaining_until(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

/// Run resource guards independently of the process readers. Keeping the
/// stop request outside a reader task prevents a reader from waiting on its own
/// `readers_done` completion while it is reporting a limit breach.
pub(crate) fn spawn_guard(process: Arc<ManagedProcess>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let has_output_guard = process.guards.effective_max_output_bytes().is_some();
        let idle_timeout = process.guards.effective_idle_timeout();
        let total_timeout = process.guards.effective_total_wait_timeout();
        if !has_output_guard && idle_timeout.is_none() && total_timeout.is_none() {
            return;
        }

        let mut signal = process.guard_signal.subscribe();
        loop {
            if process.finished.is_done() {
                return;
            }
            let signaled_reason = *signal.borrow();
            if let Some(reason) = signaled_reason {
                process.mark_guard_triggered(reason);
                let _ = stop_process(&process).await;
                return;
            }

            let now = Instant::now();
            let idle_deadline = idle_timeout.and_then(|duration| {
                process
                    .activity_at
                    .lock()
                    .ok()
                    .map(|activity| *activity + duration)
            });
            let total_deadline = total_timeout.map(|duration| process.started_at + duration);
            let deadline = match (idle_deadline, total_deadline) {
                (Some(idle), Some(total)) => Some(idle.min(total)),
                (Some(idle), None) => Some(idle),
                (None, Some(total)) => Some(total),
                (None, None) => None,
            };

            let Some(deadline) = deadline else {
                tokio::select! {
                    _ = process.finished.wait() => return,
                    changed = signal.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
                continue;
            };
            if deadline <= now {
                let reason = match total_deadline {
                    Some(total) if total <= now && total <= deadline => {
                        GuardTrigger::TotalWaitTimeout
                    }
                    _ => GuardTrigger::IdleTimeout,
                };
                process.mark_guard_triggered(reason);
                let _ = stop_process(&process).await;
                return;
            }

            let activity = process.activity_notify.notified();
            tokio::select! {
                _ = process.finished.wait() => return,
                _ = tokio::time::sleep_until(deadline.into()) => {}
                _ = activity => {}
                changed = signal.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        }
    })
}

#[allow(dead_code)]
pub(crate) async fn request_stop(process: &ManagedProcess) -> Result<(), ProcessError> {
    let deadline = Instant::now() + process.guards.effective_stop_timeout();
    request_stop_until(process, deadline).await
}

async fn request_stop_until(
    process: &ManagedProcess,
    deadline: Instant,
) -> Result<(), ProcessError> {
    match &process.stopper {
        ProcessStopper::Pipe { stop, identity } => {
            let _ = stop.send(true);
            force_kill_process_until(identity, deadline).await
        }
        ProcessStopper::Pty { killer, identity } => {
            let killer = killer.clone();
            let identity = identity.clone();
            #[cfg(unix)]
            if identity.root_os_pid.is_some() {
                // The private process group contains the PTY root and its
                // descendants. Avoid a second native kill that could race
                // with the group kill and hold the stop path on a platform
                // mutex after the deadline.
                return force_kill_process(&identity);
            }
            #[cfg(windows)]
            {
                // Run descendant termination and the native PTY root killer
                // concurrently. A hung taskkill must not consume the whole
                // deadline before the root process receives its kill request.
                let kill_task = spawn_pty_killer(killer);
                let (tree_kill, root_kill) = tokio::join!(
                    force_kill_process_until(&identity, deadline),
                    timeout(remaining_until(deadline), kill_task),
                );
                let _ = tree_kill;
                match root_kill {
                    Ok(result) => {
                        result.map_err(|error| ProcessError::Pty(error.to_string()))??;
                    }
                    Err(_) => {
                        // A blocking PTY killer cannot always be cancelled.
                        // The task is detached after the deadline while the
                        // caller closes handles and publishes terminal state.
                    }
                }
                Ok(())
            }
            #[cfg(not(windows))]
            {
                #[cfg(not(unix))]
                let _ = identity;

                let kill_task = spawn_pty_killer(killer);
                match timeout(remaining_until(deadline), kill_task).await {
                    Ok(result) => {
                        result.map_err(|error| ProcessError::Pty(error.to_string()))??
                    }
                    Err(_) => {
                        // A blocking PTY killer cannot always be cancelled.
                        // The task is detached after the deadline, while the
                        // caller continues to close handles and publish
                        // terminal state.
                    }
                }
                Ok(())
            }
        }
    }
}

fn spawn_pty_killer(
    killer: Arc<StdMutex<Box<dyn ChildKiller + Send + Sync>>>,
) -> JoinHandle<Result<(), ProcessError>> {
    tokio::task::spawn_blocking(move || {
        killer
            .lock()
            // PTY implementations can include command lines and paths in
            // their error text. Keep lifecycle diagnostics to a fixed code.
            .map_err(|_| ProcessError::Pty("pty-kill-lock".to_string()))?
            .kill()
            .map_err(|_| ProcessError::Pty("pty-kill-failed".to_string()))
    })
}

async fn force_kill_process_until(
    identity: &ProcessTreeIdentity,
    deadline: Instant,
) -> Result<(), ProcessError> {
    #[cfg(windows)]
    {
        let Some(pid) = identity.root_os_pid else {
            return Ok(());
        };
        let remaining = remaining_until(deadline);
        if remaining.is_zero() {
            return Ok(());
        }
        let mut taskkill = match Command::new("taskkill")
            .arg("/T")
            .arg("/F")
            .arg("/PID")
            .arg(pid.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(taskkill) => taskkill,
            // Native child/PTY termination remains the fallback when taskkill
            // is unavailable. Do not expose the OS error, which may contain a
            // host-specific path.
            Err(_) => return Ok(()),
        };
        if timeout(remaining, taskkill.wait()).await.is_err() {
            // start_kill is non-blocking. kill_on_drop handles the final close
            // if the taskkill process has not acknowledged it yet.
            let _ = taskkill.start_kill();
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = deadline;
        force_kill_process(identity)
    }
}

#[allow(dead_code)]
pub(crate) fn force_kill_process(identity: &ProcessTreeIdentity) -> Result<(), ProcessError> {
    #[cfg(unix)]
    if let Some(pid) = identity.unix_process_group_id {
        let pid = i32::try_from(pid).map_err(|_| {
            ProcessError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "process ID does not fit in a platform PID",
            ))
        })?;
        // Both pipe and PTY children are put in a private process group. Killing
        // the group prevents a shell child from keeping inherited pipes open.
        let result = unsafe { libc::kill(-pid, libc::SIGKILL) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(ProcessError::Io(error));
            }
        }
    }
    #[cfg(windows)]
    if let Some(pid) = identity.root_os_pid {
        // Keep this synchronous helper bounded for internal callers that do
        // not already have an async deadline. Normal stop paths use
        // force_kill_process_until so their caller-provided deadline wins.
        let Ok(mut taskkill) = std::process::Command::new("taskkill")
            .arg("/T")
            .arg("/F")
            .arg("/PID")
            .arg(pid.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return Ok(());
        };
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            match taskkill.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    let _ = taskkill.kill();
                    break;
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = identity;
    Ok(())
}

pub(crate) fn spawn_reader(
    process: Arc<ManagedProcess>,
    mut reader: impl AsyncRead + Unpin + Send + 'static,
    stream: OutputStream,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut buffer = [0_u8; 8192];
        loop {
            let read = match reader.read(&mut buffer).await {
                Ok(0) => break,
                Ok(read) => read,
                Err(_) => break,
            };
            let chunk = OutputChunk {
                process_id: process.process_id,
                run_id: process.run_id,
                stream,
                sequence: 0,
                data: buffer[..read].to_vec(),
                occurred_at: Utc::now(),
            };
            record_output(process.clone(), chunk).await;
        }
        process.readers_done.finish_one();
    })
}

pub(crate) fn spawn_blocking_reader(
    process: Arc<ManagedProcess>,
    mut reader: Box<dyn Read + Send>,
) -> JoinHandle<()> {
    let handle = Handle::current();
    tokio::task::spawn_blocking(move || {
        let mut buffer = [0_u8; 8192];
        loop {
            let read = match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(_) => break,
            };
            let chunk = OutputChunk {
                process_id: process.process_id,
                run_id: process.run_id,
                stream: OutputStream::Pty,
                sequence: 0,
                data: buffer[..read].to_vec(),
                occurred_at: Utc::now(),
            };
            handle.block_on(record_output(process.clone(), chunk));
        }
        process.readers_done.finish_one();
    })
}

pub(crate) async fn record_output(process: Arc<ManagedProcess>, chunk: OutputChunk) {
    if process.completion_reported.load(Ordering::Acquire) {
        return;
    }
    process.note_output_activity();
    process.account_output(chunk.data.len());
    let Some(chunk) = redact_output_chunk(&process, chunk) else {
        return;
    };
    record_output_raw(process, chunk).await;
}

async fn record_output_raw(process: Arc<ManagedProcess>, chunk: OutputChunk) {
    if chunk.data.is_empty() {
        return;
    }
    let mut output = process.output.lock().await;
    if process.completion_reported.load(Ordering::Acquire) {
        return;
    }
    let mut chunk = chunk;
    let output_limit = process.guards.effective_output_limit_bytes();
    if chunk.data.len() > output_limit {
        let start = chunk.data.len() - output_limit;
        chunk.data = chunk.data[start..].to_vec();
        process.output_truncated.store(true, Ordering::Release);
    }
    if chunk.data.is_empty() {
        return;
    }
    let sequence = loop {
        let current = process.next_sequence.load(Ordering::Acquire);
        let Some(next) = current.checked_add(1) else {
            break None;
        };
        match process.next_sequence.compare_exchange(
            current,
            next,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break Some(current),
            Err(_) => continue,
        }
    };
    let Some(sequence) = sequence else {
        // Sequence IDs are monotonic and never wrap. Once the ID space is
        // exhausted, retaining another chunk would make replay boundaries
        // ambiguous, so drop it while keeping the terminal diagnostics valid.
        process.output_truncated.store(true, Ordering::Release);
        return;
    };
    chunk.sequence = sequence;
    process.last_sequence.store(sequence, Ordering::Release);
    output.push_back(chunk.clone());
    let mut size: usize = output.iter().map(|item| item.data.len()).sum();
    while size > output_limit {
        if let Some(oldest) = output.pop_front() {
            size = size.saturating_sub(oldest.data.len());
            process.output_truncated.store(true, Ordering::Release);
        } else {
            break;
        }
    }
    // Keep output and exit events ordered for subscribers. The lock also
    // serializes sequence assignment across stdout and stderr readers.
    let _ = process.events.send(ProcessEvent::Output(chunk));
}

fn redact_output_chunk(process: &ManagedProcess, mut chunk: OutputChunk) -> Option<OutputChunk> {
    let Some(redactor) = &process.output_redactor else {
        return Some(chunk);
    };
    let Ok(mut redactor) = redactor.lock() else {
        return None;
    };
    chunk.data = redactor.redact(&chunk.data, chunk.stream);
    (!chunk.data.is_empty()).then_some(chunk)
}

async fn flush_redacted_output(process: Arc<ManagedProcess>) {
    let Some(redactor) = &process.output_redactor else {
        return;
    };
    let outputs = {
        let Ok(mut redactor) = redactor.lock() else {
            return;
        };
        redactor.finish()
    };
    for (data, stream) in outputs {
        record_output_raw(
            process.clone(),
            OutputChunk {
                process_id: process.process_id,
                run_id: process.run_id,
                stream,
                sequence: 0,
                data,
                occurred_at: Utc::now(),
            },
        )
        .await;
    }
}

pub(crate) async fn wait_pipe_child(
    mut child: Box<Child>,
    mut stop: watch::Receiver<bool>,
) -> Result<ProcessStatus, ProcessError> {
    let status = tokio::select! {
        status = child.wait() => status.map_err(|_| ProcessError::Pty("pipe-wait-failed".to_string()))?,
        changed = stop.changed() => {
            if changed.is_ok() && *stop.borrow() {
                let _ = child.start_kill();
            }
            child
                .wait()
                .await
                .map_err(|_| ProcessError::Pty("pipe-wait-failed".to_string()))?
        }
    };
    Ok(ProcessStatus::Exited(status.code()))
}

pub(crate) async fn wait_pty_child(
    child: Box<dyn PtyChild + Send + Sync>,
) -> Result<ProcessStatus, ProcessError> {
    tokio::task::spawn_blocking(move || {
        let mut child = child;
        // Do not expose provider/OS diagnostic strings, which may contain
        // command arguments or host paths. Callers only need the stable code.
        let status = child
            .wait()
            .map_err(|_| ProcessError::Pty("pty-wait-failed".to_string()))?;
        Ok(ProcessStatus::Exited(Some(status.exit_code() as i32)))
    })
    .await
    .map_err(|error| ProcessError::Pty(error.to_string()))?
}

pub(crate) fn spawn_waiter(process: Arc<ManagedProcess>, child: WaitableChild) -> JoinHandle<()> {
    tokio::spawn(async move {
        let child_status = match child {
            WaitableChild::Pipe { child, stop } => wait_pipe_child(child, stop).await,
            WaitableChild::Pty { child } => wait_pty_child(child).await,
        }
        .unwrap_or(ProcessStatus::Failed);
        process.child_reaped.finish_one();
        if timeout(
            process.guards.effective_output_drain_timeout(),
            process.readers_done.wait(),
        )
        .await
        .is_err()
        {
            // Keep the reader window open for the first bounded drain period
            // so PTY and pipe tail output is retained. Only close handles once
            // the reader has exceeded that period.
            process.close_pty_handles();
            process.abort_readers().await;
        }
        flush_redacted_output(process.clone()).await;
        let final_status = if process.stop_requested.load(Ordering::Acquire) {
            ProcessStatus::Stopped
        } else {
            child_status
        };
        process.finalize(final_status).await;
    })
}

impl ManagedProcess {
    pub(crate) fn note_output_activity(&self) {
        if let Ok(mut activity_at) = self.activity_at.lock() {
            *activity_at = Instant::now();
        }
        self.activity_notify.notify_waiters();
    }

    pub(crate) fn account_output(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        let previous = loop {
            let current = self.total_output_bytes.load(Ordering::Acquire);
            let next = current.saturating_add(bytes);
            match self.total_output_bytes.compare_exchange(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break current,
                Err(_) => continue,
            }
        };
        let Some(limit) = self.guards.effective_max_output_bytes() else {
            return;
        };
        let total = previous.saturating_add(bytes);
        if (limit == 0 || total >= limit) && self.mark_guard_triggered(GuardTrigger::OutputLimit) {
            let _ = self.guard_signal.send(Some(GuardTrigger::OutputLimit));
        }
    }

    pub(crate) fn mark_guard_triggered(&self, reason: GuardTrigger) -> bool {
        let Ok(mut triggered) = self.guard_triggered.lock() else {
            return false;
        };
        if triggered.is_some() {
            return false;
        }
        *triggered = Some(reason);
        true
    }

    pub(crate) fn close_input_handle(&self) {
        match &self.input {
            ProcessInput::Pipe(stdin) => {
                // A concurrent send can hold this async mutex while waiting
                // for the child to read. Stop must never wait on that write.
                if let Ok(mut stdin) = stdin.try_lock() {
                    *stdin = None;
                }
            }
            ProcessInput::Pty(writer) => {
                if let Ok(mut writer) = writer.lock() {
                    *writer = None;
                }
            }
        }
    }

    pub(crate) fn close_pty_handles(&self) {
        if let ProcessInput::Pty(writer) = &self.input {
            if let Ok(mut writer) = writer.lock() {
                *writer = None;
            }
        }
        if let Some(master) = &self.pty_master {
            if let Ok(mut master) = master.lock() {
                *master = None;
            }
        }
    }

    pub(crate) async fn abort_readers(&self) {
        let mut tasks = self.reader_tasks.lock().await;
        for task in tasks.drain(..) {
            task.abort();
        }
        self.readers_done.cancel();
    }

    pub(crate) async fn abort_background_tasks(&self) {
        self.close_pty_handles();
        self.abort_readers().await;
        if let Some(task) = self.waiter_task.lock().await.take() {
            task.abort();
        }
        if let Some(task) = self.guard_task.lock().await.take() {
            task.abort();
        }
    }

    pub(crate) async fn finalize(&self, status: ProcessStatus) {
        // Serialize finalization with output insertion. This prevents a late
        // reader from publishing an output event after the terminal event.
        let _output = self.output.lock().await;
        if self.completion_reported.swap(true, Ordering::AcqRel) {
            return;
        }
        *self.status.lock().await = status;
        let _ = self.events.send(ProcessEvent::Exited {
            process_id: self.process_id,
            run_id: self.run_id,
            status,
        });
        loop {
            let count = self.active_counter.load(Ordering::Acquire);
            let next = count.saturating_sub(1);
            if self
                .active_counter
                .compare_exchange(count, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
        self.finished.finish_one();
        if let Some(task) = self.guard_task.lock().await.take() {
            task.abort();
        }
    }
}
