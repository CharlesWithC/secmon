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
| `FAULT_NODE_STALL` | `bool` | node | Makes node send `0x7FFF` bytes of `0u8` every `TCP_KEEPALIVE_INTERVAL * 2` after establishing TCP connection with hub. |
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
| `noise-off/nodes-1/execs-0` | 3.199 ms | 5.519 ms | 4.207 ms | 4.308 ms | 3 |
| `noise-off/nodes-1/execs-1` | 4.913 ms | 6.078 ms | 5.025 ms | 5.339 ms | 3 |
| `noise-off/nodes-1/execs-10` | 5.258 ms | 7.662 ms | 5.319 ms | 6.08 ms | 3 |
| `noise-off/nodes-1/execs-100` | 20.48 ms | 20.83 ms | 20.75 ms | 20.68 ms | 3 |
| `noise-off/nodes-10/execs-0` | 16.48 ms | 18.24 ms | 16.94 ms | 17.22 ms | 3 |
| `noise-off/nodes-10/execs-1` | 17.86 ms | 19.39 ms | 18.05 ms | 18.44 ms | 3 |
| `noise-off/nodes-10/execs-10` | 38.33 ms | 44.22 ms | 43.06 ms | 41.87 ms | 3 |
| `noise-off/nodes-10/execs-100` | 169.9 ms | 176.7 ms | 174.3 ms | 173.7 ms | 3 |
| `noise-off/nodes-100/execs-0` | 151.3 ms | 153.8 ms | 153.1 ms | 152.8 ms | 3 |
| `noise-off/nodes-100/execs-1` | 171.5 ms | 175.6 ms | 174.5 ms | 173.9 ms | 3 |
| `noise-off/nodes-100/execs-10` | 311.3 ms | 317.4 ms | 315.8 ms | 314.8 ms | 3 |
| `noise-off/nodes-100/execs-100` | 1.723 s | 1.761 s | 1.723 s | 1.736 s | 3 |
| `noise-off/nodes-1000/execs-0` | 1.537 s | 1.554 s | 1.549 s | 1.547 s | 3 |
| `noise-off/nodes-1000/execs-1` | 1.726 s | 1.737 s | 1.733 s | 1.732 s | 3 |
| `noise-off/nodes-1000/execs-10` | 3.299 s | 3.36 s | 3.349 s | 3.336 s | 3 |
| `noise-off/nodes-1000/execs-100` | 19.07 s | 19.19 s | 19.09 s | 19.12 s | 3 |
| `noise-on/nodes-1/execs-0` | 4.18 ms | 5.842 ms | 5.453 ms | 5.158 ms | 3 |
| `noise-on/nodes-1/execs-1` | 5.271 ms | 16.73 ms | 6.075 ms | 9.361 ms | 3 |
| `noise-on/nodes-1/execs-10` | 6.31 ms | 6.635 ms | 6.447 ms | 6.464 ms | 3 |
| `noise-on/nodes-1/execs-100` | 23.12 ms | 25.55 ms | 24.82 ms | 24.5 ms | 3 |
| `noise-on/nodes-10/execs-0` | 17.72 ms | 18.02 ms | 17.75 ms | 17.83 ms | 3 |
| `noise-on/nodes-10/execs-1` | 18.94 ms | 20.69 ms | 19.02 ms | 19.55 ms | 3 |
| `noise-on/nodes-10/execs-10` | 33.04 ms | 42.65 ms | 41.7 ms | 39.13 ms | 3 |
| `noise-on/nodes-10/execs-100` | 192.9 ms | 198.9 ms | 193.3 ms | 195 ms | 3 |
| `noise-on/nodes-100/execs-0` | 151.7 ms | 156.8 ms | 154 ms | 154.2 ms | 3 |
| `noise-on/nodes-100/execs-1` | 168.7 ms | 176.5 ms | 172.6 ms | 172.6 ms | 3 |
| `noise-on/nodes-100/execs-10` | 331 ms | 336.5 ms | 334.7 ms | 334.1 ms | 3 |
| `noise-on/nodes-100/execs-100` | 1.889 s | 1.895 s | 1.894 s | 1.893 s | 3 |
| `noise-on/nodes-1000/execs-0` | 1.545 s | 1.548 s | 1.546 s | 1.547 s | 3 |
| `noise-on/nodes-1000/execs-1` | 1.744 s | 1.748 s | 1.748 s | 1.746 s | 3 |
| `noise-on/nodes-1000/execs-10` | 3.429 s | 3.438 s | 3.437 s | 3.435 s | 3 |
| `noise-on/nodes-1000/execs-100` | 19.59 s | 19.74 s | 19.65 s | 19.66 s | 3 |
  
## Remarks

`hub` does not monitor its own resources, so a separate `node` should be launched on the same server as `hub`.

Nodes check `who` and `wg` every second, and watch for changes on `auth` with `journalctl -f`, and update `hub` atomically once something changes.

Ubuntu 26.04 dropped support for `who` where it outputs nothing and the current solution is to use `gnuwho`. Node would try to use `gnuwho` first and fall back to `who` if `gnuwho` does not exist (because node cannot tell if empty output from `who` means there is no active sessions, or if `who` is broken).
