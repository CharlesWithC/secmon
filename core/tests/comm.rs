use anyhow::{Result, anyhow};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

use secmon::models::hub as hub_models;
use secmon::models::node::TCP_KEEPALIVE_INTERVAL;
use secmon::models::packet as packet_models;
use secmon_utils::client as client_utils;

use crate::utils::{CONNECT_TIMEOUT, DISCONNECT_TIMEOUT};

mod utils;

/// Sanity check on plain-text client-hub-node communications.
///
/// This is a bit beyond sanity check, but it covers all basic behaviors from oldest secmon design.
///
/// 1. Test basic hub-node connection (noise disabled).
/// 2. Test basic hub-client connection to list nodes.
/// 3. Test whether sending request to non-existent node returns `NodeNotFound` error.
/// 4. Disconnect node and test hub's `connected=false`.
/// 5. Reconnect node and test node is replaced rather than duplicate.
/// 6. Restart hub with `disconnect_grace_period=1`,`assume_hostname_unique=false`. Node should reconnect.
/// 7. Disconnect and reconnect node. This should lead to duplicate nodes in `list_nodes`.
/// 8. Disconnect node and wait up to 3 seconds. This should clear dormant nodes in `list_nodes`.
#[test]
fn sanity_check() -> Result<()> {
    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, false, false, false);
    let mut config = utils::config::merge(cfg_hub, cfg_nodes.first().cloned().unwrap());
    let node_hostname = config.node.hostname.clone();

    // helper function to assert that one and only one node is in `nodes`, and its status matches `connected`.
    let assert_one_node = |connected: bool| -> Result<()> {
        let nodes = socket.list_nodes(None)?;
        assert!(
            nodes.len() == 1 && nodes.first().unwrap().connected == connected,
            "exactly one node with connected={connected:?} should be in list: {nodes:?}"
        );
        Ok(())
    };

    // spawn hub and node
    println!("Spawning hub and node daemons");
    let (mut child_hub, mut child_node) = utils::spawn_pair(&config, &socket, None)?;

    // test list nodes
    assert_one_node(true)?;
    let nodes = socket.list_nodes(None)?;
    assert!(
        nodes.first().unwrap().hostname == node_hostname,
        "node should have hostname {node_hostname}: {:?}",
        nodes.first()
    );

    // test request to non-existent node
    println!("Requesting NodeState from non-existent node");
    let resp = socket.request_blocking(hub_models::ClientRequest::NodeExecute {
        node_serial: nodes.first().unwrap().serial + 1,
        payload: packet_models::ExecPayload::Label(String::new()),
    })?;
    println!("Got {resp:?}");
    assert!(
        matches!(
            resp,
            hub_models::ClientResponse::Error(hub_models::ClientResponseError::NodeNotFound)
        ),
        "hub should return NodeNotFound error",
    );

    // test node disconnect
    println!("Killing node");
    child_node.kill()?;
    child_hub.wait_for_node_down()?;
    assert_one_node(false)?;

    // test node reconnect
    println!("Respawning node");
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, &socket, None)?;
    child_node.wait_for_node_up()?;
    assert_one_node(true)?;

    // test with non-default hub config
    println!("Restarting hub with non-default config");
    config.hub.disconnect_grace_period = 1;
    config.hub.assume_hostname_unique = false;
    println!("Killing hub");
    child_hub.kill()?; // we don't kill node; we let it auto reconnect
    println!("Spawning hub");
    let mut child_hub = utils::spawn_daemon(utils::Daemon::Hub, &config, &socket, None)?;
    child_hub.wait_for_hub_up()?;
    child_node.wait_for_node_up()?;
    child_hub.wait_for(
        "reconnected and was assigned serial",
        CONNECT_TIMEOUT,
        anyhow!("hub should detect node reconnect flag"),
    )?;
    assert_one_node(true)?;

    // test node disconnect and reconnect
    println!("Killing node");
    child_node.kill()?;
    child_hub.wait_for_node_down()?;
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, &socket, None)?;
    child_node.wait_for_node_up()?;
    let nodes = socket.list_nodes(None)?;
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

    let (ok, wait_time, nodes) = utils::wait::wait_cond(
        socket.list_nodes(None)?,
        |nodes| nodes.is_empty(),
        |nodes| {
            *nodes = socket.list_nodes(None)?;
            Ok(())
        },
        DISCONNECT_TIMEOUT,
        Duration::from_millis(100),
    )?;
    println!("Node list lookup completed in {}ms", wait_time.as_millis());
    assert!(ok, "no node should be in list: {nodes:?}");

    Ok(())
}

/// Test whether `iosered` and `crypto` frames large messages properly.
///
/// This is done by executing a command with large a single-line output.
#[test]
fn network_framing() -> Result<()> {
    const COMMAND_LABEL: &str = "count";
    const COUNT_TO: usize = 500000;
    let mut script_file = NamedTempFile::new()?;
    write!(script_file, "seq -s ';' 1 {COUNT_TO}")?;

    for noise in [false, true] {
        println!("Testing with noise={noise}");

        // generate config
        let socket = utils::socket::TempSocket::new()?;
        let (cfg_hub, cfg_nodes) = utils::config::pair(1, noise, noise, noise);
        let mut config = utils::config::merge(cfg_hub, cfg_nodes.first().cloned().unwrap());
        config.node.command_allowlist.insert(
            COMMAND_LABEL.to_owned(),
            format!("bash {}", script_file.path().to_str().unwrap()),
        );

        // spawn hub and node
        println!("Spawning hub and node daemons");
        let (mut _child_hub, mut _child_node) = utils::spawn_pair(&config, &socket, None)?;

        // get node serial
        let nodes = socket.list_nodes(None)?;
        let serial = nodes.first().expect("node should be connected").serial;

        // execute command
        println!("Executing command {COMMAND_LABEL:?} (large single-line output)");
        let (status, output) = socket.execute_blocking(
            serial,
            packet_models::ExecPayload::Label(COMMAND_LABEL.to_owned()),
        )?;
        assert!(
            status == packet_models::ExecStatus::Success
                && output.find(&format!(";{COUNT_TO}")).is_some(),
            "command execution should succeed with expected string in output"
        );
    }

    Ok(())
}

/// Test whether node handles command execution properly.
///
/// 1. Check if node accepts whitelisted commands, and rejects non-whitelisted commands.
/// 2. Check if node can handle multiple serialized commands simultaneously.
///
/// Note: Noise protocol is enabled for testing command multiplexing.
#[test]
fn command_handling() -> Result<()> {
    const ALLOWED_COMMAND_LABEL: &str = "test";
    const ALLOWED_COMMAND_OUTPUT: &str = "this is a test";
    const RANDOM_COMMAND_LABEL: &str = "echo hello world";

    const COUNT_COMMAND_LABEL: &str = "count";
    const COUNT_ITERS: u32 = 10;
    const COUNT_SLEEP_INTERVAL: Duration = Duration::from_millis(50);
    let mut script_file = NamedTempFile::new()?;
    write!(
        script_file,
        "for i in {{1..{COUNT_ITERS}}}; do echo $i; sleep {}; done;",
        COUNT_SLEEP_INTERVAL.as_millis() as f64 / 1000.0
    )?;

    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, true, true, true);
    let mut config = utils::config::merge(cfg_hub, cfg_nodes.first().cloned().unwrap());
    config.node.command_allowlist.insert(
        ALLOWED_COMMAND_LABEL.to_owned(),
        format!("echo {ALLOWED_COMMAND_OUTPUT:?}"),
    );
    config.node.command_allowlist.insert(
        COUNT_COMMAND_LABEL.to_owned(),
        format!("bash {}", script_file.path().to_str().unwrap()),
    );

    // spawn hub and node
    println!("Spawning hub and node daemons with node state delay fault");
    let (mut _child_hub, mut _child_node) = utils::spawn_pair(&config, &socket, None)?;

    // get node serial
    let nodes = socket.list_nodes(None)?;
    let serial = nodes.first().expect("node should be connected").serial;

    // test `ALLOWED_COMMAND_LABEL` command (in allowlist)
    println!("Executing command {ALLOWED_COMMAND_LABEL:?} (in allowlist)");
    let (status, output) = socket.execute_blocking(
        serial,
        packet_models::ExecPayload::Label(ALLOWED_COMMAND_LABEL.to_owned()),
    )?;
    println!("Got {output:?}");
    assert!(
        status == packet_models::ExecStatus::Success && output == ALLOWED_COMMAND_OUTPUT,
        "command execution should succeed with output {ALLOWED_COMMAND_OUTPUT:?}",
    );

    // test `RANDOM_COMMAND_LABEL` command (not in allowlist)
    println!("Executing command {RANDOM_COMMAND_LABEL:?} (not in allowlist)");
    let (status, output) = socket.execute_blocking(
        serial,
        packet_models::ExecPayload::Label(RANDOM_COMMAND_LABEL.to_owned()),
    )?;
    println!("Got {output:?}");
    assert!(
        status == packet_models::ExecStatus::Failure
            && output == format!("{RANDOM_COMMAND_LABEL:?} is not an allowed command"),
        "command execution should fail due to allowlist",
    );

    // test serialized command execution
    println!("Executing command {COUNT_COMMAND_LABEL:?} twice");
    let st1 = Instant::now();
    let r1 = socket.execute(
        serial,
        packet_models::ExecPayload::Label(COUNT_COMMAND_LABEL.to_owned()),
    )?;
    let st2 = Instant::now();
    let r2 = socket.execute(
        serial,
        packet_models::ExecPayload::Label(COUNT_COMMAND_LABEL.to_owned()),
    )?;
    let (s1, p1) = r1.recv_timeout(COUNT_SLEEP_INTERVAL * 2).map_err(|_| {
        anyhow!("client did not receive node response for first command within time limit")
    })??;
    println!("Got {p1:?} in {}ms", (Instant::now() - st1).as_millis());
    assert!(
        s1 == packet_models::ExecStatus::Pending,
        "should receive pending response from node, got: {s1:?}"
    );
    let (s2, p2) = r2.recv_timeout(COUNT_SLEEP_INTERVAL * 2).map_err(|_| {
        anyhow!("client did not receive node response for second command within time limit")
    })??;
    println!("Got {p2:?} in {}ms", (Instant::now() - st2).as_millis());
    assert!(
        s2 == packet_models::ExecStatus::Pending,
        "should receive pending response from node, got: {s2:?}"
    );

    Ok(())
}

/// Test whether hub handles client and node disconnect properly.
///
/// 1. If client disconnects during command execution, node should continue command execution until finished.
/// 2. If node disconnects during command execution, client should receive `NodeDisconnected`, and unix socket should not be closed.
#[test]
fn disconnect_handling() -> Result<()> {
    const COMMAND_LABEL: &str = "count-and-flag";
    const FLAG_CONTENT: &str = "ok";
    const COUNT_ITERS: u32 = 10;
    const COUNT_SLEEP_INTERVAL: Duration = Duration::from_millis(50);

    let mut script_file = NamedTempFile::new()?;
    let flag_file = NamedTempFile::new()?;
    write!(
        script_file,
        "for i in {{1..{COUNT_ITERS}}}; do echo $i; sleep {}; done; echo -n {FLAG_CONTENT} > {}",
        COUNT_SLEEP_INTERVAL.as_millis() as f64 / 1000.0,
        flag_file.path().to_str().unwrap()
    )?;

    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let socket_path = socket.get_path().to_str().unwrap().to_owned();
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, false, false, false);
    let mut config = utils::config::merge(cfg_hub, cfg_nodes.first().cloned().unwrap());
    config.node.command_allowlist.insert(
        COMMAND_LABEL.to_owned(),
        format!("bash {}", script_file.path().to_str().unwrap()),
    );

    // spawn hub and node
    println!("Spawning hub and node daemons");
    let (mut child_hub, mut child_node) = utils::spawn_pair(&config, &socket, None)?;
    let nodes = socket.list_nodes(None)?;
    let node_serial = nodes.first().unwrap().serial;

    // test client disconnect during command execution
    println!("Executing command {COMMAND_LABEL:?}");
    let mut s = client_utils::ClientSocket::from_path(socket_path.clone())?;
    let rx = s.execute(
        node_serial,
        packet_models::ExecPayload::Label(COMMAND_LABEL.to_owned()),
    )?;
    let (status, payload) = rx.recv_timeout(COUNT_SLEEP_INTERVAL * 2).map_err(|_| {
        anyhow!("client did not receive node response for command within time limit")
    })??;
    println!("Got {payload:?}");
    assert!(
        status == packet_models::ExecStatus::Pending,
        "should receive pending response from node, got: {status:?}"
    );

    println!("Closing client socket");
    s.shutdown();
    s.wait(); // `wait` should be fast b/c node is sending lots of results back
    child_hub.wait_for_client_disconnect()?;
    child_hub.wait_for(
        "Message::ExecUpdate",
        COUNT_SLEEP_INTERVAL * 2,
        anyhow!(
            "client disconnected too late; no new response from node is received; test is invalidated (so try again)"
        ),
    )?;
    let (ok, wait_time, text) = utils::wait::wait_cond(
        String::from(""),
        |text| text == FLAG_CONTENT,
        |text| {
            *text = fs::read_to_string(flag_file.path().to_str().unwrap())?;
            Ok(())
        },
        COUNT_SLEEP_INTERVAL * (COUNT_ITERS + 5),
        COUNT_SLEEP_INTERVAL,
    )?;
    println!("Flag file lookup completed in {}ms", wait_time.as_millis());
    assert!(
        ok,
        "flag file should contain content {FLAG_CONTENT:?}, got: {text:?}"
    );

    // test node disconnect during command execution
    println!("Executing command {COMMAND_LABEL:?}");
    let rx = socket.execute(
        node_serial,
        packet_models::ExecPayload::Label(COMMAND_LABEL.to_owned()),
    )?;
    let (status, payload) = rx
        .recv_timeout(COUNT_SLEEP_INTERVAL * 2)
        .map_err(|_| anyhow!("client did not receive node response within time limit"))??;
    println!("Got {payload:?}");
    assert!(
        status == packet_models::ExecStatus::Pending,
        "should receive pending response from node, got: {status:?}"
    );

    println!("Killing node");
    child_node.kill()?;

    let (ok, wait_time, _) = utils::wait::wait_recv(
        rx,
        |resp| {
            if let Ok((status, _)) = resp {
                *status == packet_models::ExecStatus::Disconnected
            } else {
                false
            }
        },
        COUNT_SLEEP_INTERVAL * 2,
    )?;
    assert!(
        ok,
        "client did not receive ExecStatus::Disconnected within time limit"
    );
    println!(
        "Got ExecStatus::Disconnected in {}ms",
        wait_time.as_millis()
    );

    Ok(())
}

/// Test whether hub handles client and node timeout properly.
///
/// 1. Hub should detect whether client disconnects within 1x `UNIX_KEEPALIVE_INTERVAL` when probing client.
/// 2. Hub should detect whether node disconnects within 3x `TCP_KEEPALIVE_INTERVAL` when waiting for data.
#[test]
fn timeout_handling() -> Result<()> {
    // generate config
    let socket = utils::socket::TempSocket::new()?;
    let (cfg_hub, cfg_nodes) = utils::config::pair(1, false, false, false);
    let mut config = utils::config::merge(cfg_hub, cfg_nodes.first().cloned().unwrap());
    config.hub.disconnect_grace_period = 1;

    // TEST 1: CLIENT TIMEOUT
    // spawn hub only
    println!("Spawning hub daemon");
    let mut child_hub = utils::spawn_daemon(utils::Daemon::Hub, &config, &socket, None)?;
    child_hub.wait_for_hub_up()?;
    thread::sleep(Duration::from_millis(50));
    let proc_s = utils::proc::get_proc(child_hub.id())?;

    // build socket manually so we can control lifetime
    println!("Subscribing to node update");
    let mut s =
        client_utils::ClientSocket::from_path(socket.get_path().to_str().unwrap().to_owned())?;
    let rx = s.subscribe()?;

    // spawn node, and we check if we receive node update
    println!("Spawning node daemon");
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, &socket, None)?;
    child_node.wait_for_node_up()?;
    let (node_serial, data) = rx
        .recv_timeout(CONNECT_TIMEOUT)
        .map_err(|_| anyhow!("client did not receive node update within time limit"))?;
    println!(
        "Got {:?}",
        hub_models::ClientResponse::NodeUpdate { node_serial, data }
    );

    // cleanup
    println!("Closing client socket");
    s.shutdown();
    s.wait();
    child_hub.wait_for_client_disconnect()?;

    println!("Killing node");
    child_node.kill()?;
    child_hub.wait_for_node_down()?;

    utils::proc::assert_proc(child_hub.id(), proc_s)?;

    // TEST 2: NODE TIMEOUT
    // spawn node with fault
    println!("Spawning node daemon with fault");
    let env = HashMap::from([("FAULT_NODE_SILENCE".to_owned(), "true".to_owned())]);
    let mut child_node = utils::spawn_daemon(utils::Daemon::Node, &config, &socket, Some(env))?;
    child_node.wait_for_node_up()?;

    // node should be connected, but does not communicate with hub after handshake
    let nodes = socket.list_nodes(None)?;
    assert!(
        nodes.len() == 1 && nodes.first().unwrap().connected,
        "exactly one connected node should be in list: {nodes:?}"
    );
    let st = Instant::now();
    child_hub.wait_for(
        "Error while handling remote connection",
        TCP_KEEPALIVE_INTERVAL * 4, // allow one extra keepalive cycle
        anyhow!("hub did not timeout node within time limit"),
    )?;
    println!("Node timed out in {}ms", (Instant::now() - st).as_millis());

    Ok(())
}
