use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{bounded, unbounded};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

mod data;
mod handler;
use secmon::config::{CONFIG, NodeConfig, NodeResource, get_config};
use secmon::crypto::{
    NOISE_HANDSHAKE_TIMEOUT, NOISE_MAXLEN, NOISE_PATTERN, NoiseShared, NoisyStream,
};
use secmon::models::node::{NodeDataError, NodeState, TCP_KEEPALIVE_INTERVAL};
use secmon::models::packet::{Request, Response};
use secmon::traits::iosered::IOSerialized;
use secmon::traits::tryclone::TryClone;
use secmon::utils::watchdog;

/// Node-side main function to communicate with hub.
///
/// This is a blocking function and does not exit unless interrupted.
pub fn main() -> Result<()> {
    let mut first_connect = true; // only true on first connect
    let mut last_connect_successful = true; // init to true to print first error
    let mut reconnect_wait = Duration::from_millis(100);
    loop {
        let node_config = get_config!(node);
        let NodeConfig {
            hub_ip: ip,
            hub_port: port,
            ..
        } = node_config;

        let result = thread::scope(|s| {
            let mut stream = TcpStream::connect((*ip, *port))?;
            stream.set_nodelay(true)?;

            #[cfg(feature = "fault-injection")]
            if let Some(true) = crate::fault::get_fault_config!(node_stall) {
                // need to write some junk to hub, because o/w hub kills by keepalive
                let mut stream = stream.try_clone()?;
                for _ in 0..48 {
                    stream.write_all(&[0u8])?;
                    thread::sleep(TCP_KEEPALIVE_INTERVAL * 2);
                }
            };

            // noise protocol handshake
            let noise_config = &get_config!(node).noise;
            let mut noise = None;
            if noise_config.enable {
                let mut hs = snow::Builder::new(NOISE_PATTERN.parse()?)
                    .local_private_key(noise_config.private_key.as_ref())?
                    .remote_public_key(noise_config.hub_public_key.as_ref())?
                    .psk(0, &noise_config.preshared_key.into())?
                    .build_initiator()?;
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
                            "Hub failed to complete noise protocol handshake (timeout after {} seconds)",
                            NOISE_HANDSHAKE_TIMEOUT.as_secs()
                        );
                        let _ = killer.shutdown(Shutdown::Both);
                    },
                );

                // -> e, es
                let n = hs.write_message(&[], &mut buf_noise)?;
                assert!(n == 48, "first handshake message should be 48 bytes long");
                stream.write_all(&buf_noise[..n])?;
                // <- e, ee
                let mut buf = [0u8; 48];
                stream.read_exact(&mut buf)?;
                hs.read_message(buf.as_slice(), &mut buf_noise)?;
                // -> s, ee
                let n = hs.write_message(&[], &mut buf_noise)?;
                assert!(n == 64, "third handshake message should be 64 bytes long");
                stream.write_all(&buf_noise[..n])?;

                watchdog_tx.send(())?; // send watchdog signal once handshake is done

                if !hs.is_handshake_finished() {
                    bail!("Failed to complete noise protocol handshake");
                }

                noise = Some(Arc::new(NoiseShared {
                    state: hs.into_stateless_transport_mode()?,
                    tx: Mutex::new(0),
                    rx: Mutex::new(0),
                }));
            }

            let mut stream = NoisyStream { stream, noise };

            // secmon handshake
            let NodeConfig {
                hostname, group, ..
            } = node_config;
            stream.write(&Response::Connect {
                hostname: hostname.clone(),
                group: group.clone(),
                reconnect: !first_connect,
            })?;

            // check ack on connect
            // this is necessary because noise protocol may silently fail a connection
            let Response::Connect {
                hostname: echo_hostname,
                group: echo_group,
                reconnect: echo_reconnect,
            } = stream.read::<Response>()?
            else {
                bail!(
                    "Failed to complete secmon handshake: missing Response::Connect acknowledgment"
                );
            };

            if *hostname == echo_hostname
                && *group == echo_group
                && !first_connect == echo_reconnect
            {
                println!("Connected to hub {ip}:{port}");

                first_connect = false;
                last_connect_successful = true;
                reconnect_wait = Duration::from_millis(100);
            } else {
                bail!(
                    "Failed to complete secmon handshake: invalid Response::Connect acknowledgment"
                );
            }

            #[cfg(feature = "fault-injection")]
            if let Some(true) = crate::fault::get_fault_config!(node_silence) {
                loop {
                    std::thread::park();
                }
            };

            // sender & receiver for stream writer (`sw`)
            // everything to be sent to stream should be sent to `sw_s`
            // anything received by `sw_r` is written to `stream`
            // this allows multiple threads to write to stream safely
            let (sw_s, sw_r) = unbounded::<Response>();

            // flag for terminating threads when main thread is done
            let terminate_flag = Arc::new(Mutex::new(false));

            // long-living child processes to be killed on termination
            let child_journalctl = Arc::new(Mutex::new(None));

            // current node state (we cache this to respond to `NodeState` command)
            let node_state_mutex = Arc::new(Mutex::new(NodeState {
                sessions: Err(NodeDataError::Initializing),
                wg_peers: Err(NodeDataError::Initializing),
            }));

            {
                // thread that handles stream write
                // note: `sw_r` is moved here; this is the only stream "writing" thread
                // note: `terminate_flag` is not needed here because `sw_r` will fail
                //       when all senders are closed (i.e. state update thread & worker)
                let mut sw = stream
                    .try_clone()
                    .map_err(|e| anyhow!("Unable to clone stream: {e}"))?;

                s.spawn(move || -> Result<()> {
                    loop {
                        let data = sw_r.recv()?;
                        sw.write(&data)?;
                    }
                });
            }

            {
                // thread that keeps track of node state changes and keep-alive
                // note: this thread relies on `terminate_flag` for termination
                // note: this thread does not deal with stream directly
                let sw_s = sw_s.clone();
                let terminate_flag = terminate_flag.clone();
                let node_state_mutex = node_state_mutex.clone();

                s.spawn(move || -> Result<()> {
                    let mut last_keepalive = SystemTime::now();
                    loop {
                        if *terminate_flag.lock().unwrap() {
                            return Ok(());
                        }

                        // update node state
                        let (updated, data) = handler::update_node_state(&node_state_mutex);
                        if updated {
                            sw_s.send(Response::NodeUpdate(data))?;
                        }

                        // handle keep alive
                        if SystemTime::now() - TCP_KEEPALIVE_INTERVAL >= last_keepalive {
                            sw_s.send(Response::KeepAlive)?;
                            last_keepalive = SystemTime::now();
                        }

                        thread::sleep(Duration::from_secs(1));
                    }

                    // `sw_s` is dropped when thread terminates on `terminate_flag`
                });
            }

            if node_config
                .resources
                .iter()
                .any(|s| matches!(s, NodeResource::Auth))
            {
                // thread that tracks `journalctl` for updates
                // note: to terminate this thread, set `terminate_flag` to `true`
                //       and then kill the journalctl child process; killing without
                //       `terminate_flag=true` will cause respawning/retrying
                // note: currently only `auth` log relies on `journalctl`; if more types
                //       of logs are tracked in the future, update the condition of the
                //       `if` to trigger this code block on other `node_config`; the handler
                //       for `journalctl` would decide what logs to track based on `node_config`
                let sw_s = sw_s.clone();
                let terminate_flag = terminate_flag.clone();
                let child_opt_mutex = child_journalctl.clone();

                s.spawn(move || {
                    loop {
                        if *terminate_flag.lock().unwrap() {
                            return;
                        }

                        let success = handler::handle_journalctl(&sw_s, &child_opt_mutex);
                        if !success {
                            // error is relayed to hub; do not retry on error
                            return;
                        } // otherwise, child likely got terminated, continue with loop
                    }
                });
            }

            // main function that handles stream read and hub commands
            // note: `stream` and `sw_s` are moved here; this is the only stream "reading" function
            // note: this is a blocking function that terminates on stream close
            let result = move || -> Result<()> {
                loop {
                    let command = stream.read::<Request>()?;
                    println!("Received {command}");
                    handler::handle_command(&sw_s, &command, &node_state_mutex)?;
                }

                // `sw_s` is dropped when function returns
            }();

            // main worker is done, terminate other threads
            *terminate_flag.lock().unwrap() = true;

            // kill child processes
            #[expect(
                clippy::single_element_loop,
                reason = "potential for more child targets"
            )]
            for mutex in [child_journalctl] {
                let child_opt = &mut *mutex.lock().unwrap();
                if let Some(child) = child_opt {
                    let _ = child.kill();
                }
            }

            // directly relay result
            result
        });

        if let Err(e) = result {
            if !node_config.reconnect {
                // if no reconnect, then propagate error
                bail!("Error communicating with hub: {e}");
            } else if last_connect_successful {
                // otherwise, print error here and reconnect
                eprintln!("Error communicating with hub: {e}");
            }
        } else {
            // if no reconnect, then complete and return
            return Ok(());
        } // otherwise, reconnect

        reconnect_wait += reconnect_wait;
        reconnect_wait = std::cmp::min(reconnect_wait, Duration::from_secs(16));
        last_connect_successful = false;
        println!("Reconnecting after {}ms...", reconnect_wait.as_millis());
        thread::sleep(reconnect_wait);
    }
}
