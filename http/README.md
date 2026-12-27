# SecMon: HTTP

HTTP server integration that exposes unix-socket-based hub client interface over HTTP.

This integration should allow clients written in other programming languages to easily communicate with the hub daemon, as the HTTP server handles translation between json serialization and postcard binary serialization.

## Usage

Start http server with `secmon-http`.

The server binds to `127.0.0.1:9993` by default, but you may change it with configuration file.

Sample requests:

```bash
# subscribe to node updates
curl -i -N ws://localhost:9993/subscribe

# list all nodes
curl http://localhost:9993/

# list nodes identified by "fury"
# note: query string can be serial, address, hostname, or group
curl http://localhost:9993/fury

# execute command with label "echo" on node with serial "1"
curl -i -N ws://localhost:9993/1/execute/echo
```

See `secmon-http help` for more information.

## Remarks

For obvious reasons, `secmon-http` must run on the same server and under the same user as `secmon hub`, as they communicate over unix socket.

The HTTP server does not support authentication, and so it should only be exposed on a trusted network.
