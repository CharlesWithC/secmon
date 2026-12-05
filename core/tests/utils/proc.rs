use anyhow::Result;
use std::fs;
use std::io::{self};
use std::time::Duration;

use crate::utils;

/// Thread and open file descriptor count from a process.
#[derive(Copy, Clone, PartialEq, Eq, Default)]
pub struct Proc {
    /// Thread count from `/proc/{pid}/task`.
    pub tc: usize,
    /// Open file descriptor count from `/proc/{pid}/fd`.
    pub fdc: usize,
}

/// Returns `Proc` for process `pid`.
pub fn get_proc(pid: u32) -> io::Result<Proc> {
    let tc = fs::read_dir(format!("/proc/{pid}/task"))?.count();
    let fdc = fs::read_dir(format!("/proc/{pid}/fd"))?.count();
    Ok(Proc { tc, fdc })
}

/// Helper function to wait until `get_proc(pid)` is same as `proc_s`, or timeout after 1000ms.
///
/// If not the same, then assertion will fail.
pub fn assert_proc(pid: u32, proc_s: Proc) -> Result<()> {
    let (ok, wait_time, proc) = utils::wait::wait_cond(
        get_proc(pid)?,
        |proc| *proc == proc_s,
        |proc| {
            *proc = get_proc(pid)?;
            Ok(())
        },
        Duration::from_millis(1000),
        Duration::from_millis(10),
    )?;

    println!("tc = {}, fdc = {}", proc.tc, proc.fdc);
    println!(
        "Thread count and open file descriptor count lookup completed in {}ms",
        wait_time.as_millis()
    );
    assert!(
        ok,
        "Number of threads (tc) and open file descriptors (fdc) should be same as at start time (tc = {} -> {}, fdc = {} -> {})",
        proc_s.tc, proc.tc, proc_s.fdc, proc.fdc
    );

    Ok(())
}
