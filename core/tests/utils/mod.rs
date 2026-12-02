// Note: We observe hub behavior by connecting as client via unix socket.
// This implies an error may be caused by either `hub/remote.rs` or `hub/local.rs`,
// depending on whether it occurred on the hub-node link or the hub-client link.
//
// Note: Unique port and unix socket are used for each test to allow parallel testing.
//
// Note: We add quotation marks manually when dealing with keys, as keys are redacted in debug formatting.

#![allow(dead_code)] // make linters happy

use anyhow::{Result, anyhow};
use std::fmt;
use std::io::{self, BufRead, BufReader, PipeReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tempfile::{NamedTempFile, TempDir, tempdir};

use crate::utils::child::AutokillChild;

pub mod child;
pub mod config;
pub mod wait;

pub const LAUNCH_TIMEOUT: Duration = Duration::from_millis(1000); // timeout for hub/node launch
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(3000); // timeout for node to reconnect to hub
pub const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(1000); // timeout for hub to detect that a node disconnected

pub enum Daemon {
    Hub,
    Node,
}

impl fmt::Debug for Daemon {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl fmt::Display for Daemon {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Hub => "hub",
                Self::Node => "node",
            }
        )
    }
}

/// Writes config to tempfile and spawns hub or node.
///
/// Return value is a tuple: (child, output pipe).
///
/// Note: Config file is deleted at function return, since we do not need to preserve it.
pub fn spawn_daemon(
    daemon: Daemon,
    config: &secmon::config::Config,
    sock_path: &Path,
) -> Result<(AutokillChild, PipeReader)> {
    let config_str = toml::to_string(&config)?;
    let mut config_file = NamedTempFile::new()?;
    config_file.write_all(config_str.as_bytes())?;
    config_file.flush()?;

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_secmon"));
    cmd.args([
        daemon.to_string().as_str(),
        "-c",
        config_file.path().to_str().unwrap(),
        "--unix-socket",
        sock_path.to_str().unwrap(),
    ]);
    println!(
        "Using args {:?}",
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<String>>()
    );
    let (child, reader) = spawn_cmd(cmd)?;
    wait::wait_text_with_deadline(&reader, "Using config", LAUNCH_TIMEOUT)
        .map_err(|_| anyhow!("{daemon} daemon did not load config within time limit"))?;

    Ok((child, reader))
}

/// Spawns `cmd` with `stdout` and `stderr` merged to one pipe.
pub fn spawn_cmd(mut cmd: Command) -> io::Result<(AutokillChild, PipeReader)> {
    let (reader, writer) = io::pipe()?;
    let cmd = cmd.stdout(writer.try_clone()?).stderr(writer);
    let child = AutokillChild::spawn(cmd)?;
    Ok((child, reader))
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
    Ok((dir, sock))
}
