#![cfg(unix)]

use super::*;

use tokio::time::{sleep, Duration};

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
}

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
}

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
}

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
    timeout(Duration::from_secs(2), manager.shutdown())
        .await
        .expect("shutdown completes");
    assert!(matches!(
        manager.status(process_id).await,
        Err(ProcessError::NotFound(_))
    ));
}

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
