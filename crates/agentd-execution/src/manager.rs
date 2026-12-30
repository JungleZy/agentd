use super::*;

#[derive(Clone, Default)]
pub struct ProcessManager {
    processes: Arc<Mutex<HashMap<ProcessId, Arc<ManagedProcess>>>>,
}

impl ProcessManager {
    pub async fn spawn(
        &self,
        run_id: Option<RunId>,
        command: &str,
        args: &[String],
        working_directory: impl AsRef<Path>,
    ) -> Result<ProcessId, ProcessError> {
        if command.trim().is_empty() {
            return Err(ProcessError::EmptyCommand);
        }
        let mut process = Command::new(command);
        process
            .args(args)
            .current_dir(working_directory)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        process.process_group(0);
        let mut child = process.spawn()?;
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let reader_count = usize::from(stdout.is_some()) + usize::from(stderr.is_some());
        let process_id = Uuid::new_v4();
        let (events, _) = broadcast::channel(1024);
        let (stop, stop_rx) = watch::channel(false);
        let managed = Arc::new(ManagedProcess {
            process_id,
            run_id,
            stopper: ProcessStopper::Pipe {
                stop,
                pid: child.id(),
            },
            input: ProcessInput::Pipe(stdin),
            pty_master: None,
            output: Arc::new(Mutex::new(VecDeque::new())),
            next_sequence: AtomicU64::new(1),
            status: Arc::new(Mutex::new(ProcessStatus::Starting)),
            stop_requested: AtomicBool::new(false),
            child_reaped: Completion::new(1),
            readers_done: Completion::new(reader_count),
            finished: Completion::new(1),
            events,
            reader_tasks: Mutex::new(Vec::new()),
            waiter_task: Mutex::new(None),
        });

        self.register_process(managed.clone()).await;
        let mut readers = Vec::new();
        if let Some(stdout) = stdout {
            readers.push(spawn_reader(managed.clone(), stdout, OutputStream::Stdout));
        }
        if let Some(stderr) = stderr {
            readers.push(spawn_reader(managed.clone(), stderr, OutputStream::Stderr));
        }
        *managed.reader_tasks.lock().await = readers;
        let waiter = spawn_waiter(
            managed.clone(),
            WaitableChild::Pipe {
                child: Box::new(child),
                stop: stop_rx,
            },
        );
        *managed.waiter_task.lock().await = Some(waiter);
        Ok(process_id)
    }

    pub async fn spawn_pty(
        &self,
        run_id: Option<RunId>,
        command: &str,
        args: &[String],
        working_directory: impl AsRef<Path>,
        size: TerminalSize,
    ) -> Result<ProcessId, ProcessError> {
        if command.trim().is_empty() {
            return Err(ProcessError::EmptyCommand);
        }
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: size.pixel_width,
                pixel_height: size.pixel_height,
            })
            .map_err(|error| ProcessError::Pty(error.to_string()))?;
        let mut builder = CommandBuilder::new(command);
        builder.args(args);
        builder.cwd(working_directory.as_ref());
        let child = pair
            .slave
            .spawn_command(builder)
            .map_err(|error| ProcessError::Pty(error.to_string()))?;
        let child_pid = child.process_id();
        let killer = child.clone_killer();
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| ProcessError::Pty(error.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|error| ProcessError::Pty(error.to_string()))?;
        let process_id = Uuid::new_v4();
        let (events, _) = broadcast::channel(1024);
        let managed = Arc::new(ManagedProcess {
            process_id,
            run_id,
            stopper: ProcessStopper::Pty {
                killer: Arc::new(StdMutex::new(killer)),
                pid: child_pid,
            },
            input: ProcessInput::Pty(Arc::new(StdMutex::new(Some(writer)))),
            pty_master: Some(Arc::new(StdMutex::new(pair.master))),
            output: Arc::new(Mutex::new(VecDeque::new())),
            next_sequence: AtomicU64::new(1),
            status: Arc::new(Mutex::new(ProcessStatus::Starting)),
            stop_requested: AtomicBool::new(false),
            child_reaped: Completion::new(1),
            readers_done: Completion::new(1),
            finished: Completion::new(1),
            events,
            reader_tasks: Mutex::new(Vec::new()),
            waiter_task: Mutex::new(None),
        });

        self.register_process(managed.clone()).await;
        *managed.reader_tasks.lock().await = vec![spawn_blocking_reader(managed.clone(), reader)];
        let waiter = spawn_waiter(managed.clone(), WaitableChild::Pty { child });
        *managed.waiter_task.lock().await = Some(waiter);
        Ok(process_id)
    }

    async fn register_process(&self, process: Arc<ManagedProcess>) {
        let process_id = process.process_id;
        let run_id = process.run_id;
        self.processes
            .lock()
            .await
            .insert(process_id, process.clone());
        let _ = process
            .events
            .send(ProcessEvent::Started { process_id, run_id });
        *process.status.lock().await = ProcessStatus::Running;
    }

    pub async fn send(&self, process_id: ProcessId, input: &[u8]) -> Result<(), ProcessError> {
        let process = self.get(process_id).await?;
        match process.input.clone() {
            ProcessInput::Pipe(stdin) => {
                let mut stdin = stdin.lock().await;
                let stdin = stdin.as_mut().ok_or(ProcessError::StdinUnavailable)?;
                stdin.write_all(input).await?;
                stdin.flush().await?;
                Ok(())
            }
            ProcessInput::Pty(writer) => {
                let input = input.to_vec();
                tokio::task::spawn_blocking(move || {
                    let mut writer = writer
                        .lock()
                        .map_err(|_| std::io::Error::other("PTY writer lock poisoned"))?;
                    let writer = writer.as_mut().ok_or_else(|| {
                        std::io::Error::new(std::io::ErrorKind::BrokenPipe, "PTY writer closed")
                    })?;
                    writer.write_all(&input)?;
                    writer.flush()
                })
                .await
                .map_err(|error| ProcessError::Pty(error.to_string()))??;
                Ok(())
            }
        }
    }

    pub async fn stop(&self, process_id: ProcessId) -> Result<(), ProcessError> {
        let process = self.get(process_id).await?;
        stop_process(&process).await
    }

    pub async fn resize(
        &self,
        process_id: ProcessId,
        size: TerminalSize,
    ) -> Result<(), ProcessError> {
        let process = self.get(process_id).await?;
        let Some(master) = process.pty_master.clone() else {
            return Err(ProcessError::PtyUnavailable);
        };
        tokio::task::spawn_blocking(move || {
            let master = master
                .lock()
                .map_err(|_| ProcessError::Pty("PTY master lock poisoned".to_string()))?;
            master
                .resize(PtySize {
                    rows: size.rows,
                    cols: size.cols,
                    pixel_width: size.pixel_width,
                    pixel_height: size.pixel_height,
                })
                .map_err(|error| ProcessError::Pty(error.to_string()))
        })
        .await
        .map_err(|error| ProcessError::Pty(error.to_string()))??;
        Ok(())
    }

    pub async fn status(&self, process_id: ProcessId) -> Result<ProcessStatus, ProcessError> {
        Ok(*self.get(process_id).await?.status.lock().await)
    }

    pub async fn output(&self, process_id: ProcessId) -> Result<Vec<OutputChunk>, ProcessError> {
        self.output_since(process_id, 0).await
    }

    /// Return buffered output chunks with a sequence greater than `after`.
    ///
    /// The process keeps a bounded output window. Callers that request a sequence
    /// older than the retained window receive the oldest available chunk, which
    /// lets a reconnecting terminal detect a gap from the returned sequence.
    pub async fn output_since(
        &self,
        process_id: ProcessId,
        after: u64,
    ) -> Result<Vec<OutputChunk>, ProcessError> {
        Ok(self
            .get(process_id)
            .await?
            .output
            .lock()
            .await
            .iter()
            .filter(|chunk| chunk.sequence > after)
            .cloned()
            .collect())
    }

    pub async fn subscribe(
        &self,
        process_id: ProcessId,
    ) -> Result<broadcast::Receiver<ProcessEvent>, ProcessError> {
        Ok(self.get(process_id).await?.events.subscribe())
    }

    pub async fn attach(&self, process_id: ProcessId) -> Result<TerminalAttachment, ProcessError> {
        self.attach_since(process_id, 0).await
    }

    /// Subscribe to a process while replaying only chunks after `after`.
    pub async fn attach_since(
        &self,
        process_id: ProcessId,
        after: u64,
    ) -> Result<TerminalAttachment, ProcessError> {
        let process = self.get(process_id).await?;
        // Subscribe while holding the output lock. Writers always append while
        // holding this lock and publish only after releasing it, so an output
        // chunk is either in the snapshot or arrives through the receiver.
        let output = process.output.lock().await;
        let events = process.events.subscribe();
        let chunks = output
            .iter()
            .filter(|chunk| chunk.sequence > after)
            .cloned()
            .collect();
        drop(output);
        let status = *process.status.lock().await;
        Ok(TerminalAttachment {
            chunks,
            status,
            events,
        })
    }

    pub async fn wait(&self, process_id: ProcessId) -> Result<ProcessStatus, ProcessError> {
        let process = self.get(process_id).await?;
        process.finished.wait().await;
        let status = *process.status.lock().await;
        Ok(status)
    }

    pub async fn shutdown(&self) {
        let processes: Vec<_> = self.processes.lock().await.values().cloned().collect();
        let mut tasks = Vec::with_capacity(processes.len());
        for process in processes {
            tasks.push(tokio::spawn(async move {
                let _ = stop_process(&process).await;
                if timeout(OUTPUT_DRAIN_TIMEOUT, process.finished.wait())
                    .await
                    .is_err()
                {
                    process.abort_readers().await;
                    let _ = timeout(OUTPUT_DRAIN_TIMEOUT, process.finished.wait()).await;
                }
                process.abort_background_tasks().await;
            }));
        }
        for task in tasks {
            let _ = task.await;
        }
        self.processes.lock().await.clear();
    }

    async fn get(&self, process_id: ProcessId) -> Result<Arc<ManagedProcess>, ProcessError> {
        self.processes
            .lock()
            .await
            .get(&process_id)
            .cloned()
            .ok_or(ProcessError::NotFound(process_id))
    }
}
