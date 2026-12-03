# SecMon

A high-performance tool for monitoring security attributes on multiple servers, plus executing commands remotely based on an allowlist.

This is a mini distributed system experiment, where remote nodes communicates with hub, and hub communicates with terminal clients.

```text
Client 1 <---UDS---> Hub <---TCP---> Node 1
                     ^ ^
Client 2 <-----------| |-----------> Node 2
```

`hub` is the central server, it:

- receives updates from remote nodes via tcp socket
- broadcasts updates from all nodes to subscribed terminal clients via unix socket
- accepts commands from terminal clients, forwards commands to node, and then forwards responses back to client

`node` is the server being monitored, it:

- collects data and updates hub atomically on changed data
- responds to commands from hub (possibly streaming result), such as executing an allowed shell command
- supports multiplexed command execution, i.e. running multiple commands with real-time streaming results in parallel

`client` is the terminal client, it:

- communicates with hub via unix socket, and so must run on the same server as hub
- allows integration to be built based on the custom protocol; the cli client is a minimal viable implementation

## Packages

**Core** \[[README](./core/README.md)\]: The core `hub` and `node` daemon, plus a minimal viable implementation of cli client.

**HTTP** \[[README](./http/README.md)\]: HTTP server integration that exposes unix-socket-based hub command interface over HTTP.

**Telegram** \[[README](./telegram/README.md)\]: Telegram bot integration for single-user control and updates.

**Discord** \[[README](./discord/README.md)\]: Discord webhook integration for single-webhook updates.

**Utils** \[[README](./utils/README.md)\]: Lib-only package for shared utility functions.

Binaries may be built with `cargo build --release` and should be installed and configured on servers manually. They may also be made to launch automatically with `systemctl`. Note that the program must be restarted when the config changes, as it does not listen to signals such as `SIGUSR1` for reloading config.

## The Philosophy (Data Monitored)

Two types of data are monitored: `stored` and `tracked-but-not-stored` (aka `tracked-only`). Stored data is part of the persistent node state and may be fetched at any time, and is also broadcasted to subscribed clients on updates. Tracked-only data is only broadcasted to subscribed clients, and is not stored by `hub` or `node` (that said, client might store such data if needed).

This design aligns with the principle of this project of being a "monitor" rather than a "log viewer", i.e. the project is supposed to monitor and notify changes, rather than serve as a portal to read remote logs. That being said, if the node's link is down and the node is unable to broadcast an update, then it would not attempt to retry (at application layer), because it doesn't know when the link may come back up, and the update is likely already outdated when link is back up.

`who` and `wg` data are stored because they are polled and thus must be stored to compare changes. The "storage" is a by-product of polling, despite the data turning out to be interesting to be stored for efficient fetching/displaying in cli client.

`auth` (log) data is inherently "ephemeral" - it is hard to track the exact state of current sessions by reading log (technically, it is possible, but building such state is too fragile compared with using the stable data printed by `who` or `wg`). Also, it is much more interesting to subscribe to such data for updates and ping the terminal client when a login occurs, than to, say, "view last 10 successful logins".

## Contributing

This project was built with minimal llm-generated code and zero agentic programming. Contributions shall adhere to such principles, and programmers shall be fully responsible for the changes they make.

This project is intended to be a minimal experiment without scope creep, i.e. the program shall have minimal execution footprint, and shall not heavily overlap with what others have already built. Unnecessary features shall not be introduced.

`cargo-husky` is used to install a pre-commit hook that runs typo check (with `typos-cli`), `cargo fmt`, `cargo clippy` and integration tests (with `nextest`). The hook is installed when `cargo nextest run` is first ran, and may be manually removed by deleting `.git/hooks/pre-commit`. The hook only raises warnings and does not modify any files.
