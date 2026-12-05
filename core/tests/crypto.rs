use std::{thread, time::Duration};

use anyhow::{Result, anyhow};

use crate::utils::child::DaemonChild;
use crate::utils::{CONNECT_TIMEOUT, DISCONNECT_TIMEOUT};

mod utils;

/// Stress test with lots of node and client connections, with noise enabled.
///
/// This also checks hub thread and open file descriptor count for potential leaks.
#[test]
fn stress_test() -> Result<()> {
    const NODE_COUNT: usize = 1000;

    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(NODE_COUNT, true, true, false);

    // spawn hub
    println!("Spawning hub daemon");
    let mut child_hub = utils::spawn_daemon(
        utils::Daemon::Hub,
        &secmon::config::Config {
            hub: cfg_hub,
            ..Default::default()
        },
        &socket,
        None,
    )?;
    child_hub.wait_for_hub_up()?;
    thread::sleep(Duration::from_millis(50));
    let proc_s = utils::proc::get_proc(child_hub.id())?;
    println!("tc = {}, fdc = {}", proc_s.tc, proc_s.fdc);

    // spawn nodes
    println!("Spawning {NODE_COUNT} node daemons");
    let mut child_nodes: Vec<DaemonChild> = Vec::new();
    for cfg_node in cfg_nodes.iter() {
        let child_node = utils::spawn_daemon(
            utils::Daemon::Node,
            &secmon::config::Config {
                node: cfg_node.clone(),
                ..Default::default()
            },
            &socket,
            None,
        )?;
        child_nodes.push(child_node);
    }
    child_hub.wait_for(
        format!("was assigned serial {NODE_COUNT}").as_str(),
        CONNECT_TIMEOUT,
        anyhow!("node #{NODE_COUNT} did not connect to hub within time limit"),
    )?;

    // test list nodes
    let nodes = socket.list_nodes()?;
    assert!(
        nodes.len() == NODE_COUNT && nodes.iter().all(|node| node.connected),
        "{NODE_COUNT} nodes should be connected to hub: got {} nodes and {} connected",
        nodes.len(),
        nodes.iter().filter(|node| node.connected).count()
    );

    // kill all nodes
    println!("Killing all node daemons");
    for child_node in child_nodes.iter_mut() {
        child_node.kill()?;
    }

    // wait for all nodes to disconnect
    let (ok, wait_time, nodes) = utils::wait::wait_cond(
        socket.list_nodes()?,
        |nodes| !nodes.iter().any(|node| node.connected),
        |nodes| {
            *nodes = socket.list_nodes()?;
            Ok(())
        },
        DISCONNECT_TIMEOUT,
        Duration::from_millis(100),
    )?;
    println!("Node list lookup completed in {}ms", wait_time.as_millis());
    assert!(ok, "all nodes should be disconnected: {nodes:?}");

    // wait for client socket to disconnect (so tc/fdc stabilizes)
    utils::proc::assert_proc(child_hub.id(), proc_s)?;

    Ok(())
}

// Test to ensure basic noise handshake works.
// #[test]
// fn basic_handshake() {}

// Test to ensure wrong psk breaks handshake.
// #[test]
// fn wrong_psk() {}

// Test to ensure hub properly whitelists node based on public key and hostname.
// #[test]
// fn node_whitelist() {}

// Test to ensure hub disconnects if handshake is not completed within `NOISE_HANDSHAKE_MAXTIME`.
// #[test]
// fn handshake_timeout() {}
