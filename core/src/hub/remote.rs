use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use secmon::config::{CONFIG, get_config};
use secmon::crypto::{
    Key, NOISE_HANDSHAKE_TIMEOUT, NOISE_MAXLEN, NOISE_PATTERN, NoiseShared, NoisyStream,
};
use secmon::models::hub::{ChannelPacket, CleanupStateMutex, HubStateMutex, Node};
use secmon::models::node::{NodeDataError, NodeEvent, NodeUpdate, TCP_KEEPALIVE_INTERVAL};
use secmon::models::packet::{ExecStatus, ExecUpdate, ExecUpdatePayload, Message};
use secmon::traits::iosered::IOSerialized;
use secmon::traits::tryclone::TryClone;
use secmon::utils::watchdog;

/// Returns a `NodeUpdate` object for `NodeEvent`.
fn node_event(event: NodeEvent) -> NodeUpdate {
    NodeUpdate {
        sessions: None,
        wg_peers: None,
        auth_log: None,
        event: Some(event),
    }
}

/// Initializes node connection.
///
/// Returns `serial` of the node and `receiver` for local commands.
fn handle_new_node(
    address: &SocketAddr,
    hostname: &String,
    group: &Option<String>,
    hub_state: &HubStateMutex,
) -> (u32, Receiver<ChannelPacket>) {
    let mut guard = hub_state.lock().unwrap();
    let (ref mut counter, ref mut nodes, _) = *guard;

    // optionally remove possibly disconnected (and connected) node of same hostname
    if get_config!(hub).assume_hostname_unique {
        nodes.retain(|(node, _)| node.hostname != *hostname);
    }

    // increment counter for nodes
    // note: we must increment counter first to avoid serial 0
    // serial 0 is reserved for special use cases, such as referring to all connected nodes
    *counter += 1;

    // initialize node
    let node = Node {
        serial: *counter,
        address: *address,
        hostname: hostname.clone(),
        group: group.clone(),
        sessions: Err(NodeDataError::Initializing),
        wg_peers: Err(NodeDataError::Initializing),
        last_update: UNIX_EPOCH,
        connected: true,
        last_keepalive: UNIX_EPOCH,
    };

    // create channels for client <=> node communication
    let (s, r) = unbounded::<ChannelPacket>();

    // add node and sender for commands to vector
    nodes.push((node, Some(s)));

    // return node serial and receiver for commands
    (*counter, r)
}

/// Broadcasts node update to subscribed clients.
///
/// Client subscription will be removed if data cannot be sent to the client.
fn broadcast_update(serial: u32, data: &NodeUpdate, hub_state: &HubStateMutex) {
    let mut guard = hub_state.lock().unwrap();
    let (_, _, ref mut subscribers) = *guard;

    subscribers.retain(|subscriber| {
        subscriber
            .send((serial, data.clone()))
            .map(|_| true)
            .unwrap_or(false)
    });
}

/// Updates stored node state in hub.
///
/// Note: Full node state is not used to update hub state.
///
/// Returns new serial and command receiver if node cannot be recognized.
fn update_hub_state(
    serial: u32,
    address: &SocketAddr,
    hostname: &String,
    group: &Option<String>,
    data: NodeUpdate,
    hub_state: &HubStateMutex,
) -> Option<(u32, Receiver<ChannelPacket>)> {
    if let NodeUpdate {
        sessions: None,
        wg_peers: None,
        event: None, // should only be `KeepAlive`
        ..
    } = data
    {
        // no stored data being updated, skip
        return None;
    }

    let mut guard = hub_state.lock().unwrap();
    let (_, ref mut nodes, _) = *guard;

    // update internal node state
    if let Some(index) = nodes.iter().position(|(node, _)| node.serial == serial) {
        macro_rules! update_node {
            ( $node:expr, $data:expr, [$( $attr:ident ),*] ) => {
                $(if let Some($attr) = data.$attr {
                    $node.$attr = $attr;
                    $node.last_update = SystemTime::now();
                })*
            }
        }

        let node = &mut nodes[index].0;
        update_node!(node, data, [sessions, wg_peers]);

        if let Some(NodeEvent::KeepAlive) = data.event {
            node.last_keepalive = SystemTime::now();
        }

        None
    } else {
        drop(guard); // unlock mutex before trying to lock it again
        eprintln!("{address} ({hostname}) is not a recognized node");
        Some(handle_new_node(address, hostname, group, hub_state))
    }
}

/// Handles closed stream gracefully by dropping local command sender.
///
/// When local command sender is dropped, the thread handling local commands
/// would error and terminate.
fn handle_stream_close(serial: u32, hub_state: &HubStateMutex) {
    let mut guard = hub_state.lock().unwrap();
    let (_, ref mut nodes, _) = *guard;
    if let Some(index) = nodes.iter().position(|(node, _)| node.serial == serial) {
        nodes[index].1 = None; // drop channel for local commands immediately on disconnect
    }
    // note: it's fine if we cannot find the node - that tells the old receiver is already dropped
}

/// Main thread function for a single remote node connection.
///
/// This is a blocking function and does not exit unless interrupted.
fn thread_main(mut stream: TcpStream, hub_state: &HubStateMutex) -> Result<()> {
    let address = stream.peer_addr().unwrap();
    stream.set_nodelay(true)?;

    // set timeout to 3 keepalives
    // i.e. if we miss 3 consecutive keepalives, we kill the connection
    //      this prevents a connection from hanging forever if node dies
    stream.set_write_timeout(Some(TCP_KEEPALIVE_INTERVAL * 3))?;
    stream.set_read_timeout(Some(TCP_KEEPALIVE_INTERVAL * 3))?;

    // noise protocol handshake
    let noise_config = &get_config!(hub).noise;
    let mut noise = None;
    let mut wanted_hostname: Option<String> = None; // for `whitelist`
    if noise_config.enable {
        let mut hs = snow::Builder::new(NOISE_PATTERN.parse()?)
            .local_private_key(noise_config.private_key.as_ref())?
            .psk(0, &noise_config.preshared_key.into())?
            .build_responder()?;
        let mut buf_noise = [0u8; NOISE_MAXLEN];

        let killer = stream.try_clone()?;
        let (watchdog_tx, watchdog_rx) = bounded::<()>(1);
        watchdog(
            watchdog_rx,
            NOISE_HANDSHAKE_TIMEOUT,
            || {},
            || {},
            move || {
                println!(
                    "{address} failed to complete noise protocol handshake (timeout after {} seconds)",
                    NOISE_HANDSHAKE_TIMEOUT.as_secs()
                );
                let _ = killer.shutdown(Shutdown::Both);
            },
        );

        // <- e, es
        let mut buf = [0u8; 48];
        stream.read_exact(&mut buf)?;
        hs.read_message(&buf, &mut buf_noise)?;
        // -> e, ee
        let n = hs.write_message(&[], &mut buf_noise)?;
        assert!(n == 48, "second handshake message should be 48 bytes long");
        stream.write_all(&buf_noise[..n])?;
        // <- s, se
        let mut buf = [0u8; 64];
        stream.read_exact(&mut buf)?;
        hs.read_message(&buf, &mut buf_noise)?;

        watchdog_tx.send(())?; // send watchdog signal once handshake is done

        if !hs.is_handshake_finished() {
            bail!("Failed to complete noise protocol handshake");
        }

        if noise_config.use_whitelist {
            let node_pubkey = Key::from(
                hs.get_remote_static()
                    .ok_or(anyhow::anyhow!("Failed to extract node public key"))?
                    .to_vec(),
            );
            wanted_hostname = Some(
                noise_config
                    .node_whitelist
                    .get(&node_pubkey)
                    .ok_or(anyhow::anyhow!("Node public key is not whitelisted"))?
                    .clone(),
            );
        }

        noise = Some(Arc::new(NoiseShared {
            state: hs.into_stateless_transport_mode()?,
            tx: Mutex::new(0),
            rx: Mutex::new(0),
        }));
    }

    let mut stream = NoisyStream { stream, noise };

    // secmon handshake
    let Message::Connect {
        hostname,
        group,
        reconnect,
    } = stream.read::<Message>()?
    else {
        bail!("Failed to complete secmon handshake: missing Response::Connect");
    };

    if let Some(wanted) = wanted_hostname
        && wanted != hostname
    {
        bail!("{address} claims to be {hostname:?}, but is whitelisted as {wanted:?}");
    }

    let (serial, cmd_receiver) = handle_new_node(&address, &hostname, &group, hub_state);
    broadcast_update(
        serial,
        &node_event(NodeEvent::Connect {
            hostname: hostname.clone(),
            reconnect,
        }),
        hub_state,
    );
    let verb = match reconnect {
        false => "connected",
        true => "reconnected",
    };
    match group {
        None => println!("{address} ({hostname}) {verb} and was assigned serial {serial}"),
        Some(ref group) => {
            println!("{address} ({hostname}:{group}) {verb} and was assigned serial {serial}")
        }
    }

    // ack with node hostname to confirm connection establishment
    stream.write(&Message::Connect {
        hostname: hostname.clone(),
        group: group.clone(),
        reconnect,
    })?;

    thread::scope(|s| {
        // mutex for tcp stream to prevent race condition on write
        // note: read is exempt, since we only have one blocking loop for read
        let sw = Arc::new(Mutex::new(
            stream
                .try_clone()
                .map_err(|e| anyhow!("Unable to clone stream: {e}"))?,
        ));

        // variables to track `Execute`/`ExecUpdate` forwarding for multiplexed commands
        let (sr_s, sr_r) = unbounded::<ExecUpdate>();
        let mut request_serial: u32 = 0; // increment-only serial
        type PendingResp =
            Arc<Mutex<HashMap<u32, Sender<(ExecStatus, Option<ExecUpdatePayload>)>>>>;
        let pending_resp: PendingResp = Arc::new(Mutex::new(HashMap::new()));

        // thread that receives local `Execute` and forwards to node
        // note: `cmd_receiver` is moved here
        //       thread is terminated when `cmd_sender` is dropped, at cleanup when tcp stream closes
        let sw_t = sw.clone();
        let pr = pending_resp.clone();
        s.spawn(move || -> Result<()> {
            loop {
                let (payload, resp_sender) = cmd_receiver.recv()?;
                pr.lock().unwrap().insert(request_serial, resp_sender);
                sw_t.lock().unwrap().write(&Message::Execute {
                    serial: request_serial,
                    payload,
                })?;
                request_serial += 1;
            }
        });

        // thread that receives node `ExecUpdate` and forwards to local
        // note: `sr_r` is moved here
        //       thread is terminated when `sr_s` is dropped, at cleanup when tcp stream closes
        s.spawn(move || -> Result<()> {
            loop {
                let ExecUpdate {
                    serial,
                    status,
                    payload,
                } = sr_r.recv()?;
                let s = pending_resp.lock().unwrap().get(&serial).cloned();
                if let Some(resp_sender) = s {
                    // ignore error on `.send`, so we don't invalidate serial preemptively
                    // otherwise, the `eprintln!` will be triggered unnecessarily
                    let _ = resp_sender.send((status, payload));
                    if status != ExecStatus::Pending {
                        pending_resp.lock().unwrap().remove(&serial);
                    }
                } else {
                    // this should indicate a programming error
                    // where a streaming response is marked as finished, before it is actually finished
                    eprintln!(
                        "Ignored Message::ExecUpdate with invalid serial {serial} from {address}"
                    );
                }
            }
        });

        // main function that handles stream read
        // note: `stream` and `sr_s` are moved here; this is the only stream "reading" function
        // note: this is a blocking function that terminates on stream close
        let result = move || -> Result<()> {
            loop {
                let message = stream.read::<Message>()?;

                if !matches!(message, Message::KeepAlive) {
                    println!("{address} ({hostname}) sent {message}");
                }

                match message {
                    Message::KeepAlive => {
                        let data = node_event(NodeEvent::KeepAlive);
                        broadcast_update(serial, &data, hub_state);
                        update_hub_state(serial, &address, &hostname, &group, data, hub_state);
                    }
                    Message::Shutdown { reason } => {
                        let data = node_event(NodeEvent::Shutdown { reason });
                        broadcast_update(serial, &data, hub_state);
                    }
                    Message::NodeUpdate(data) => {
                        broadcast_update(serial, &data, hub_state);
                        update_hub_state(serial, &address, &hostname, &group, data, hub_state);
                    }
                    Message::ExecUpdate(data) => {
                        sr_s.send(data)?;
                    }
                    _ => eprintln!("Ignored {message} from {address}"),
                }
            }
        }(); // `sr_s` is dropped here, which terminates `ExecUpdate` forwarding thread

        broadcast_update(serial, &node_event(NodeEvent::Disconnect), hub_state);
        handle_stream_close(serial, hub_state); // `cmd_sender` is dropped here, which terminates `Execute` forwarding thread

        result
    })
}

/// Cleanup thread function for removing disconnected nodes after grace period.
///
/// This assumes the following:
/// - grace period is a constant, i.e. later disconnected nodes shall be removed later
/// - nodes in cleanup queue are sorted by increasing expire time (i.e. disconnected time)
///
/// If assumptions are not satisfied, stale nodes may not be cleaned up in time.
///
/// This is a blocking function and does not exit unless interrupted.
fn thread_cleanup(hub_state: HubStateMutex, cleanup_state: CleanupStateMutex) {
    loop {
        let (lock, cvar) = &*cleanup_state;

        // assumption: cleanup queue is sorted; satisfied for free by insert order
        // note: this assumption does not hold if item order is modified, e.g. with `swap_remove`
        let next_expire = lock.lock().unwrap().first().cloned();
        if let Some((serial, expire)) = next_expire {
            // wait until next earliest expire
            thread::sleep(expire - Instant::now()); // possible zero, if expire < now

            assert!(
                lock.lock().unwrap().remove(0).0 == serial,
                "order of nodes in cleanup queue has changed"
            );

            let mut guard = hub_state.lock().unwrap();
            let (_, ref mut nodes, _) = *guard;
            nodes.retain(|(node, _)| node.serial != serial);
        } else {
            // cleanup queue is empty, wait until condvar ping
            let mut queue = lock.lock().unwrap();
            while queue.is_empty() {
                queue = cvar.wait(queue).unwrap();
            }
        }
    }
}

/// Main function listening for incoming remote node connections.
///
/// This is a blocking function and does not exit unless interrupted.
pub fn main(listener: TcpListener, hub_state: HubStateMutex) {
    // (serial, expire_time) pairs
    // when node disconnects, it is added here with expire_time = now + disconnect_grace_period
    // when expire_time < now, it is removed from hub_state and this list
    let cleanup_state: CleanupStateMutex = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
    thread::spawn({
        let hub_state = hub_state.clone();
        let cleanup_state = cleanup_state.clone();
        move || thread_cleanup(hub_state, cleanup_state)
    });

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let hub_state: HubStateMutex = hub_state.clone();
                let cleanup_state: CleanupStateMutex = cleanup_state.clone();

                thread::spawn(move || {
                    let address = stream.peer_addr().unwrap();

                    if let Err(e) = thread_main(stream, &hub_state) {
                        eprintln!("Error while handling remote connection ({address}): {e}");
                    }

                    // update `hub_state` to indicate disconnection
                    let mut guard = hub_state.lock().unwrap();
                    let (_, ref mut nodes, _) = *guard;
                    nodes.iter_mut().for_each(|(node, _)| {
                        // immediately after disconnect, we know the address is still unique
                        // so we extract the serial which is always unique
                        // (we cannot trust address once we drop guard, because same address may connect again)
                        if node.address == address {
                            node.connected = false;
                            let (lock, cvar) = &*cleanup_state;
                            lock.lock().unwrap().push((
                                node.serial,
                                Instant::now()
                                    + Duration::from_secs(get_config!(hub).disconnect_grace_period),
                            ));
                            cvar.notify_one();
                        }
                    });
                });
            }
            Err(e) => {
                eprintln!("Error accepting remote connection: {e}");
            }
        };
    }
}
