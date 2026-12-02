use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{RecvTimeoutError, bounded};
use std::io::{PipeReader, Read};
use std::thread;
use std::time::Duration;

use crate::utils::{CONNECT_TIMEOUT, DISCONNECT_TIMEOUT, LAUNCH_TIMEOUT};

/// Helper function to wait for hub to start listening.
pub fn hub_up(out_hub: &PipeReader) -> Result<()> {
    wait_text_with_deadline(out_hub, "Listening on", LAUNCH_TIMEOUT)
        .map_err(|_| anyhow!("hub daemon did not start listening within time limit"))
}

/// Helper function to wait for node to connect to hub.
pub fn node_up(out_node: &PipeReader) -> Result<()> {
    wait_text_with_deadline(out_node, "Connected to hub", CONNECT_TIMEOUT)
        .map_err(|_| anyhow!("node daemon did not connect to hub within time limit"))
}

/// Helper function to wait for node to disconnect from hub.
pub fn node_down(out_hub: &PipeReader) -> Result<()> {
    wait_text_with_deadline(
        out_hub,
        "Error while handling remote connection",
        DISCONNECT_TIMEOUT,
    )
    .map_err(|_| anyhow!("node did not disconnect from hub within time limit"))
}

/// Waits for `text` in `reader` until `deadline`.
///
/// This function is a combination of `run_with_deadline` and `wait_for`.
pub fn wait_text_with_deadline(
    reader: &PipeReader,
    text: &'static str,
    deadline: Duration,
) -> Result<()> {
    let mut reader = reader.try_clone()?;
    run_with_deadline(move || wait_for(&mut reader, text), deadline).map_err(|e| match e {
        RecvTimeoutError::Timeout => anyhow!("timed out waiting for {text:?}"),
        RecvTimeoutError::Disconnected => anyhow!("wait_for function panicked"),
    })?
}

/// Runs `func` in a thread with a deadline.
///
/// If `func` returns in time, relays its return value inside `Ok`.
///
/// Otherwise, returns a `mpsc::RecvTimeoutError` error.
pub fn run_with_deadline<T, F>(
    func: F,
    deadline: Duration,
) -> std::result::Result<T, RecvTimeoutError>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = bounded::<T>(1);

    thread::spawn(move || {
        let _ = tx.send(func());
    });

    rx.recv_timeout(deadline)
}

/// Blocks and waits for certain text from `PipeReader`.
///
/// Note: This may drain extra buffer from reader beyond `text`.
pub fn wait_for(reader: &mut PipeReader, text: &str) -> Result<()> {
    let mut buffer = Vec::new();
    let target = text.as_bytes();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => bail!("{text:?} not found in output when EOF occurred"),
            Ok(n) => {
                buffer.drain(..buffer.len().saturating_sub(target.len().saturating_sub(1)));
                buffer.extend_from_slice(&chunk[..n]);
                if buffer
                    .windows(target.len())
                    .find(|w| *w == target)
                    .is_some()
                {
                    return Ok(());
                }
            }
            Err(e) => bail!("{e}"),
        }
    }
}
