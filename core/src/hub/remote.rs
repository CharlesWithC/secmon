use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use std::collections::HashMap;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use secmon::config::{CONFIG, get_config};
use secmon::crypto::{
    Key, NOISE_HANDSHAKE_MAXLEN, NOISE_HANDSHAKE_MAXTIME, NOISE_MAXLEN, NOISE_PATTERN, NoiseShared,
    NoisyStream,
};
use secmon::models::hub::{ChannelPacket, CleanupStateMutex, HubStateMutex, Node};
use secmon::models::node::{NodeDataError, NodeEvent, NodeUpdate, TCP_KEEPALIVE_INTERVAL};
use secmon::models::packet::{Request, Response};
use secmon::traits::iosered::IOSerialized;
use secmon::traits::tryclone::TryClone;
use secmon::utils::deadline_watchdog;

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
        last_state_update: UNIX_EPOCH,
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
                    $node.last_state_update = SystemTime::now();
                })*
            }
        }

        let node = &mut nodes[index].0;
        update_node!(node, data, [sessions, wg_peers]);

        if let Some(event) = data.event {
            match event {
                NodeEvent::Connect(_) | NodeEvent::Disconnect => {} // should not occur
                NodeEvent::KeepAlive => {
                    node.last_keepalive = SystemTime::now();
                }
            }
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
fn thread_main(stream: TcpStream, hub_state: &HubStateMutex) -> Result<()> {
    let serial;
    let cmd_receiver;
    let address = stream.peer_addr().unwrap();
    let hostname;
    let group;

    // set timeout to 3 keepalives
    // i.e. if we miss 3 consecutive keepalives, we kill the connection
    //      this prevents a connection from hanging forever if node dies
    stream.set_write_timeout(Some(Duration::from_secs(TCP_KEEPALIVE_INTERVAL * 3)))?;
    stream.set_read_timeout(Some(Duration::from_secs(TCP_KEEPALIVE_INTERVAL * 3)))?;

    // wrap stream
    // note: encryption is disabled during handshake as `noise=None`
    let mut stream = NoisyStream {
        stream,
        noise: None,
    };
    let mut wanted_hostname: Option<String> = None; // for `use_whitelist`

    // noise protocol handshake
    let noise_config = &get_config!(hub).noise;
    if noise_config.enable {
        let mut noise = snow::Builder::new(NOISE_PATTERN.parse()?)
            .local_private_key(noise_config.private_key.as_ref())?
            .psk(0, &noise_config.preshared_key.into())?
            .build_responder()?;
        let mut ct = [0u8; NOISE_MAXLEN]; // buffer for encrypted handshake data
        let mut pt = [0u8; NOISE_MAXLEN]; // empty buffer to make noise happy

        let killer = stream.stream.try_clone()?;
        let (watchdog_tx, watchdog_rx) = bounded::<()>(1);
        deadline_watchdog(
            watchdog_rx,
            NOISE_HANDSHAKE_MAXTIME,
            || {},
            || {},
            move || {
                println!(
                    "{address} failed to complete noise protocol handshake (timeout after {} seconds)",
                    NOISE_HANDSHAKE_MAXTIME.as_secs()
                );
                let _ = killer.shutdown(Shutdown::Both);
            },
        );

        // <- e, es
        let buf = stream.read_upto::<Vec<u8>>(NOISE_HANDSHAKE_MAXLEN)?;
        noise.read_message(buf.as_slice(), &mut pt)?;
        // -> e, ee
        let n = noise.write_message(&[], &mut ct)?;
        stream.write(&ct[..n].to_vec())?;
        // <- s, se
        let buf = stream.read_upto::<Vec<u8>>(NOISE_HANDSHAKE_MAXLEN)?;
        noise.read_message(buf.as_slice(), &mut pt)?;

        watchdog_tx.send(())?; // send watchdog signal once handshake is done

        if !noise.is_handshake_finished() {
            bail!("Failed to complete noise protocol handshake");
        }

        if noise_config.use_whitelist {
            let node_pubkey = Key::from(
                noise
                    .get_remote_static()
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

        stream.noise = Some(Arc::new(NoiseShared {
            state: noise.into_stateless_transport_mode()?,
            tx: Mutex::new(0),
            rx: Mutex::new(0),
        }));
    }

    // receive hostname on connect
    if let Response::Connect {
        hostname: node_hostname,
        group: node_group,
    } = stream.read::<Response>()?
    {
        hostname = node_hostname;
        group = node_group;

        if let Some(wanted) = wanted_hostname
            && wanted != hostname
        {
            bail!("{address} claims to be {hostname}, but is whitelisted as {wanted}");
        }

        (serial, cmd_receiver) = handle_new_node(&address, &hostname, &group, hub_state);
        broadcast_update(
            serial,
            &node_event(NodeEvent::Connect(hostname.clone())),
            hub_state,
        );
        match group {
            None => println!("{address} ({hostname}) connected and was assigned serial {serial}"),
            Some(ref group) => {
                println!(
                    "{address} ({hostname}:{group}) connected and was assigned serial {serial}"
                )
            }
        }
    } else {
        bail!("Invalid initial response: Should be Response::Connect");
    }

    // ack with node hostname to confirm connection establishment
    stream.write(&Response::Connect {
        hostname: hostname.clone(),
        group: group.clone(),
    })?;

    thread::scope(|s| {
        // note: we spawn the following threads here
        // 1. handle local commands
        //    - forward serialized commands to node
        //    - send non-serialized commands through channel to thread [2]
        // 2. forward non-serialized commands to node
        //    - ensure that only one non-serialized command is executed at a time
        // 3. forward all node response to client
        // note: the main tcp stream receiver uses a blocking loop, and forwards
        //       filtered node response through channel to thread [3]
        // in cleanup when main receiver exits, thread [3] is terminated immediately;
        // thread [1] is terminated after hub state is updated to drop receiver for client;
        // thread [2] is terminated after clearing buffer + pinging condvar

        // sender & receiver for stream reader (`sr`)
        // everything received by stream would be either handled locally or sent to `sr_s`
        // command handler should use `sr_r` to receive command responses
        let (sr_s, sr_r) = unbounded::<Response>();

        // mutex for tcp stream to prevent race condition on write
        // i.e. read is exempt, since we only have one blocking loop for read
        let sw = Arc::new(Mutex::new(
            stream
                .try_clone()
                .map_err(|e| anyhow!("Unable to clone stream: {e}"))?,
        ));

        // variables to track response forwarding for multiplexed commands
        // note: currently we only have `NodeState` w/o serial and `Execute` w/ serial
        //       but the following design allows for additional types of commands, w/ or w/o serial
        // note: we assume node properly sends response with matching serial
        // note: as long as a command has serial, we can send it to node, since response must have matching serial
        //       we allow up to one pending command w/o serial, as we use "existence of serial" in response to identify it
        let mut request_serial: u32 = 0; // increment-only serial
        // pending serialized responses
        type PendingResp = Arc<Mutex<HashMap<u32, Sender<Response>>>>;
        let pending_resp: PendingResp = Arc::new(Mutex::new(HashMap::new()));
        // up to one pending non-serialized response
        type PendingRespNoSerial = Arc<(Mutex<Option<Sender<Response>>>, Condvar)>;
        let pending_resp_no_serial: PendingRespNoSerial =
            Arc::new((Mutex::new(None), Condvar::new()));
        // channel for pending non-serialized commands (aka. pnsc)
        let (pnsc_s, pnsc_r) = unbounded::<(Request, Sender<Response>, Option<SystemTime>)>();

        // thread that handles local commands, and forwards serialized commands
        // non-serialized commands are sent to a separate thread for queuing
        // note: `cmd_receiver` and `pnsc_s` are moved here
        //       thread is terminated when `cmd_sender` is dropped, at cleanup when tcp stream closes
        let sw_t = sw.clone();
        let pr = pending_resp.clone();
        s.spawn(move || -> Result<()> {
            loop {
                let (mut command, resp_sender, expire_time) = cmd_receiver.recv()?;
                match &mut command {
                    // note: below arm MUST match ALL types of commands with serial
                    // if a serialized command goes to second arm, then we cannot match
                    // its response, since node will tag response with serial set by client
                    Request::Execute { serial, .. } => {
                        if expire_time.is_some_and(|t| SystemTime::now() > t) {
                            let _ = resp_sender.send(Response::CommandExpired);
                            continue;
                        }

                        // we queue commands with `serial` and handle response in separate thread
                        // this allows multiplexing parallel commands in one tcp stream
                        // note: we replace serial with local counter, and ignore client-supplied serial
                        *serial = request_serial;
                        pr.lock().unwrap().insert(*serial, resp_sender); // guard dropped at `;`
                        sw_t.lock().unwrap().write(&command)?;

                        request_serial += 1;
                    }
                    // note: this is "second" arm for non-serialized commands
                    _ => {
                        // send data to dedicated thread for processing
                        // so that these commands don't block serialized commands
                        // note: we use an unbounded channel, so we don't need a separate queue
                        // note: command expiry is checked when it is taken out of queue
                        pnsc_s.send((command, resp_sender, expire_time))?;
                    }
                }
            }
        });

        // thread that processes queue for pending non-serialized commands
        // note: `pnsc_r` is moved here
        // note: if tcp stream closes, then
        //       1. the cleanup code clears buffer in `pnsc` channel, clears `prns` lock, and pings `condvar`
        //       2. which allows this thread to complete a loop, if stuck at lock waiting
        //       3. which triggers error on `pnsc_r_t.recv()`, since sender is dropped and buffer is cleared
        let sw_t = sw.clone();
        let prns = pending_resp_no_serial.clone();
        let pnsc_r_t = pnsc_r.clone();
        s.spawn(move || -> Result<()> {
            loop {
                // we allow up to one command with no serial
                // we can identify its response with "existence of serial"
                let (command, resp_sender, expire_time) = pnsc_r_t.recv()?; // data sent from local command handling thread
                let (lock, cvar) = &*prns;
                let mut cur_resp_sender = lock.lock().unwrap();
                // wait until response for last non-serialized command is finished
                while !cur_resp_sender.is_none() {
                    // double check `pending_cmd` as `cvar.wait` is "susceptible to spurious wakeups"
                    cur_resp_sender = cvar.wait(cur_resp_sender).unwrap();
                }
                if expire_time.is_some_and(|t| SystemTime::now() > t) {
                    let _ = resp_sender.send(Response::CommandExpired);
                    continue;
                }
                // relay command if not expired
                *cur_resp_sender = Some(resp_sender);
                sw_t.lock().unwrap().write(&command)?;
            }
        });

        // thread that forwards node responses to local clients
        // note: `sr_r` is moved here
        //       thread is terminated when `sr_s` is dropped, at cleanup when tcp stream closes
        let prns = pending_resp_no_serial.clone();
        s.spawn(move || -> Result<()> {
            loop {
                // `sr_r.recv()` should not fail since `sr_s` is managed in this func
                let resp = sr_r.recv()?;
                // we check if response is a streaming response
                let is_streaming = secmon::utils::is_streaming_response(&resp);
                match &resp {
                    // serialized response => find sender in `pending_cmds` to forward response
                    Response::Result { serial, .. } | Response::ResultStream { serial, .. } => {
                        let serial = *serial; // copy serial so we can consume `resp`
                        let s = pending_resp.lock().unwrap().get(&serial).cloned(); // guard dropped at `;`
                        if let Some(resp_sender) = s {
                            // ignore error on `.send`, so we don't invalidate serial preemptively
                            // otherwise, the `eprintln!` will be triggered unnecessarily
                            let _ = resp_sender.send(resp);
                            if !is_streaming {
                                pending_resp.lock().unwrap().remove(&serial);
                            }
                        } else {
                            // this should indicate a programming error
                            // where a streaming response is marked as finished, before it is actually finished
                            eprintln!(
                                "Ignored response with invalid serial {serial} from {address}"
                            );
                        }
                    }
                    // non-serialized response => use `pending_resp_no_serial` to forward response
                    _ => {
                        let (lock, _) = &*prns;
                        let s = lock.lock().unwrap().clone(); // guard dropped at `;`
                        if let Some(resp_sender) = s {
                            // ignore error on `.send`, so we don't release `prns` preemptively
                            // otherwise, responses for current request could be tagged to a later request
                            let _ = resp_sender.send(resp);
                            if !is_streaming {
                                let (lock, cvar) = &*prns;
                                *lock.lock().unwrap() = None;
                                cvar.notify_one();
                            }
                        }
                    }
                }
            }
        });

        // main function that handles stream read
        // note: `stream` and `sr_s` are moved here; this is the only stream "reading" function
        // note: this is a blocking function that terminates on stream close
        let result = move || -> Result<()> {
            loop {
                let resp = stream.read::<Response>()?;

                match resp {
                    Response::KeepAlive | Response::Connect { .. } => {}
                    _ => {
                        println!("{address} ({hostname}) responded {resp}");
                    }
                }

                match resp {
                    Response::KeepAlive => {
                        let data = node_event(NodeEvent::KeepAlive);
                        broadcast_update(serial, &data, hub_state);
                        update_hub_state(serial, &address, &hostname, &group, data, hub_state);
                    }
                    Response::Connect { .. } => {} // should not occur
                    Response::NodeUpdate(data) => {
                        broadcast_update(serial, &data, hub_state);
                        update_hub_state(serial, &address, &hostname, &group, data, hub_state);
                    }
                    response => {
                        // broadcast other response directly
                        sr_s.send(response)?;
                    }
                }
            }
        }(); // `sr_s` is dropped here, which terminates command response handling thread

        broadcast_update(serial, &node_event(NodeEvent::Disconnect), hub_state);
        handle_stream_close(serial, hub_state); // `cmd_sender` is dropped here, which terminates local command handling thread

        // cleanup to terminate thread that processes non-serialized commands
        for _ in pnsc_r.iter() {} // clear `pnsc` read buffer; continues when `pnsc_s` is dropped and buffer is empty
        let (lock, cvar) = &*pending_resp_no_serial;
        *lock.lock().unwrap() = None;
        cvar.notify_one(); // clear lock waiting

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
