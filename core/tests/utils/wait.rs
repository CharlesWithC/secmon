use anyhow::{Result, anyhow};
use secmon::models::hub::UNIX_KEEPALIVE_INTERVAL;
use std::thread;
use std::time::{Duration, Instant};

use crate::utils::child::DaemonChild;
use crate::utils::{CONNECT_TIMEOUT, DISCONNECT_TIMEOUT, LAUNCH_TIMEOUT, NODE_UPDATE_TIMEOUT};

impl DaemonChild {
    /// Blocks and waits for `text` from output given `timeout`.
    ///
    /// If `text` is found within timeout, returns `Ok(())`. Otherwise, returns `Err(error)`.
    ///
    /// This polls output on 1ms interval and drains output buffer until `text`.
    pub fn wait_for(&mut self, text: &str, timeout: Duration, error: anyhow::Error) -> Result<()> {
        let target = text.as_bytes();
        let start = Instant::now();
        loop {
            if Instant::now() - start > timeout {
                return Err(error);
            }

            let chunk = self.peek(4096);

            if !chunk.is_empty() {
                let idx = chunk.windows(target.len()).position(|w| w == target);
                if let Some(idx) = idx {
                    // drain buffer until first character after target
                    self.seek(idx + target.len());
                    return Ok(());
                } else {
                    // darin buffer until only target.len()-1 bytes left
                    // so first character from next chunk will be useful for next matching
                    self.seek(chunk.len().saturating_sub(target.len().saturating_sub(1)));
                }
            }

            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Helper function to wait for hub to start listening.
    pub fn wait_for_hub_up(&mut self) -> Result<()> {
        // double wait: first implies unix socket is up, second implies tcp socket is up
        self.wait_for(
            "Listening on",
            LAUNCH_TIMEOUT,
            anyhow!("hub daemon did not start listening within time limit"),
        )?;
        self.wait_for(
            "Listening on",
            LAUNCH_TIMEOUT,
            anyhow!("hub daemon did not start listening within time limit"),
        )
    }

    /// Helper function to wait for node to connect to hub.
    pub fn wait_for_node_up(&mut self) -> Result<()> {
        self.wait_for(
            "Connected to hub",
            CONNECT_TIMEOUT,
            anyhow!("node daemon did not connect to hub within time limit"),
        )
    }

    /// Helper function to wait for node to send an update to hub.
    pub fn wait_for_node_update(&mut self) -> Result<()> {
        self.wait_for(
            "NodeUpdate",
            NODE_UPDATE_TIMEOUT,
            anyhow!("hub did not receive a node update within time limit"),
        )
    }

    /// Helper function to wait for node to disconnect from hub.
    pub fn wait_for_node_down(&mut self) -> Result<()> {
        self.wait_for(
            "Error while handling remote connection",
            DISCONNECT_TIMEOUT,
            anyhow!("node did not disconnect from hub within time limit"),
        )
    }

    /// Helper function to wait for client to disconnect from hub.
    pub fn wait_for_client_disconnect(&mut self) -> Result<()> {
        self.wait_for(
            "Error while handling local connection",
            UNIX_KEEPALIVE_INTERVAL * 3, // give it some extra time
            anyhow!("client did not disconnect from hub within time limit"),
        )
    }
}

/// Wait for `cond(state)` to be satisfied within `timeout` ms,
/// by polling and calling `upd(state)` every `poll_interval` ms.
///
/// Note: First condition check happens immediately when `wait_cond` is called.
///
/// Returns tuple `(ok, wait_time, state)`.
/// - `ok=true` only if `cond` is satisfied within `timeout`.
/// - `wait_time` is time took before `cond` is satisfied / timeout.
/// - `state` is the final state before `cond` is satisfied / timeout.
pub fn wait_cond<T, F, G>(
    mut state: T,
    cond: F,
    mut upd: G,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<(bool, Duration, T)>
where
    F: Fn(&T) -> bool,
    G: FnMut(&mut T) -> Result<()>,
{
    let start_time = Instant::now();
    for _ in 0..timeout.as_millis() / poll_interval.as_millis() {
        if cond(&state) {
            return Ok((true, Instant::now() - start_time, state));
        }
        thread::sleep(poll_interval);
        upd(&mut state)?;
    }
    Ok((cond(&state), Instant::now() - start_time, state))
}
