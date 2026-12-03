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

    let (_sockdir, sock) = utils::make_sock_dir()?;
    let socket_path = sock.clone().into_string().unwrap();

    let (cfg_hub, cfg_nodes) = utils::config::config_full(NODE_COUNT, true, true, false);

    // spawn hub
    println!("Spawning hub daemon");
    let mut child_hub = utils::spawn_daemon(
        utils::Daemon::Hub,
        &secmon::config::Config {
            hub: cfg_hub,
            ..Default::default()
        },
        sock.as_path(),
    )?;
    child_hub.wait_for_hub_up()?;
    let tc_s = utils::thread_count(child_hub.id())?;
    let fdc_s = utils::open_fd_count(child_hub.id())?;
    println!("tc = {tc_s}, fdc = {fdc_s}");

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
            sock.as_path(),
        )?;
        child_nodes.push(child_node);
    }
    child_hub.wait_for(
        format!("was assigned serial {NODE_COUNT}").as_str(),
        CONNECT_TIMEOUT,
        anyhow!("node #{NODE_COUNT} did not connect to hub within time limit"),
    )?;

    // test list nodes
    let nodes = utils::list_nodes(&socket_path)?;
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
    let mut ok = false;
    let mut wait_time = 0;
    let mut nodes = utils::list_nodes(&socket_path)?;
    for _ in 0..DISCONNECT_TIMEOUT.as_millis() / 100 {
        if !nodes.iter().any(|node| node.connected) {
            ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
        wait_time += 100;
        nodes = utils::list_nodes(&socket_path)?;
    }
    println!("Node list lookup completed in {wait_time}ms");
    assert!(ok, "all nodes should be disconnected: {nodes:?}");

    // wait for client socket to disconnect (so tc/fdc stabilizes)
    let mut ok = false;
    let mut wait_time = 0;
    let mut tc = 0;
    let mut fdc = 0;
    for _ in 0..100 {
        tc = utils::thread_count(child_hub.id())?;
        fdc = utils::open_fd_count(child_hub.id())?;
        if tc == tc_s && fdc == fdc_s {
            ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
        wait_time += 10;
    }
    println!("tc = {tc}, fdc = {fdc}");
    println!("Thread count and open file descriptor count lookup completed in {wait_time}ms");
    assert!(
        ok,
        "Number of threads (tc) and open file descriptors (fdc) should be same as at start time (tc = {tc_s} -> {tc}, fdc = {fdc_s} -> {fdc})"
    );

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
