#![cfg(any(unix, windows))]

use super::*;

#[cfg(any(unix, windows))]
use tokio::time::{timeout, Duration};

#[cfg(unix)]
use tokio::time::sleep;

#[test]
fn parses_host_guard_values_without_global_environment_state() {
    let guards = ExecutionGuards::from_env_values([
        (OUTPUT_LIMIT_BYTES_ENV, "131072"),
        (MAX_OUTPUT_BYTES_ENV, "1048576"),
        (IDLE_TIMEOUT_MS_ENV, "250"),
        (TOTAL_WAIT_TIMEOUT_MS_ENV, "5000"),
        (STOP_TIMEOUT_MS_ENV, "3000"),
        (OUTPUT_DRAIN_TIMEOUT_MS_ENV, "4000"),
    ])
    .expect("guard values parse");

    assert_eq!(guards.output_limit_bytes, 131_072);
    assert_eq!(guards.max_output_bytes, Some(1_048_576));
    assert_eq!(guards.idle_timeout, Some(Duration::from_millis(250)));
    assert_eq!(guards.total_wait_timeout, Some(Duration::from_secs(5)));
    assert_eq!(guards.stop_timeout, Duration::from_secs(3));
    assert_eq!(guards.output_drain_timeout, Duration::from_secs(4));
}

#[test]
fn host_guard_parser_keeps_defaults_for_unknown_keys_and_hides_values_in_errors() {
    let defaults = ExecutionGuards::from_env_values([("UNRELATED_SETTING", "/private/path")])
        .expect("unknown settings are ignored");
    assert_eq!(defaults, ExecutionGuards::default());

    let error = ExecutionGuards::from_env_values([(
        MAX_OUTPUT_BYTES_ENV,
        "not-a-number-secret-/private/path",
    )])
    .expect_err("malformed guard values are rejected");
    let message = error.to_string();
    assert!(message.contains(MAX_OUTPUT_BYTES_ENV));
    assert!(!message.contains("not-a-number-secret-/private/path"));
    assert!(!message.contains("/private/path"));
}

#[test]
fn host_guard_parser_rejects_values_above_each_bound() {
    let cases = [
        (
            OUTPUT_LIMIT_BYTES_ENV,
            (MAX_CONFIG_OUTPUT_LIMIT_BYTES as u64 + 1).to_string(),
        ),
        (
            MAX_OUTPUT_BYTES_ENV,
            (MAX_CONFIG_MAX_OUTPUT_BYTES as u64 + 1).to_string(),
        ),
        (IDLE_TIMEOUT_MS_ENV, (MAX_CONFIG_TIMEOUT_MS + 1).to_string()),
        (
            TOTAL_WAIT_TIMEOUT_MS_ENV,
            (MAX_CONFIG_TIMEOUT_MS + 1).to_string(),
        ),
        (
            STOP_TIMEOUT_MS_ENV,
            (MAX_CONFIG_STOP_TIMEOUT_MS + 1).to_string(),
        ),
        (
            OUTPUT_DRAIN_TIMEOUT_MS_ENV,
            (MAX_CONFIG_OUTPUT_DRAIN_TIMEOUT_MS + 1).to_string(),
        ),
    ];

    for (key, value) in cases {
        assert!(
            matches!(
                ExecutionGuards::from_env_values([(key, value.as_str())]),
                Err(ExecutionGuardsConfigError::OutOfRange { .. })
            ),
            "{key} should reject out-of-range values"
        );
    }
}

#[test]
fn programmatic_guard_values_are_bounded_at_runtime() {
    let guards = ExecutionGuards::default()
        .with_idle_timeout(Duration::MAX)
        .with_total_wait_timeout(Duration::MAX)
        .with_stop_timeout(Duration::MAX)
        .with_output_drain_timeout(Duration::MAX);

    assert_eq!(
        guards.effective_idle_timeout(),
        Some(Duration::from_millis(MAX_CONFIG_TIMEOUT_MS))
    );
    assert_eq!(
        guards.effective_total_wait_timeout(),
        Some(Duration::from_millis(MAX_CONFIG_TIMEOUT_MS))
    );
    assert_eq!(
        guards.effective_stop_timeout(),
        Duration::from_millis(MAX_CONFIG_STOP_TIMEOUT_MS)
    );
    assert_eq!(
        guards.effective_output_drain_timeout(),
        Duration::from_millis(MAX_CONFIG_OUTPUT_DRAIN_TIMEOUT_MS)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn captures_output_and_exit_status_before_wait_returns() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &["-c".to_string(), "printf hello".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    let status = manager.wait(process_id).await.expect("process exits");
    assert!(matches!(status, ProcessStatus::Exited(Some(0))));
    let output = manager.output(process_id).await.expect("output reads");
    assert_eq!(output.len(), 1);
    assert_eq!(output[0].sequence, 1);
    assert_eq!(output[0].data, b"hello");
    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert!(!snapshot.is_pty);
    assert!(snapshot.os_pid.is_some());
    assert_eq!(snapshot.buffered_bytes, 5);
    assert!(!snapshot.output_truncated);
    assert_eq!(snapshot.first_sequence, Some(1));
    assert_eq!(snapshot.last_sequence, 1);
    assert!(!snapshot.stop_requested);
    assert!(snapshot.child_reaped);
    assert!(snapshot.readers_done);
    assert_eq!(manager.active_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn sends_input_to_process() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &[
                "-c".to_string(),
                "read value; printf %s \"$value\"".to_string(),
            ],
            ".",
        )
        .await
        .expect("process starts");
    manager
        .send(process_id, b"hello\n")
        .await
        .expect("input sends");
    manager.wait(process_id).await.expect("process exits");
    let output = manager.output(process_id).await.expect("output reads");
    assert_eq!(
        output
            .iter()
            .map(|chunk| chunk.data.as_slice())
            .collect::<Vec<_>>(),
        vec![b"hello"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stopping_a_process_during_wait_reaps_it_and_is_idempotent() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &["-c".to_string(), "while :; do sleep 1; done".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    let waiter = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.wait(process_id).await })
    };
    sleep(Duration::from_millis(50)).await;
    manager.stop(process_id).await.expect("process stops");
    manager
        .stop(process_id)
        .await
        .expect("second stop succeeds");
    assert_eq!(
        waiter
            .await
            .expect("wait task joins")
            .expect("wait succeeds"),
        ProcessStatus::Stopped
    );
    assert_eq!(manager.active_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn concurrent_stops_have_one_terminal_transition_and_keep_tail_output() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &[
                "-c".to_string(),
                "printf tail-before-stop; sleep 30".to_string(),
            ],
            ".",
        )
        .await
        .expect("process starts");
    sleep(Duration::from_millis(20)).await;

    let first = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.stop(process_id).await })
    };
    let second = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.stop(process_id).await })
    };
    first
        .await
        .expect("first stop task joins")
        .expect("first stop succeeds");
    second
        .await
        .expect("second stop task joins")
        .expect("second stop succeeds");

    assert_eq!(manager.active_count(), 0);
    assert_eq!(
        manager
            .wait(process_id)
            .await
            .expect("terminal status reads"),
        ProcessStatus::Stopped
    );
    let output = manager.output(process_id).await.expect("tail output reads");
    assert!(output.iter().any(|chunk| chunk
        .data
        .windows(16)
        .any(|value| value == b"tail-before-stop")));
    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert_eq!(snapshot.status, ProcessStatus::Stopped);
    assert!(snapshot.child_reaped);
    assert!(snapshot.readers_done);
}

#[cfg(windows)]
#[tokio::test]
async fn concurrent_stops_have_one_terminal_transition_and_keep_tail_output() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &[
                "/C".to_string(),
                "echo tail-before-stop & ping 127.0.0.1 -n 60 > NUL".to_string(),
            ],
            ".",
        )
        .await
        .expect("process starts");
    tokio::time::sleep(Duration::from_millis(50)).await;

    let first = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.stop(process_id).await })
    };
    let second = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.stop(process_id).await })
    };
    timeout(Duration::from_secs(3), async {
        first
            .await
            .expect("first stop task joins")
            .expect("first stop succeeds");
        second
            .await
            .expect("second stop task joins")
            .expect("second stop succeeds");
    })
    .await
    .expect("concurrent stops complete");

    assert_eq!(manager.active_count(), 0);
    assert_eq!(
        manager
            .wait(process_id)
            .await
            .expect("terminal status reads"),
        ProcessStatus::Stopped
    );
    let output = manager.output(process_id).await.expect("tail output reads");
    assert!(output.iter().any(|chunk| chunk
        .data
        .windows(16)
        .any(|value| value == b"tail-before-stop")));
    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert_eq!(snapshot.status, ProcessStatus::Stopped);
    assert!(snapshot.child_reaped);
    assert!(snapshot.readers_done);
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_output_reports_sequence_boundaries_without_sensitive_diagnostics() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &["-c".to_string(), "yes x | head -c 300000".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    manager.wait(process_id).await.expect("process exits");

    let output = manager.output(process_id).await.expect("output reads");
    let buffered_bytes = output.iter().map(|chunk| chunk.data.len()).sum::<usize>();
    assert!(buffered_bytes <= OUTPUT_LIMIT_BYTES);
    assert!(output
        .iter()
        .all(|chunk| chunk.data.len() <= OUTPUT_LIMIT_BYTES));
    assert!(output
        .windows(2)
        .all(|chunks| { chunks[1].sequence == chunks[0].sequence.saturating_add(1) }));

    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert!(snapshot.output_truncated);
    assert_eq!(snapshot.buffered_bytes, buffered_bytes);
    assert_eq!(
        snapshot.first_sequence,
        output.first().map(|chunk| chunk.sequence)
    );
    assert_eq!(
        snapshot.last_sequence,
        output.last().expect("retained output").sequence
    );
    assert!(snapshot.first_sequence.expect("first sequence") > 1);
    assert!(manager
        .output_since(process_id, snapshot.last_sequence)
        .await
        .expect("tail reads")
        .is_empty());
    assert!(manager
        .output_since(process_id, u64::MAX)
        .await
        .expect("maximum sequence reads")
        .is_empty());

    let debug_snapshot = format!("{snapshot:?}");
    assert!(!debug_snapshot.contains("stdin"));
    assert!(!debug_snapshot.contains("environment"));
    assert!(!debug_snapshot.contains("token"));
    assert!(!debug_snapshot.contains("/"));
}

#[cfg(windows)]
#[tokio::test]
async fn bounded_output_reports_sequence_boundaries_on_windows() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &[
                "/C".to_string(),
                "(for /L %i in (1,1,131072) do @echo x)".to_string(),
            ],
            ".",
        )
        .await
        .expect("process starts");
    manager.wait(process_id).await.expect("process exits");

    let output = manager.output(process_id).await.expect("output reads");
    let buffered_bytes = output.iter().map(|chunk| chunk.data.len()).sum::<usize>();
    assert!(buffered_bytes <= OUTPUT_LIMIT_BYTES);
    assert!(output
        .iter()
        .all(|chunk| chunk.data.len() <= OUTPUT_LIMIT_BYTES));
    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert!(snapshot.output_truncated);
    assert_eq!(snapshot.buffered_bytes, buffered_bytes);
    assert_eq!(
        snapshot.first_sequence,
        output.first().map(|chunk| chunk.sequence)
    );
    assert_eq!(
        snapshot.last_sequence,
        output.last().expect("retained output").sequence
    );
    assert!(snapshot.first_sequence.expect("first sequence") > 1);
    assert!(manager
        .output_since(process_id, u64::MAX)
        .await
        .expect("maximum sequence reads")
        .is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn process_tree_stop_reaches_terminal_state_without_late_output() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &[
                "-c".to_string(),
                "(sleep 30) & child=$!; printf %s $child; wait".to_string(),
            ],
            ".",
        )
        .await
        .expect("process starts");
    let attachment = manager.attach(process_id).await.expect("process attaches");
    let mut events = attachment.events;
    let mut child_pid = None;
    for _ in 0..20 {
        let output = manager.output(process_id).await.expect("output reads");
        let text = output
            .iter()
            .flat_map(|chunk| chunk.data.iter().copied())
            .filter(u8::is_ascii_digit)
            .collect::<Vec<_>>();
        if !text.is_empty() {
            child_pid = String::from_utf8(text)
                .ok()
                .and_then(|value| value.parse::<i32>().ok());
            if child_pid.is_some() {
                break;
            }
        }
        sleep(Duration::from_millis(10)).await;
    }
    let child_pid = child_pid.expect("background child pid is reported");

    timeout(Duration::from_secs(3), manager.stop(process_id))
        .await
        .expect("stop returns")
        .expect("process stops");
    assert_eq!(manager.active_count(), 0);
    assert_eq!(
        manager
            .wait(process_id)
            .await
            .expect("terminal status reads"),
        ProcessStatus::Stopped
    );

    let mut saw_exit = false;
    while let Ok(event) = events.try_recv() {
        if let ProcessEvent::Exited { status, .. } = event {
            saw_exit = true;
            assert_eq!(status, ProcessStatus::Stopped);
        }
    }
    assert!(saw_exit);

    let mut child_gone = false;
    for _ in 0..40 {
        // The child is in the same private process group as the shell. A
        // successful stop must terminate it as well.
        let result = unsafe { libc::kill(child_pid, 0) };
        if result != 0 {
            child_gone = std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            if child_gone {
                break;
            }
        }
        sleep(Duration::from_millis(25)).await;
    }
    assert!(child_gone, "background child survived process-tree stop");
    sleep(Duration::from_millis(25)).await;
    assert!(events.try_recv().is_err());
}

#[cfg(windows)]
#[tokio::test]
async fn process_tree_stop_reaches_terminal_state_without_late_output() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &[
                "/C".to_string(),
                "start \"\" /B cmd.exe /C \"ping 127.0.0.1 -n 60 > NUL\" & ping 127.0.0.1 -n 60 > NUL"
                    .to_string(),
            ],
            ".",
        )
        .await
        .expect("process starts");
    let attachment = manager.attach(process_id).await.expect("process attaches");
    let mut events = attachment.events;
    timeout(Duration::from_secs(3), manager.stop(process_id))
        .await
        .expect("stop returns")
        .expect("process stops");
    assert_eq!(manager.active_count(), 0);
    assert_eq!(
        manager
            .wait(process_id)
            .await
            .expect("terminal status reads"),
        ProcessStatus::Stopped
    );

    let mut saw_exit = false;
    while let Ok(event) = events.try_recv() {
        if let ProcessEvent::Exited { status, .. } = event {
            saw_exit = true;
            assert_eq!(status, ProcessStatus::Stopped);
        }
    }
    assert!(saw_exit);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(events.try_recv().is_err());
}

#[cfg(windows)]
#[tokio::test]
async fn stopping_a_process_during_wait_reaps_it_and_is_idempotent() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &["/C".to_string(), "ping 127.0.0.1 -n 30 > NUL".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    let waiter = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.wait(process_id).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    timeout(Duration::from_secs(3), manager.stop(process_id))
        .await
        .expect("stop returns")
        .expect("process stops");
    manager
        .stop(process_id)
        .await
        .expect("second stop succeeds");
    assert_eq!(
        waiter
            .await
            .expect("wait task joins")
            .expect("wait succeeds"),
        ProcessStatus::Stopped
    );
    assert_eq!(manager.active_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn inspect_reports_pipe_lifecycle_and_output_accounting() {
    let manager = ProcessManager::default();
    assert_eq!(manager.active_count(), 0);
    let process_id = manager
        .spawn(
            None,
            "sh",
            &["-c".to_string(), "while :; do sleep 1; done".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    assert_eq!(manager.active_count(), 1);
    let running = manager.inspect(process_id).await.expect("snapshot reads");
    assert_eq!(running.process_id, process_id);
    assert_eq!(running.run_id, None);
    assert!(matches!(
        running.status,
        ProcessStatus::Starting | ProcessStatus::Running
    ));
    assert!(!running.is_pty);
    assert!(running.os_pid.is_some());
    assert!(running.process_tree.root_os_pid.is_some());
    assert!(running.process_tree.unix_process_group_id.is_some());
    assert!(running.process_tree.windows_tree_identity.is_none());
    assert_eq!(running.buffered_bytes, 0);
    assert!(!running.output_truncated);
    assert_eq!(running.first_sequence, None);
    assert_eq!(running.last_sequence, 0);
    assert!(!running.stop_requested);
    assert!(!running.child_reaped);

    manager.stop(process_id).await.expect("process stops");
    let stopped = manager
        .inspect(process_id)
        .await
        .expect("stopped snapshot reads");
    assert_eq!(stopped.status, ProcessStatus::Stopped);
    assert_eq!(stopped.buffered_bytes, 0);
    assert!(!stopped.output_truncated);
    assert_eq!(stopped.first_sequence, None);
    assert_eq!(stopped.last_sequence, 0);
    assert!(stopped.stop_requested);
    assert!(stopped.child_reaped);
    assert!(stopped.readers_done);
    assert_eq!(manager.active_count(), 0);
}

#[cfg(windows)]
#[tokio::test]
async fn inspect_reports_pipe_lifecycle_and_output_accounting() {
    let manager = ProcessManager::default();
    assert_eq!(manager.active_count(), 0);
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &["/C".to_string(), "ping 127.0.0.1 -n 30 > NUL".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    assert_eq!(manager.active_count(), 1);
    let running = manager.inspect(process_id).await.expect("snapshot reads");
    assert_eq!(running.process_id, process_id);
    assert_eq!(running.run_id, None);
    assert!(matches!(
        running.status,
        ProcessStatus::Starting | ProcessStatus::Running
    ));
    assert!(!running.is_pty);
    assert!(running.os_pid.is_some());
    assert_eq!(running.buffered_bytes, 0);
    assert!(!running.output_truncated);
    assert_eq!(running.first_sequence, None);
    assert_eq!(running.last_sequence, 0);
    assert!(!running.stop_requested);
    assert!(!running.child_reaped);

    timeout(Duration::from_secs(3), manager.stop(process_id))
        .await
        .expect("stop returns")
        .expect("process stops");
    let stopped = manager
        .inspect(process_id)
        .await
        .expect("stopped snapshot reads");
    assert_eq!(stopped.status, ProcessStatus::Stopped);
    assert_eq!(stopped.buffered_bytes, 0);
    assert!(!stopped.output_truncated);
    assert_eq!(stopped.first_sequence, None);
    assert_eq!(stopped.last_sequence, 0);
    assert!(stopped.stop_requested);
    assert!(stopped.child_reaped);
    assert!(stopped.readers_done);
    assert_eq!(manager.active_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn attach_covers_history_and_future_events() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &[
                "-c".to_string(),
                "printf first; sleep .1; printf second".to_string(),
            ],
            ".",
        )
        .await
        .expect("process starts");
    let attachment = manager.attach(process_id).await.expect("attaches");
    let mut events = attachment.events;
    let mut sequences = attachment
        .chunks
        .into_iter()
        .map(|chunk| chunk.sequence)
        .collect::<Vec<_>>();
    while let Ok(event) = events.recv().await {
        let exited = matches!(event, ProcessEvent::Exited { .. });
        if let ProcessEvent::Output(chunk) = event {
            sequences.push(chunk.sequence);
        }
        if exited {
            break;
        }
    }
    sequences.sort_unstable();
    sequences.dedup();
    assert_eq!(sequences, vec![1, 2]);
}

#[cfg(unix)]
#[tokio::test]
async fn pty_captures_output_and_resizes() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_pty(
            None,
            "sh",
            &["-c".to_string(), "printf pty-output".to_string()],
            ".",
            TerminalSize::default(),
        )
        .await
        .expect("PTY process starts");
    let snapshot = manager
        .inspect(process_id)
        .await
        .expect("PTY snapshot reads");
    assert!(snapshot.is_pty);
    assert!(snapshot.os_pid.is_some());
    assert_eq!(manager.active_count(), 1);
    manager
        .resize(
            process_id,
            TerminalSize {
                rows: 40,
                cols: 120,
                ..TerminalSize::default()
            },
        )
        .await
        .expect("PTY resizes");
    assert!(matches!(
        manager.wait(process_id).await.expect("PTY exits"),
        ProcessStatus::Exited(Some(0))
    ));
    let output = manager.output(process_id).await.expect("PTY output reads");
    assert!(output.iter().any(|chunk| {
        chunk.stream == OutputStream::Pty
            && chunk.data.windows(10).any(|data| data == b"pty-output")
    }));
    assert_eq!(manager.active_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn pty_stop_keeps_tail_output_before_bounded_drain() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_pty_with_guards(
            None,
            "sh",
            &[
                "-c".to_string(),
                "printf pty-tail-before-stop; sleep 30".to_string(),
            ],
            ".",
            TerminalSize::default(),
            ExecutionGuards::default().with_output_drain_timeout(Duration::from_millis(500)),
        )
        .await
        .expect("PTY process starts");
    sleep(Duration::from_millis(20)).await;
    timeout(Duration::from_secs(3), manager.stop(process_id))
        .await
        .expect("PTY stop completes")
        .expect("PTY stop succeeds");

    let output = manager.output(process_id).await.expect("PTY output reads");
    assert!(output.iter().any(|chunk| {
        chunk.stream == OutputStream::Pty
            && chunk
                .data
                .windows(20)
                .any(|value| value == b"pty-tail-before-stop")
    }));
    assert_eq!(manager.active_count(), 0);
    assert_eq!(
        manager.wait(process_id).await.expect("PTY terminal status"),
        ProcessStatus::Stopped
    );
}

#[cfg(unix)]
#[tokio::test]
async fn shutdown_stops_long_processes_without_hanging() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &["-c".to_string(), "while :; do sleep 1; done".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    let first_shutdown = manager.clone();
    let second_shutdown = manager.clone();
    timeout(Duration::from_secs(2), async move {
        tokio::join!(first_shutdown.shutdown(), second_shutdown.shutdown());
    })
    .await
    .expect("shutdown completes");
    timeout(Duration::from_secs(2), manager.shutdown())
        .await
        .expect("repeated shutdown completes");
    assert_eq!(manager.active_count(), 0);
    assert!(matches!(
        manager.status(process_id).await,
        Err(ProcessError::NotFound(_))
    ));
}

#[cfg(windows)]
#[tokio::test]
async fn shutdown_stops_long_processes_without_hanging() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &["/C".to_string(), "ping 127.0.0.1 -n 30 > NUL".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    let first_shutdown = manager.clone();
    let second_shutdown = manager.clone();
    timeout(Duration::from_secs(3), async move {
        tokio::join!(first_shutdown.shutdown(), second_shutdown.shutdown());
    })
    .await
    .expect("shutdown completes");
    timeout(Duration::from_secs(3), manager.shutdown())
        .await
        .expect("repeated shutdown completes");
    assert_eq!(manager.active_count(), 0);
    assert!(matches!(
        manager.status(process_id).await,
        Err(ProcessError::NotFound(_))
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn output_since_and_attach_since_replay_from_a_sequence() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn(
            None,
            "sh",
            &["-c".to_string(), "printf first; printf second".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    manager.wait(process_id).await.expect("process exits");

    let output = manager
        .output_since(process_id, 0)
        .await
        .expect("output reads");
    assert!(!output.is_empty());
    assert!(output.iter().all(|chunk| chunk.sequence > 0));
    let last_sequence = output.last().expect("output has a last chunk").sequence;
    assert!(manager
        .output_since(process_id, last_sequence)
        .await
        .expect("tail reads")
        .is_empty());

    let attachment = manager
        .attach_since(process_id, last_sequence)
        .await
        .expect("process attaches");
    assert!(attachment.chunks.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn spawn_with_env_injects_values_into_pipe_processes() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_with_env(
            None,
            "sh",
            &[
                "-c".to_string(),
                "printf %s \"$AGENTD_TEST_ENV\"".to_string(),
            ],
            ".",
            &[
                ("AGENTD_TEST_ENV".to_string(), "pipe-value".to_string()),
                (String::new(), "ignored".to_string()),
            ],
        )
        .await
        .expect("process starts");
    manager.wait(process_id).await.expect("process exits");
    let output = manager.output(process_id).await.expect("output reads");
    assert!(output
        .iter()
        .any(|chunk| chunk.data.windows(10).any(|value| value == b"pipe-value")));
}

#[cfg(windows)]
#[tokio::test]
async fn spawn_with_env_injects_values_into_pipe_processes() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_with_env(
            None,
            "cmd.exe",
            &["/C".to_string(), "echo %AGENTD_TEST_ENV%".to_string()],
            ".",
            &[("AGENTD_TEST_ENV".to_string(), "pipe-value".to_string())],
        )
        .await
        .expect("process starts");
    manager.wait(process_id).await.expect("process exits");
    let output = manager.output(process_id).await.expect("output reads");
    assert!(output
        .iter()
        .any(|chunk| chunk.data.windows(10).any(|value| value == b"pipe-value")));
}

#[cfg(unix)]
#[tokio::test]
async fn spawn_pty_with_env_injects_values_into_pty_processes() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_pty_with_env(
            None,
            "sh",
            &[
                "-c".to_string(),
                "printf %s \"$AGENTD_TEST_ENV\"".to_string(),
            ],
            ".",
            TerminalSize::default(),
            &[("AGENTD_TEST_ENV".to_string(), "pty-value".to_string())],
        )
        .await
        .expect("PTY process starts");
    manager.wait(process_id).await.expect("PTY process exits");
    let output = manager.output(process_id).await.expect("output reads");
    assert!(output
        .iter()
        .any(|chunk| chunk.data.windows(9).any(|value| value == b"pty-value")));
}

#[cfg(unix)]
#[tokio::test]
async fn output_guard_stops_a_pty_and_keeps_diagnostics_safe() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_pty_with_guards(
            None,
            "sh",
            &["-c".to_string(), "yes pty-guard".to_string()],
            ".",
            TerminalSize::default(),
            ExecutionGuards::default().with_max_output_bytes(1024),
        )
        .await
        .expect("PTY process starts");
    assert_eq!(
        timeout(Duration::from_secs(3), manager.wait(process_id))
            .await
            .expect("PTY guard exits")
            .expect("PTY status reads"),
        ProcessStatus::Stopped
    );
    let snapshot = manager
        .inspect(process_id)
        .await
        .expect("PTY snapshot reads");
    assert_eq!(snapshot.guard_triggered, Some(GuardTrigger::OutputLimit));
    assert!(!format!("{snapshot:?}").contains("pty-guard"));
}

#[cfg(windows)]
#[tokio::test]
async fn output_guard_stops_a_pty_and_keeps_diagnostics_safe() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_pty_with_guards(
            None,
            "cmd.exe",
            &[
                "/C".to_string(),
                "for /L %i in (1,1,2147483647) do @echo pty-guard".to_string(),
            ],
            ".",
            TerminalSize::default(),
            ExecutionGuards::default().with_max_output_bytes(1024),
        )
        .await
        .expect("PTY process starts");
    assert_eq!(
        timeout(Duration::from_secs(3), manager.wait(process_id))
            .await
            .expect("PTY guard exits")
            .expect("PTY status reads"),
        ProcessStatus::Stopped
    );
    let snapshot = manager
        .inspect(process_id)
        .await
        .expect("PTY snapshot reads");
    assert_eq!(snapshot.guard_triggered, Some(GuardTrigger::OutputLimit));
    assert!(!format!("{snapshot:?}").contains("pty-guard"));
}

#[cfg(unix)]
#[tokio::test]
async fn output_guard_stops_a_pipe_without_unbounded_retention() {
    let manager = ProcessManager::default();
    let guards = ExecutionGuards::default().with_max_output_bytes(1024);
    let process_id = manager
        .spawn_with_guards(
            None,
            "sh",
            &["-c".to_string(), "yes guard".to_string()],
            ".",
            guards,
        )
        .await
        .expect("process starts");
    let status = timeout(Duration::from_secs(3), manager.wait(process_id))
        .await
        .expect("guarded process exits")
        .expect("status reads");
    assert_eq!(status, ProcessStatus::Stopped);
    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert_eq!(snapshot.guard_triggered, Some(GuardTrigger::OutputLimit));
    assert!(snapshot.total_output_bytes >= 1024);
    assert!(snapshot.buffered_bytes <= 256 * 1024);
    assert!(!format!("{snapshot:?}").contains("yes guard"));
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn zero_output_guard_stops_on_the_first_non_empty_chunk() {
    let manager = ProcessManager::default();
    #[cfg(unix)]
    let process_id = manager
        .spawn_with_guards(
            None,
            "sh",
            &["-c".to_string(), "yes zero-guard".to_string()],
            ".",
            ExecutionGuards::default().with_max_output_bytes(0),
        )
        .await
        .expect("process starts");
    #[cfg(windows)]
    let process_id = manager
        .spawn_with_guards(
            None,
            "cmd.exe",
            &[
                "/C".to_string(),
                "for /L %i in (1,1,2147483647) do @echo zero-guard".to_string(),
            ],
            ".",
            ExecutionGuards::default().with_max_output_bytes(0),
        )
        .await
        .expect("process starts");
    assert_eq!(
        timeout(Duration::from_secs(3), manager.wait(process_id))
            .await
            .expect("guarded process exits")
            .expect("status reads"),
        ProcessStatus::Stopped
    );
    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert_eq!(snapshot.guard_triggered, Some(GuardTrigger::OutputLimit));
    assert!(snapshot.total_output_bytes > 0);
}

#[cfg(windows)]
#[tokio::test]
async fn output_guard_stops_a_pipe_without_unbounded_retention() {
    let manager = ProcessManager::default();
    let guards = ExecutionGuards::default().with_max_output_bytes(1024);
    let process_id = manager
        .spawn_with_guards(
            None,
            "cmd.exe",
            &[
                "/C".to_string(),
                "for /L %i in (1,1,2147483647) do @echo guard".to_string(),
            ],
            ".",
            guards,
        )
        .await
        .expect("process starts");
    let status = timeout(Duration::from_secs(3), manager.wait(process_id))
        .await
        .expect("guarded process exits")
        .expect("status reads");
    assert_eq!(status, ProcessStatus::Stopped);
    let snapshot = manager.inspect(process_id).await.expect("snapshot reads");
    assert_eq!(snapshot.guard_triggered, Some(GuardTrigger::OutputLimit));
    assert!(snapshot.total_output_bytes >= 1024);
    assert!(snapshot.buffered_bytes <= 256 * 1024);
    assert!(!format!("{snapshot:?}").contains("2147483647"));
}

#[cfg(unix)]
#[tokio::test]
async fn idle_and_total_guards_stop_processes_with_safe_reasons() {
    let manager = ProcessManager::default();
    let idle_id = manager
        .spawn_with_guards(
            None,
            "sh",
            &["-c".to_string(), "sleep 30".to_string()],
            ".",
            ExecutionGuards::default().with_idle_timeout(Duration::from_millis(40)),
        )
        .await
        .expect("idle process starts");
    assert_eq!(
        manager.wait(idle_id).await.expect("idle status"),
        ProcessStatus::Stopped
    );
    assert_eq!(
        manager
            .inspect(idle_id)
            .await
            .expect("idle snapshot")
            .guard_triggered,
        Some(GuardTrigger::IdleTimeout)
    );

    let total_id = manager
        .spawn_with_guards(
            None,
            "sh",
            &[
                "-c".to_string(),
                "while :; do printf x; sleep 0.01; done".to_string(),
            ],
            ".",
            ExecutionGuards::default()
                .with_idle_timeout(Duration::from_secs(1))
                .with_total_wait_timeout(Duration::from_millis(80)),
        )
        .await
        .expect("total process starts");
    assert_eq!(
        manager.wait(total_id).await.expect("total status"),
        ProcessStatus::Stopped
    );
    assert_eq!(
        manager
            .inspect(total_id)
            .await
            .expect("total snapshot")
            .guard_triggered,
        Some(GuardTrigger::TotalWaitTimeout)
    );
}

#[cfg(windows)]
#[tokio::test]
async fn idle_guard_stops_a_quiet_pipe() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_with_guards(
            None,
            "cmd.exe",
            &["/C".to_string(), "ping 127.0.0.1 -n 30 > NUL".to_string()],
            ".",
            ExecutionGuards::default().with_idle_timeout(Duration::from_millis(40)),
        )
        .await
        .expect("idle process starts");
    assert_eq!(
        timeout(Duration::from_secs(3), manager.wait(process_id))
            .await
            .expect("idle process exits")
            .expect("idle status"),
        ProcessStatus::Stopped
    );
    assert_eq!(
        manager
            .inspect(process_id)
            .await
            .expect("idle snapshot")
            .guard_triggered,
        Some(GuardTrigger::IdleTimeout)
    );
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn wait_timeout_cancels_only_the_caller_wait() {
    let manager = ProcessManager::default();
    #[cfg(unix)]
    let process_id = manager
        .spawn(None, "sh", &["-c".to_string(), "sleep 1".to_string()], ".")
        .await
        .expect("process starts");
    #[cfg(windows)]
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &["/C".to_string(), "ping 127.0.0.1 -n 30 > NUL".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    assert_eq!(
        manager
            .wait_timeout(process_id, Duration::from_millis(10))
            .await
            .expect("wait timeout reads"),
        None
    );
    manager
        .stop(process_id)
        .await
        .expect("stop remains available");
    assert_eq!(
        manager.wait(process_id).await.expect("status reads"),
        ProcessStatus::Stopped
    );
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn wait_with_cancel_returns_without_stopping_the_process() {
    let manager = ProcessManager::default();
    #[cfg(unix)]
    let process_id = manager
        .spawn(None, "sh", &["-c".to_string(), "sleep 1".to_string()], ".")
        .await
        .expect("process starts");
    #[cfg(windows)]
    let process_id = manager
        .spawn(
            None,
            "cmd.exe",
            &["/C".to_string(), "ping 127.0.0.1 -n 30 > NUL".to_string()],
            ".",
        )
        .await
        .expect("process starts");
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let wait = {
        let manager = manager.clone();
        tokio::spawn(async move { manager.wait_with_cancel(process_id, cancel_rx).await })
    };
    cancel_tx.send(true).expect("cancellation sends");
    assert_eq!(
        wait.await.expect("wait task joins").expect("wait succeeds"),
        None
    );
    assert_eq!(
        manager.status(process_id).await.expect("status reads"),
        ProcessStatus::Running
    );
    manager.stop(process_id).await.expect("process stops");
}

#[cfg(unix)]
#[tokio::test]
async fn redacted_env_values_do_not_enter_process_output() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_pty_with_env_redacted(
            None,
            "sh",
            &[
                "-c".to_string(),
                "printf prefix; printf %s \"$AGENTD_TEST_SECRET\"; printf suffix".to_string(),
            ],
            ".",
            TerminalSize::default(),
            &[("AGENTD_TEST_SECRET".to_string(), "redact-me".to_string())],
            &["redact-me".to_string()],
        )
        .await
        .expect("PTY process starts");
    manager.wait(process_id).await.expect("PTY process exits");
    let output = manager.output(process_id).await.expect("output reads");
    let output = output
        .iter()
        .map(|chunk| String::from_utf8_lossy(&chunk.data))
        .collect::<String>();
    assert_eq!(output, "prefix[REDACTED]suffix");
    assert!(!output.contains("redact-me"));
}

#[cfg(windows)]
#[tokio::test]
async fn spawn_pty_with_env_injects_values_into_pty_processes() {
    let manager = ProcessManager::default();
    let process_id = manager
        .spawn_pty_with_env(
            None,
            "cmd.exe",
            &["/C".to_string(), "echo %AGENTD_TEST_ENV%".to_string()],
            ".",
            TerminalSize::default(),
            &[("AGENTD_TEST_ENV".to_string(), "pty-value".to_string())],
        )
        .await
        .expect("PTY process starts");
    manager.wait(process_id).await.expect("PTY process exits");
    let output = manager.output(process_id).await.expect("output reads");
    assert!(output
        .iter()
        .any(|chunk| chunk.data.windows(9).any(|value| value == b"pty-value")));
}
