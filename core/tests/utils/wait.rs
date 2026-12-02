use anyhow::{Result, anyhow};
use std::thread;
use std::time::{Duration, Instant};

use crate::utils::child::DaemonChild;
use crate::utils::{CONNECT_TIMEOUT, DISCONNECT_TIMEOUT, LAUNCH_TIMEOUT};

/// Helper function to wait for hub to start listening.
pub fn hub_up(child: &mut DaemonChild) -> Result<()> {
    // double wait: first implies unix socket is up, second implies tcp socket is up
    wait_for(child, "Listening on", LAUNCH_TIMEOUT)
        .map_err(|_| anyhow!("hub daemon did not start listening within time limit"))?;
    wait_for(child, "Listening on", LAUNCH_TIMEOUT)
        .map_err(|_| anyhow!("hub daemon did not start listening within time limit"))
}

/// Helper function to wait for node to connect to hub.
pub fn node_up(child: &mut DaemonChild) -> Result<()> {
    wait_for(child, "Connected to hub", CONNECT_TIMEOUT)
        .map_err(|_| anyhow!("node daemon did not connect to hub within time limit"))
}

/// Helper function to wait for node to disconnect from hub.
pub fn node_down(child: &mut DaemonChild) -> Result<()> {
    wait_for(
        child,
        "Error while handling remote connection",
        DISCONNECT_TIMEOUT,
    )
    .map_err(|_| anyhow!("node did not disconnect from hub within time limit"))
}

/// Blocks and waits for `text` from `child` output given a timeout.
///
/// If `text` is found within timeout, returns `Ok(())`. Otherwise, returns `Err("timeout")`.
///
/// This polls output on 1ms interval and drains output buffer until text is found.
pub fn wait_for(child: &mut DaemonChild, text: &str, timeout: Duration) -> Result<()> {
    let target = text.as_bytes();
    let start = Instant::now();
    loop {
        if Instant::now() - start > timeout {
            return Err(anyhow!("timeout"));
        }

        let chunk = child.peek(4096);

        if !chunk.is_empty() {
            let idx = chunk.windows(target.len()).position(|w| w == target);
            if let Some(idx) = idx {
                // drain buffer until first character after target
                child.seek(idx + target.len());
                return Ok(());
            } else {
                // darin buffer until only target.len()-1 bytes left
                // so first character from next chunk will be useful for next matching
                child.seek(chunk.len().saturating_sub(target.len().saturating_sub(1)));
            }
        }

        thread::sleep(Duration::from_millis(1));
    }
}
