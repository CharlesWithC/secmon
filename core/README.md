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
  
## Remarks

`hub` does not monitor its own resources, so a separate `node` should be launched on the same server as `hub`.

Nodes check `who` and `wg` every second, and watch for changes on `auth` with `journalctl -f`, and update `hub` atomically once something changes.

Ubuntu 26.04 dropped support for `who` where it outputs nothing and the current solution is to use `gnuwho`. Node would try to use `gnuwho` first and fall back to `who` if `gnuwho` does not exist (because node cannot tell if empty output from `who` means there is no active sessions, or if `who` is broken).
