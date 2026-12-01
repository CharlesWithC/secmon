use std::{io::PipeReader, thread, time::Duration};

use anyhow::{Result, anyhow};
use secmon::models::hub as hub_models;
use secmon_http::utils as http_utils;

mod utils;
use crate::utils::{DISCONNECT_TIMEOUT, RECONNECT_TIMEOUT, config::NODE_HOSTNAME};

/// Sanity check on client-hub-node communications.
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
fn comm_sanity() -> Result<()> {
    let (_sockdir, sock) = utils::make_sock_dir()?;
    let socket_path = sock.clone().into_string().unwrap();

    let (cfg_hub, _, cfg_node, _) = utils::config::config_full(false, false, false);

    // spawn hub and node
    println!("Spawning hub and node daemons");
    let (mut _child_hub, _out_hub) =
        utils::spawn_daemon(utils::Daemon::Hub, &cfg_hub, sock.as_path())?;
    let (mut _child_node, _out_node) =
        utils::spawn_daemon(utils::Daemon::Node, &cfg_node, sock.as_path())?;
    // note: spawn waits until hub is listening, and node is connected to hub

    // helper function to list nodes with `http_utils::execute_command` and custom socket path.
    let list_nodes = || -> Result<Vec<hub_models::Node>> {
        let resp = http_utils::execute_command(
            Some(socket_path.clone()),
            &hub_models::ClientCommand::ListNodes,
            0,
        )?;
        http_utils::match_response!(
            "find nodes",
            resp,
            hub_models::ClientResponse::Nodes(nodes),
            nodes
        )
    };

    // helper function to assert that one and only one node is in `nodes`, and its status matches `connected`.
    let assert_one_node = |connected: bool| -> Result<()> {
        let nodes = list_nodes().map_err(|e| anyhow!("list_nodes: {e}"))?;
        assert!(
            nodes.len() == 1 && nodes.first().unwrap().connected == connected,
            "one and only one node with connected={connected:?} should be in list: {nodes:?}"
        );
        Ok(())
    };

    // helper function to wait for node to disconnect
    let wait_node_disconnect = |out_hub: &PipeReader| -> Result<()> {
        println!("Waiting for hub to detect that node is disconnected");
        utils::wait_text_with_deadline(
            out_hub,
            "Error while handling remote connection",
            DISCONNECT_TIMEOUT,
        )
        .map_err(|_| anyhow!("hub did not detect that node is disconnected within time limit"))
    };

    // test list nodes
    assert_one_node(true)?;
    let nodes = list_nodes().map_err(|e| anyhow!("list_nodes: {e}"))?;
    assert!(
        nodes.first().unwrap().hostname.as_str() == NODE_HOSTNAME,
        "node should have hostname {NODE_HOSTNAME}: {nodes:?}"
    );

    // test node disconnect
    println!("Killing node");
    _child_node.kill()?;
    wait_node_disconnect(&_out_hub)?;
    assert_one_node(false)?;

    // test node reconnect
    println!("Respawning node");
    let (mut _child_node, _out_node) =
        utils::spawn_daemon(utils::Daemon::Node, &cfg_node, sock.as_path())?;
    // note: spawn waits until node is connected to hub
    assert_one_node(true)?;

    // test with non-default hub config
    // simple replace works a long way
    println!("Restarting hub with non-default config");
    println!("Hint: disconnect_grade_period=1, assume_hostname_unique=false");
    let cfg_hub = cfg_hub.replace(
        "[hub]",
        "[hub]\ndisconnect_grace_period=1\nassume_hostname_unique=false\n",
    );
    println!("Killing hub");
    _child_hub.kill()?; // we don't kill node; we let it auto reconnect
    println!("Spawning hub");
    let (mut _child_hub, _out_hub) =
        utils::spawn_daemon(utils::Daemon::Hub, &cfg_hub, sock.as_path())?;
    // note: spawn waits until hub is listening
    println!("Waiting for node to reconnect to hub");
    utils::wait_text_with_deadline(&_out_node, "Connected to hub", RECONNECT_TIMEOUT)
        .map_err(|_| anyhow!("node did not reconnect to hub within time limit"))?;
    assert_one_node(true)?;

    // test node disconnect and reconnect
    println!("Killing node");
    _child_node.kill()?;
    wait_node_disconnect(&_out_hub)?;
    let (mut _child_node, _out_node) =
        utils::spawn_daemon(utils::Daemon::Node, &cfg_node, sock.as_path())?;
    // note: spawn waits until node is connected to hub
    println!("Checking if node list contains two elements");
    let nodes = list_nodes().map_err(|e| anyhow!("list_nodes: {e}"))?;
    assert!(
        nodes.len() == 2,
        "two nodes should be in list on reconnect (because assume_hostname_unique=false): {nodes:?}"
    );
    assert!(
        nodes.iter().filter(|node| node.connected).count() == 1
            && nodes.iter().filter(|node| !node.connected).count() == 1,
        "one node should be connected, and the other node should be disconnected: {nodes:?}"
    );

    // test disconnect grace period leading to clear
    println!("Killing node");
    _child_node.kill()?;
    wait_node_disconnect(&_out_hub)?;
    println!("Checking if node list is empty");
    let mut ok = false;
    let mut wait_time = 0;
    for _ in 0..30 {
        let nodes = list_nodes().map_err(|e| anyhow!("list_nodes: {e}"))?;
        if nodes.is_empty() {
            ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
        wait_time += 100;
    }
    println!("Lookup completed in {wait_time}ms");
    assert!(
        ok,
        "no node should be in list (because disconnect_grace_period=1 and we waited 3 seconds): {nodes:?}"
    );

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
