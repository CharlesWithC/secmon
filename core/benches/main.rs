use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, TryRecvError};
use divan::Bencher;
use std::fmt;
use std::io::Write;
use std::time::Duration;
use tempfile::NamedTempFile;

use secmon::config;
use secmon::models::packet::{ExecPayload, ExecStatus, ExecUpdatePayload};
use secmon_utils::client as client_utils;

use crate::utils::child::DaemonChild;

#[path = "../tests/utils/mod.rs"]
mod utils;

/// Benchmark configuration
#[derive(Copy, Clone)]
struct BenchCase {
    /// Number of nodes
    nodes: usize,
    /// Number of `Request::Execute` to send to each node
    execs: usize,
    /// Whether to enable noise protocol
    noise: bool,
}

impl fmt::Display for BenchCase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let noise = if self.noise { "on" } else { "off" };
        write!(f, "noise-{noise}/nodes-{}/execs-{}", self.nodes, self.execs)
    }
}

/// Generate benchmark cases for `nodes = 10..10^4` with `noise = true/false`.
fn bench_cases() -> Vec<BenchCase> {
    let mut cases = Vec::new();
    for noise in [false, true] {
        for nodes in [1, 10, 100, 1000] {
            for execs in [0, 1, 10, 100] {
                cases.push(BenchCase {
                    nodes,
                    execs,
                    noise,
                });
            }
        }
    }
    cases
}

/// Setup benchmark configuration and run benchmark.
#[divan::bench(args = bench_cases(), sample_size = 1, sample_count = 3)]
fn bench(bencher: Bencher, case: BenchCase) {
    // reuse noise keys so we save time on setup
    let cfg_pair = utils::config::pair(case.nodes, case.noise, case.noise, case.noise);
    bencher
        .with_inputs(|| cfg_pair.clone())
        .bench_values(|(cfg_hub, cfg_nodes)| run(case, cfg_hub, cfg_nodes));
}

/// Benchmark given `case`.
fn run(
    case: BenchCase,
    cfg_hub: config::HubConfig,
    mut cfg_nodes: Vec<config::NodeConfig>,
) -> Result<()> {
    let socket = utils::socket::TempSocket::new()?;

    // use two lines of echo, so result is split
    const COMMAND_LABEL: &str = "echo";
    const ECHO_LINE_1: &str = "hello";
    const ECHO_LINE_2: &str = "world";
    let mut script_file = NamedTempFile::new()?;
    let script_path = script_file.path().to_str().unwrap().to_owned();
    write!(script_file, "echo {ECHO_LINE_1}; echo {ECHO_LINE_2}")?;

    // spawn hub
    let mut child_hub = utils::spawn_hub(cfg_hub, &socket, None)?;
    child_hub.wait_for_hub_up()?;

    // spawn nodes
    let mut child_nodes: Vec<DaemonChild> = Vec::new();
    for cfg_node in cfg_nodes.iter_mut() {
        cfg_node
            .command_allowlist
            .insert(COMMAND_LABEL.to_owned(), format!("bash {script_path}"));
        let child_node = utils::spawn_node(cfg_node.clone(), &socket, None)?;
        child_nodes.push(child_node);
    }
    child_hub.wait_for(
        format!("was assigned serial {}", case.nodes).as_str(),
        Duration::MAX,
        anyhow!("some billion years have passed"),
    )?;

    // response receiver + stage of execute
    // stage = 0: requested | 1: received first echo | 2: received second echo | -> drop on success
    let mut rxs = Vec::<(Receiver<client_utils::ExecUpdate>, u32)>::new();

    // execute commands
    let nodes = socket.list_nodes(None)?;
    for node in nodes {
        for _ in 0..case.execs {
            let rx = socket.execute(node.serial, ExecPayload::Label(COMMAND_LABEL.to_owned()))?;
            rxs.push((rx, 0));
        }
    }

    // get response for execute
    while !rxs.is_empty() {
        for (rx, stage) in rxs.iter_mut() {
            let data = match rx.try_recv() {
                Ok(resp) => resp,
                Err(TryRecvError::Disconnected) => panic!("channel should be alive"),
                Err(TryRecvError::Empty) => continue,
            };

            let Ok(data) = data else {
                panic!("error occurred during execute");
            };

            match data {
                (ExecStatus::Pending, Some(ExecUpdatePayload::Line(s)))
                    if s.as_str() == ECHO_LINE_1 =>
                {
                    *stage = 1
                }
                (ExecStatus::Pending, Some(ExecUpdatePayload::Line(s)))
                    if s.as_str() == ECHO_LINE_2 =>
                {
                    *stage = 2
                }
                (ExecStatus::Success, None) => *stage = 3,
                _ => panic!("result should be matched"),
            }
        }

        rxs.retain(|(_, stage)| *stage < 3);
    }

    Ok(())
}

fn main() {
    divan::main();
}
