use anyhow::Result;
use secmon::models::packet as packet_models;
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
    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, false, false, false);
    let mut config = utils::config::merge(cfg_hub, cfg_nodes.first().cloned().unwrap());
    let node_hostname = config.node.hostname.clone();

    // helper function to assert that one and only one node is in `nodes`, and its status matches `connected`.
    let assert_one_node = |connected: bool| -> Result<()> {
        let nodes = socket.list_nodes()?;
        assert!(
            nodes.len() == 1 && nodes.first().unwrap().connected == connected,
            "exactly one node with connected={connected:?} should be in list: {nodes:?}"
        );
        Ok(())
    };

    // spawn hub and node
    println!("Spawning hub and node daemons");
    let (mut child_hub, mut child_node) = utils::spawn_pair(&config, &socket)?;

    // test list nodes
    assert_one_node(true)?;
    let nodes = socket.list_nodes()?;
    assert!(
        nodes.first().unwrap().hostname == node_hostname,
        "node should have hostname {node_hostname}: {:?}",
        nodes.first()
    );

    // test node disconnect
    println!("Killing node");
    child_node.kill()?;
    child_hub.wait_for_node_down()?;
    assert_one_node(false)?;

    // test node reconnect
    println!("Respawning node");
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, &socket)?;
    child_node.wait_for_node_up()?;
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
    let mut child_hub = utils::spawn_daemon(utils::Daemon::Hub, &config, &socket)?;
    child_hub.wait_for_hub_up()?;
    child_node.wait_for_node_up()?;
    assert_one_node(true)?;

    // test node disconnect and reconnect
    println!("Killing node");
    child_node.kill()?;
    child_hub.wait_for_node_down()?;
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, &socket)?;
    child_node.wait_for_node_up()?;
    let nodes = socket.list_nodes()?;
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
    child_hub.wait_for_node_down()?;
    let mut ok = false;
    let mut wait_time = 0;
    let mut nodes = Vec::new();
    for _ in 0..15 {
        nodes = socket.list_nodes()?;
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

/// Test node command allowlist.
///
/// Checks if node accepts whitelisted commands, and rejects non-whitelisted commands.
#[test]
fn command_allowlist() -> Result<()> {
    const ALLOWED_COMMAND_LABEL: &str = "test";
    const ALLOWED_COMMAND_OUTPUT: &str = "this is a test";
    const RANDOM_COMMAND_LABEL: &str = "echo hello world";

    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, false, false, false);
    let mut config = utils::config::merge(cfg_hub, cfg_nodes.first().cloned().unwrap());
    config.node.command_allowlist.insert(
        ALLOWED_COMMAND_LABEL.to_owned(),
        format!("echo {ALLOWED_COMMAND_OUTPUT:?}"),
    );

    // spawn hub and node
    println!("Spawning hub and node daemons");
    let (mut _child_hub, mut _child_node) = utils::spawn_pair(&config, &socket)?;

    // get node serial
    let nodes = socket.list_nodes()?;
    let serial = nodes.first().expect("node should be connected").serial;

    // test `ALLOWED_COMMAND_LABEL` command (in allowlist)
    println!("Executing command {ALLOWED_COMMAND_LABEL:?} (in allowlist)");
    let resp = socket.execute_blocking(serial, ALLOWED_COMMAND_LABEL.to_owned(), None)?;
    println!("Got {resp:?}");
    if let packet_models::Response::Result { status, output, .. } = resp {
        assert!(
            status == packet_models::ResultStatus::Success && output == ALLOWED_COMMAND_OUTPUT,
            "command execution should succeed with output {ALLOWED_COMMAND_OUTPUT:?}",
        );
    } else {
        panic!("expected Response::Result, got {resp:?}");
    }

    // test `RANDOM_COMMAND_LABEL` command (not in allowlist)
    println!("Executing command {RANDOM_COMMAND_LABEL:?} (not in allowlist)");
    let resp = socket.execute_blocking(serial, RANDOM_COMMAND_LABEL.to_owned(), None)?;
    println!("Got {resp:?}");
    if let packet_models::Response::Result { status, output, .. } = resp {
        assert!(
            status == packet_models::ResultStatus::Failure
                && output == format!("{RANDOM_COMMAND_LABEL:?} is not an allowed command"),
            "command execution should fail due to allowlist",
        );
    } else {
        panic!("expected Response::Result, got {resp:?}");
    }

    Ok(())
}

// Test to ensure client socket does not close even if node disconnects when executing a command.
//
// Hub should send client a ClientResponse::NodeDisconnected to indicate the error.
// #[test]
// fn node_disconnect_during_command() {}

// Test to ensure node command execution continues even if client socket disconnects from hub.
// #[test]
// fn client_disconnect_during_command() {}

// Test to ensure serialized commands can be executed in parallel.
//
// Note: All serialized (command, response) pairs are tested with exhaustive match.
// #[test]
// fn interleave_serialized_commands() {}

// Test to ensure non-serialized commands run once at a time, without blocking serialized commands.
//
// Also, if non-serialized command expires before it is sent to node, it shall be dropped.
//
// Note: All non-serialized (command, response) pairs are tested with exhaustive match.
// #[test]
// fn non_serialized_commands() {}

// Test to ensure hub disconnects node when `KeepAlive` times out.
// #[test]
// fn node_timeout() {}
