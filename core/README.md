# SecMon: Core

The core `hub` and `node` daemon, plus a minimal viable implementation of cli client.

This package contains definitions of all models, traits and methods, which are public for integration use.

## Usage

Copy [`config.toml`](./src/config.toml) to `~/.config/secmon/config.toml` or `/etc/secmon/config.toml`, or use `-c /path/to/config.toml` at launch time. Optionally modify the config file to satisfy deployment needs.

Start daemon with `secmon <hub|node>`.

The following commands can be used on the `hub` server:

- `secmon subscribe`: subscribe to node updates - mostly for debug purpose, or if you want to watch terminal print things
- `secmon <list|->`: print info of all nodes
- `secmon <node>`: print info of one node
- `secmon <node|-> <command-label>`: execute a command on one/all node(s) and stream output
- `secmon <group>`: print info of all nodes in group
- `secmon <group> <command-label>`: execute a command on all nodes in group and stream output

`<group>` is set in node's config, since all nodes are assumed trusted either by secure network or by noise protocol. If a query can identify both a group and a node (e.g. a group's name is also a node's hostname), then the group takes precedence (i.e. individual matched nodes are omitted, unless the node is also in the matched group).

Note that no arbitrary command execution is allowed and each node must explicitly configure an allowlist for commands. Also, no command arguments are allowed to prevent non-whitelisted commands from being maliciously injected by abusing arguments. 

See `secmon help` for more information.

## Crypto

Noise protocol with `Noise_XKpsk0_25519_ChaChaPoly_BLAKE2s` pattern is supported for connections over insecure networks.

To filter unwanted/malicious nodes, either preshared key or node whitelist (or both) shall be configured. Preshared key encrypts all communications from the first message, and so unauthorized nodes cannot complete a handshake at all. On the other hand, node whitelist checks node's public key after handshake, and drops connection if the key is not whitelisted.

A helper command `secmon genkey <pair|psk>` is provided to conveniently generate key pairs and preshared keys.

Details about the implementation can be found in [`crypto.rs`](./src/crypto.rs).

## Features

Features are primarily intended for debugging and testing purposes. The following features are supported:

- `config-serialization`: Implements `Serialize` for configuration structs. Note that re-serialized config may not be the same as original, e.g. empty values are filled with defaults.
- `frequent-keepalive`: Reduces `KEEPALIVE_INTERVAL` for `TCP` and `UNIX` to 500ms.
- `fault-injection`: Injects configurable procedures that make the program behave abnormally.

For `fault-injection`, fault procedures are hard-coded, and may be enabled via environment variables:

| Variable | Type | Daemon | Effect |
|---|---|---|---|
| `FAULT_NODE_STALL` | `bool` | node | Makes node send `48` bytes of `0u8` at `TCP_KEEPALIVE_INTERVAL * 2 / byte` rate after establishing TCP connection with hub. |
| `FAULT_NODE_SILENCE` | `bool` | node | Hangs node indefinitely immediately after completing protocol handshake with hub. |
| `FAULT_NODE_STATE_DELAY` | `u64` | node | Delays response to `Request::NodeState` by the given duration (in seconds). |

## Testing

Integration tests for core protocol design (including fault handling) can be found in [./tests/](./tests/):
- [comm.rs](./tests/comm.rs) covers client-hub-node communication.
- [crypto.rs](./tests/crypto.rs) covers secure transport with noise protocol.

Tests may be ran with `cargo test` or `cargo nextest run`.

Random ports and temporary sockets are used to avoid conflicts when running tests in parallel.

Note: The tests utilize [secmon-utils](../utils/README.md) for client-hub socket communication.

## Benchmark

Basic benchmark with different configurations for node count, command execution and noise protocol can be found in [./benches/main.rs](./benches/main.rs). Note that the benchmark indicates a lower-bound of secmon's performance, because all nodes are spawned locally, which may contend resources in command execution.

Benchmarks may be ran with `cargo bench`.

Results on a Ryzen 7 8840HS laptop (8C/16T):

| benchmark | fastest | slowest | median | mean | samples |
|---|---:|---:|---:|---:|---:|
| `noise-off/nodes-1/execs-0` | 2.942 ms | 4.109 ms | 2.995 ms | 3.349 ms | 3 |
| `noise-off/nodes-1/execs-1` | 4.275 ms | 5.582 ms | 5.581 ms | 5.146 ms | 3 |
| `noise-off/nodes-1/execs-10` | 5.004 ms | 6.178 ms | 5.196 ms | 5.459 ms | 3 |
| `noise-off/nodes-1/execs-100` | 19.7 ms | 21.57 ms | 19.77 ms | 20.34 ms | 3 |
| `noise-off/nodes-10/execs-0` | 15.55 ms | 15.85 ms | 15.63 ms | 15.68 ms | 3 |
| `noise-off/nodes-10/execs-1` | 17.35 ms | 18.76 ms | 17.57 ms | 17.89 ms | 3 |
| `noise-off/nodes-10/execs-10` | 28.59 ms | 31.31 ms | 30.23 ms | 30.04 ms | 3 |
| `noise-off/nodes-10/execs-100` | 168.3 ms | 174.4 ms | 169.5 ms | 170.7 ms | 3 |
| `noise-off/nodes-100/execs-0` | 145.2 ms | 147.7 ms | 147.6 ms | 146.8 ms | 3 |
| `noise-off/nodes-100/execs-1` | 164.9 ms | 170.9 ms | 170.3 ms | 168.7 ms | 3 |
| `noise-off/nodes-100/execs-10` | 302.4 ms | 314.9 ms | 307.1 ms | 308.1 ms | 3 |
| `noise-off/nodes-100/execs-100` | 1.669 s | 1.683 s | 1.675 s | 1.675 s | 3 |
| `noise-off/nodes-1000/execs-0` | 1.505 s | 1.507 s | 1.506 s | 1.506 s | 3 |
| `noise-off/nodes-1000/execs-1` | 1.685 s | 1.69 s | 1.687 s | 1.687 s | 3 |
| `noise-off/nodes-1000/execs-10` | 3.099 s | 3.11 s | 3.1 s | 3.103 s | 3 |
| `noise-off/nodes-1000/execs-100` | 18.12 s | 18.21 s | 18.18 s | 18.17 s | 3 |
| `noise-on/nodes-1/execs-0` | 4.192 ms | 6.112 ms | 5.539 ms | 5.281 ms | 3 |
| `noise-on/nodes-1/execs-1` | 5.257 ms | 5.701 ms | 5.294 ms | 5.417 ms | 3 |
| `noise-on/nodes-1/execs-10` | 6.205 ms | 6.46 ms | 6.282 ms | 6.316 ms | 3 |
| `noise-on/nodes-1/execs-100` | 22.29 ms | 25.52 ms | 23.75 ms | 23.85 ms | 3 |
| `noise-on/nodes-10/execs-0` | 16.76 ms | 17.19 ms | 17.02 ms | 16.99 ms | 3 |
| `noise-on/nodes-10/execs-1` | 18.57 ms | 19.08 ms | 18.68 ms | 18.78 ms | 3 |
| `noise-on/nodes-10/execs-10` | 30.89 ms | 34.02 ms | 32.9 ms | 32.6 ms | 3 |
| `noise-on/nodes-10/execs-100` | 176.2 ms | 184.8 ms | 183.3 ms | 181.4 ms | 3 |
| `noise-on/nodes-100/execs-0` | 147.2 ms | 153 ms | 147.3 ms | 149.2 ms | 3 |
| `noise-on/nodes-100/execs-1` | 167.1 ms | 174.3 ms | 170.9 ms | 170.8 ms | 3 |
| `noise-on/nodes-100/execs-10` | 310.6 ms | 317.1 ms | 316.6 ms | 314.8 ms | 3 |
| `noise-on/nodes-100/execs-100` | 1.779 s | 1.819 s | 1.791 s | 1.796 s | 3 |
| `noise-on/nodes-1000/execs-0` | 1.504 s | 1.507 s | 1.506 s | 1.506 s | 3 |
| `noise-on/nodes-1000/execs-1` | 1.685 s | 1.694 s | 1.688 s | 1.689 s | 3 |
| `noise-on/nodes-1000/execs-10` | 3.191 s | 3.228 s | 3.225 s | 3.215 s | 3 |
| `noise-on/nodes-1000/execs-100` | 18.35 s | 18.44 s | 18.4 s | 18.4 s | 3 |
  
## Remarks

`hub` does not monitor its own resources, so a separate `node` should be launched on the same server as `hub`.

Nodes check `who` and `wg` every second, and watch for changes on `auth` with `journalctl -f`, and update `hub` atomically once something changes.

Ubuntu 26.04 dropped support for `who` where it outputs nothing and the current solution is to use `gnuwho`. Node would try to use `gnuwho` first and fall back to `who` if `gnuwho` does not exist (because node cannot tell if empty output from `who` means there is no active sessions, or if `who` is broken).
