// Note: We observe hub behavior by connecting as client via unix socket.
// This implies an error may be caused by either `hub/remote.rs` or `hub/local.rs`,
// depending on whether it occurred on the hub-node link or the hub-client link.
//
// Note: Unique port and unix socket are used for each test to allow parallel testing.
//
// Note: We add quotation marks manually when dealing with keys, as keys are redacted in debug formatting.

#![allow(dead_code)] // make linters happy

use anyhow::{Result, anyhow, bail};
use std::io::{self, BufRead, BufReader, PipeReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;
use tempfile::{NamedTempFile, TempDir, tempdir};

use crate::utils::child::AutokillChild;

pub mod child;
pub mod config;

pub const LAUNCH_TIMEOUT: Duration = Duration::from_millis(100); // timeout for hub/node launch
pub const RECONNECT_TIMEOUT: Duration = Duration::from_millis(3000); // timeout for node to reconnect to hub
pub const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(100); // timeout for hub to detect that a node disconnected

pub enum Daemon {
    Hub,
    Node,
}

/// Writes config to tempfile and spawns hub or node.
///
/// Return value is a tuple: (child, output pipe).
///
/// Note: Config file is deleted at function return, since we do not need to preserve it.
pub fn spawn_daemon(
    daemon: Daemon,
    cfg_str: &String,
    sock_path: &Path,
) -> Result<(AutokillChild, PipeReader)> {
    let mut config_file = NamedTempFile::new()?;
    config_file.write_all(cfg_str.as_bytes())?;
    config_file.flush()?;

    let (daemon_str, wait_text) = match daemon {
        Daemon::Hub => ("hub", "Listening on"),
        Daemon::Node => ("node", "Connected to hub"),
    };

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_secmon"));
    cmd.env("SECMON_SOCK", sock_path);
    cmd.args([daemon_str, "-c", config_file.path().to_str().unwrap()]);
    let (child, reader) = spawn_cmd(cmd)?;
    wait_text_with_deadline(&reader, wait_text, LAUNCH_TIMEOUT)
        .map_err(|_| anyhow!("{daemon_str} daemon did not start properly within time limit"))?;

    Ok((child, reader))
}

/// Spawns `cmd` with `stdout` and `stderr` merged to one pipe.
pub fn spawn_cmd(mut cmd: Command) -> io::Result<(AutokillChild, PipeReader)> {
    let (reader, writer) = io::pipe()?;
    let cmd = cmd.stdout(writer.try_clone()?).stderr(writer);
    let child = AutokillChild::spawn(cmd)?;
    Ok((child, reader))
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
    let (tx, rx) = mpsc::channel::<T>();

    thread::spawn(move || {
        let _ = tx.send(func());
    });

    rx.recv_timeout(deadline)
}

/// Blocks and waits for certain text from `PipeReader`.
pub fn wait_for(reader: &mut PipeReader, text: &str) -> Result<()> {
    let mut buffer = Vec::new();
    let target = text.as_bytes();
    let mut chunk = [0u8; 64];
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

/// Debug helper to drain and print `reader` (note: this may block).
pub fn drain_and_print(reader: PipeReader) -> io::Result<()> {
    for line in BufReader::new(reader).lines() {
        println!("{}", line?);
    }
    Ok(())
}

/// Creates a tempdir for secmon socket, and returns (tempdir, socket path).
///
/// TempDir is necessary because hub daemon creates a lock file for socket in same directory.
///
/// Side effect: Calls `set_secmon_sock` internally for convenience.
///
/// Note: Drop tempdir to clean up both socket and lock file.
pub fn make_sock_dir() -> Result<(TempDir, PathBuf)> {
    let dir = tempdir()?;
    let sock = dir.path().join("secmon.sock");
    set_secmon_sock(sock.as_ref());
    Ok((dir, sock))
}

/// Sets `SECMON_SOCK` env var to trick `get_socket_path()`, which `secmon_http::utils` depends on.
pub fn set_secmon_sock(sock: &Path) {
    // should be safe as we don't have threads reading/writing this env var
    unsafe { std::env::set_var("SECMON_SOCK", sock) };
}
