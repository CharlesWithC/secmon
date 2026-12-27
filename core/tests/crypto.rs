use anyhow::{Result, anyhow};
use std::collections::HashMap;
use std::thread;
use std::time::Duration;

use crate::utils::child::DaemonChild;
use crate::utils::{CONNECT_TIMEOUT, DISCONNECT_TIMEOUT};

mod utils;

/// Stress test with lots of node and client connections, with noise (psk w/o whitelist) enabled.
///
/// This also checks hub thread and open file descriptor count for potential leaks.
#[test]
fn stress_test() -> Result<()> {
    const NODE_COUNT: usize = 1000;

    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(NODE_COUNT, true, true, false);

    // spawn hub
    println!("Spawning hub daemon");
    let mut child_hub = utils::spawn_hub(cfg_hub, &socket, None)?;
    child_hub.wait_for_hub_up()?;
    thread::sleep(Duration::from_millis(50));
    let proc_s = utils::proc::get_proc(child_hub.id())?;

    // spawn nodes
    println!("Spawning {NODE_COUNT} node daemons");
    let mut child_nodes: Vec<DaemonChild> = Vec::new();
    for cfg_node in cfg_nodes.iter() {
        let child_node = utils::spawn_node(cfg_node.clone(), &socket, None)?;
        child_nodes.push(child_node);
    }
    child_hub.wait_for(
        format!("was assigned serial {NODE_COUNT}").as_str(),
        CONNECT_TIMEOUT,
        anyhow!("node #{NODE_COUNT} did not connect to hub within time limit"),
    )?;

    // test list nodes
    let nodes = socket.list_nodes(None)?;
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
        socket.list_nodes(None)?,
        |nodes| !nodes.iter().any(|node| node.connected),
        |nodes| {
            *nodes = socket.list_nodes(None)?;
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

/// Test to ensure wrong psk breaks handshake.
#[test]
fn wrong_psk() -> Result<()> {
    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, true, true, false);
    let mut cfg_node = cfg_nodes.first().unwrap().clone();
    cfg_node.noise.preshared_key = secmon::crypto::Key::default();

    // spawn hub
    println!("Spawning hub daemon");
    let mut child_hub = utils::spawn_hub(cfg_hub, &socket, None)?;
    child_hub.wait_for_hub_up()?;

    // spawn node with wrong psk
    println!("Spawning node daemon with wrong psk");
    let mut _child_node = utils::spawn_node(cfg_node, &socket, None)?;

    child_hub.wait_for(
        "decrypt error",
        CONNECT_TIMEOUT,
        anyhow!("node should not be able to complete noise handshake"),
    )?;

    Ok(())
}

/// Test to ensure hub accepts node connection based on whitelist properly.
///
/// 1. Check if node with whitelisted public key and hostname can connect.
/// 2. Check if node with whitelisted public key but wrong hostname can connect.
/// 3. Check if node with non-whitelisted public key can connect.
#[test]
fn node_whitelist() -> Result<()> {
    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(3, true, true, true);
    let mut cfg_nodes_iter = cfg_nodes.iter();

    // spawn hub
    println!("Spawning hub daemon");
    let mut child_hub = utils::spawn_hub(cfg_hub, &socket, None)?;
    child_hub.wait_for_hub_up()?;

    // spawn node with whitelisted public key and hostname
    println!("Spawning node daemon with whitelisted public key and hostname");
    let cfg_node = cfg_nodes_iter.next().unwrap().clone();
    let mut child_node = utils::spawn_node(cfg_node, &socket, None)?;
    child_node.wait_for_node_up()?;
    child_node.kill()?;

    // spawn node with whitelisted public key but wrong hostname
    println!("Spawning node daemon with whitelisted public key and but wrong hostname");
    let mut cfg_node = cfg_nodes_iter.next().unwrap().clone();
    let hostname = utils::config::random_hostname();
    cfg_node.hostname = hostname.clone();
    let mut child_node = utils::spawn_node(cfg_node, &socket, None)?;
    child_hub.wait_for(
        format!("claims to be {hostname:?}").as_str(),
        CONNECT_TIMEOUT,
        anyhow!("hub should reject node connection because hostname is not whitelisted"),
    )?;
    child_node.kill()?;

    // spawn node with non-whitelisted public key
    println!("Spawning node daemon with non-whitelisted public key");
    let mut cfg_node = cfg_nodes_iter.next().unwrap().clone();
    cfg_node.noise.private_key = secmon::utils::gen_keypair().0;
    let mut child_node = utils::spawn_node(cfg_node, &socket, None)?;
    child_hub.wait_for(
        "Node public key is not whitelisted",
        CONNECT_TIMEOUT,
        anyhow!("hub should reject node connection because public key is not whitelisted"),
    )?;
    child_node.kill()?;

    Ok(())
}

/// Test to ensure hub disconnects node if node does not complete handshake within `NOISE_HANDSHAKE_TIMEOUT`.
#[test]
fn handshake_timeout() -> Result<()> {
    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, true, true, false);

    // spawn hub
    println!("Spawning hub daemon");
    let mut child_hub = utils::spawn_hub(cfg_hub, &socket, None)?;
    child_hub.wait_for_hub_up()?;

    // spawn node with fault
    println!("Spawning node daemon with fault");
    let env = HashMap::from([("FAULT_NODE_STALL".to_owned(), "true".to_owned())]);
    let mut _child_node =
        utils::spawn_node(cfg_nodes.first().unwrap().clone(), &socket, Some(env))?;

    child_hub.wait_for(
        "failed to complete noise protocol handshake",
        secmon::crypto::NOISE_HANDSHAKE_TIMEOUT + Duration::from_millis(500),
        anyhow!("hub should close connection with node after noise handshake timeout"),
    )?;

    Ok(())
}
