use anyhow::Result;
use std::{thread, time::Duration};

mod utils;

/// Sanity check on plain-text client-hub-node communications.
///
/// This is a bit beyond sanity check, but it covers all basic behaviors from oldest secmon design.
///
/// 1. Test basic hub-node connection (noise disabled).
/// 2. Test basic hub-client connection to list nodes.
/// 3. Disconnect node and test hub's `connected=false`.
/// 4. Reconnect node and test node is replaced rather than duplicate.
/// 5. Restart hub with `disconnect_grace_period=1`,`assume_hostname_unique=false`. Node should reconnect.
/// 6. Disconnect and reconnect node. This should lead to duplicate nodes in `list_nodes`.
/// 7. Disconnect node and wait up to 3 seconds. This should clear dormant nodes in `list_nodes`.
#[test]
fn sanity_check() -> Result<()> {
    let (_sockdir, sock) = utils::make_sock_dir()?;
    let socket_path = sock.clone().into_string().unwrap();

    // helper function to assert that one and only one node is in `nodes`, and its status matches `connected`.
    let assert_one_node = |connected: bool| -> Result<()> {
        let nodes = utils::list_nodes(&socket_path)?;
        assert!(
            nodes.len() == 1 && nodes.first().unwrap().connected == connected,
            "exactly one node with connected={connected:?} should be in list: {nodes:?}"
        );
        Ok(())
    };

    // generate config
    let (cfg_hub, cfg_nodes) = utils::config::config_full(1, false, false, false);
    let cfg_node = cfg_nodes.first().unwrap().clone();
    let node_hostname = cfg_node.hostname.clone();
    let mut config = secmon::config::Config {
        hub: cfg_hub,
        node: cfg_node,
        ..Default::default()
    };

    // spawn hub and node
    println!("Spawning hub and node daemons");
    let mut child_hub = utils::spawn_daemon(utils::Daemon::Hub, &config, sock.as_path())?;
    utils::wait::hub_up(&mut child_hub)?;
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, sock.as_path())?;
    utils::wait::node_up(&mut child_node)?;

    // test list nodes
    assert_one_node(true)?;
    let nodes = utils::list_nodes(&socket_path)?;
    assert!(
        nodes.first().unwrap().hostname == node_hostname,
        "node should have hostname {node_hostname}: {:?}",
        nodes.first()
    );

    // test node disconnect
    println!("Killing node");
    child_node.kill()?;
    utils::wait::node_down(&mut child_hub)?;
    assert_one_node(false)?;

    // test node reconnect
    println!("Respawning node");
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, sock.as_path())?;
    utils::wait::node_up(&mut child_node)?;
    assert_one_node(true)?;

    // test with non-default hub config
    // simple replace works a long way
    println!("Restarting hub with non-default config");
    println!("Hint: disconnect_grade_period=1, assume_hostname_unique=false");
    config.hub.disconnect_grace_period = 1;
    config.hub.assume_hostname_unique = false;
    println!("Killing hub");
    child_hub.kill()?; // we don't kill node; we let it auto reconnect
    println!("Spawning hub");
    let mut child_hub = utils::spawn_daemon(utils::Daemon::Hub, &config, sock.as_path())?;
    utils::wait::hub_up(&mut child_hub)?;
    utils::wait::node_up(&mut child_node)?;
    assert_one_node(true)?;

    // test node disconnect and reconnect
    println!("Killing node");
    child_node.kill()?;
    utils::wait::node_down(&mut child_hub)?;
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, sock.as_path())?;
    utils::wait::node_up(&mut child_node)?;
    let nodes = utils::list_nodes(&socket_path)?;
    assert!(
        nodes.len() == 2,
        "two nodes should be in list on node reconnect: {nodes:?}"
    );
    assert!(
        nodes.iter().filter(|node| node.connected).count() == 1
            && nodes.iter().filter(|node| !node.connected).count() == 1,
        "one node should be connected, and the other node should be disconnected: {nodes:?}"
    );

    // test disconnect grace period leading to clear
    println!("Killing node");
    child_node.kill()?;
    utils::wait::node_down(&mut child_hub)?;
    let mut ok = false;
    let mut wait_time = 0;
    let mut nodes = Vec::new();
    for _ in 0..15 {
        nodes = utils::list_nodes(&socket_path)?;
        if nodes.is_empty() {
            ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
        wait_time += 100;
    }
    println!("Node list lookup completed in {wait_time}ms");
    assert!(ok, "no node should be in list: {nodes:?}");

    Ok(())
}

// Test to ensure command allowlist functions properly.
// #[test]
// fn command_allowlist() {}

// Test to ensure serialized commands can be executed in parallel.
//
// Note: All serialized (command, response) pairs are tested with exhaustive match.
// #[test]
// fn interleave_serialized_commands() {}

// Test to ensure non-serialized commands run once at a time, without blocking serialized commands.
//
// Note: All non-serialized (command, response) pairs are tested with exhaustive match.
// #[test]
// fn non_serialized_commands() {}

// Test to ensure hub cleans up connection (e.g. pending non-serialized commands) when node disconnects.
//
// We check whether connections to client are closed, if yes, then we consider it passed.
// #[test]
// fn node_disconnects() {}

// Test to ensure hub disconnects node when `KeepAlive` times out.
// #[test]
// fn node_timeout() {}
