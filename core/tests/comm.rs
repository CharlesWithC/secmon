use std::{thread, time::Duration};

use anyhow::Result;
use rand::distr::{Alphanumeric, SampleString};
use secmon_utils::client as client_utils;

mod utils;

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
fn sanity_check() -> Result<()> {
    let (_sockdir, sock) = utils::make_sock_dir()?;
    let socket_path = sock.clone().into_string().unwrap();

    let node_hostname = Alphanumeric.sample_string(&mut rand::rng(), 8);

    macro_rules! list_nodes {
        () => {
            client_utils::list_nodes_override(Some(&socket_path))
                .map_err(|e| anyhow::anyhow!("list_nodes: {e}"))?
        };
    }

    // helper function to assert that one and only one node is in `nodes`, and its status matches `connected`.
    let assert_one_node = |connected: bool| -> Result<()> {
        let nodes = list_nodes!();
        assert!(
            nodes.len() == 1 && nodes.first().unwrap().connected == connected,
            "exactly one node with connected={connected:?} should be in list: {nodes:?}"
        );
        Ok(())
    };

    // spawn hub and node
    println!("Spawning hub and node daemons");
    let (cfg_hub, _, cfg_node, _) = utils::config::config_full(&node_hostname, false, false, false);
    let (mut _child_hub, _out_hub) =
        utils::spawn_daemon(utils::Daemon::Hub, &cfg_hub, sock.as_path())?;
    utils::wait::hub_up(&_out_hub)?;
    let (mut _child_node, _out_node) =
        utils::spawn_daemon(utils::Daemon::Node, &cfg_node, sock.as_path())?;
    utils::wait::node_up(&_out_node)?;

    // test list nodes
    assert_one_node(true)?;
    let nodes = list_nodes!();
    assert!(
        nodes.first().unwrap().hostname == node_hostname,
        "node should have hostname {node_hostname}: {:?}",
        nodes.first()
    );

    // test node disconnect
    println!("Killing node");
    _child_node.kill()?;
    utils::wait::node_down(&_out_hub)?;
    assert_one_node(false)?;

    // test node reconnect
    println!("Respawning node");
    let (mut _child_node, _out_node) =
        utils::spawn_daemon(utils::Daemon::Node, &cfg_node, sock.as_path())?;
    utils::wait::node_up(&_out_node)?;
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
    utils::wait::hub_up(&_out_hub)?;
    utils::wait::node_up(&_out_node)?;
    assert_one_node(true)?;

    // test node disconnect and reconnect
    println!("Killing node");
    _child_node.kill()?;
    utils::wait::node_down(&_out_hub)?;
    let (mut _child_node, _out_node) =
        utils::spawn_daemon(utils::Daemon::Node, &cfg_node, sock.as_path())?;
    utils::wait::node_up(&_out_node)?;
    let nodes = list_nodes!();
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
    _child_node.kill()?;
    utils::wait::node_down(&_out_hub)?;
    let mut ok = false;
    let mut wait_time = 0;
    for _ in 0..15 {
        let nodes = list_nodes!();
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
