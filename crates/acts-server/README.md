# acts-server

The acts workflow server: an embedded acts engine exposed over multiple
transports. It registers the core packages plus the transport plugins
selected by the server config, and ships together with `acts-cli`.

## Install

### Option 1 — GitHub release binaries (macOS / Linux / Windows)

Every `v*` tag builds `acts-server` and `acts-cli` and uploads them to the
[GitHub releases](https://github.com/yaojianpin/acts/releases) page. Each
archive (`acts-<version>-<os>-<arch>.tar.gz` / `.zip`) contains **both**
binaries — install them with the install scripts:

macOS / Linux (bash):

```bash
curl -fsSL https://raw.githubusercontent.com/yaojianpin/acts/main/install.sh | bash
```

Windows (PowerShell):

```powershell
iwr -useb https://raw.githubusercontent.com/yaojianpin/acts/main/install.ps1 | iex
```

The binaries are installed to `~/.acts/bin` (override with
`ACTS_INSTALL_DIR`); add that directory to your `PATH`. Or download the
archive for your platform from the releases page and unpack it anywhere.

### Option 2 — cargo install

```bash
cargo install acts-server
```

The first start auto-creates the config file (see below), so no setup is
needed after the install.

## Run & first start

```bash
acts-server
```

On the first run acts-server creates its config directory `~/.acts`
(`$HOME/.acts`, `%USERPROFILE%\.acts` on Windows) and writes a default
`acts.toml` there with a working sled database under `~/.acts/data` and logs
under `~/.acts/log`. The server then blocks until it is asked to stop:
Ctrl-C (SIGINT), or SIGTERM on macOS/Linux. It logs the signal, closes the
engine — flushing the store writer and stopping the transport plugins and
their background tasks — and exits. A signal whose handler cannot be
installed is logged and that signal stops being a shutdown trigger; the
server keeps running and every other signal still stops it.

To point the config directory elsewhere, set `ACTS_CONFIG_DIR`.

## Configuration

The effective config is layered, each file deep-merged per key over the
previous one (nested `[tables]` merge field by field, other values replace):

1. `~/.acts/acts.toml` — server defaults, auto-created when missing
2. `./acts.toml` in the working directory (if present)

so a project can run its own server with a small local file:

```toml
# acts.toml — overrides only what it sets
[web]
port = 18082
```

Relative paths in a file are resolved from the working directory; the
auto-created `~/.acts/acts.toml` uses absolute paths into the config dir.

### Storage (`[db]`)

The default store is **sled** (a directory under the config dir). Other
backends are configured in the `[db]` table with a `type` and a
`database_url`; the `ACTS_DATABASE_URL` env var overrides `database_url`:

```toml
[db]
type = "postgres"
database_url = "postgres://user:pass@host:5432/acts"
```

| type     | database_url                          |
| -------- | ------------------------------------- |
| `sled`   | directory path (default)              |
| `sqlite` | sqlite file path                      |
| `postgres` | `postgres://user:pass@host:5432/db` |

```toml
[db]
type = "sqlite"
database_url = "./data/acts.db"   # or set ACTS_DATABASE_URL
```

Every database has **one writer**, and the server takes an exclusive lease on
it before starting an engine:

```toml
[db]
lease = true          # default; the database's exclusive lease
lease_ttl_secs = 30   # a dead holder blocks a restart for at most this long
lease_renew_secs = 10 # at most half the TTL
# lease_owner = "acts-1"   # default "<host>:<pid>"
```

The lease is a row in the database itself (`__acts_lease__`), claimed with an
atomic compare-and-swap and renewed on an interval; every write the engine
makes commits only while this server still holds it. Two servers on one
database therefore cannot both run: the second fails its startup with
`LeaseHeld` naming the holder (and succeeds once the first stops — a graceful
stop hands the lease back, a crash leaves it to expire). An instance whose
renewals fail for longer than the TTL is taken over, and from that moment every
write of it is refused with `LeaseLost` and its engine is stopped, so it can
never overwrite the new holder's rows. The holder's fence rises with every
acquisition — across crashes and restarts — and a write carrying a stale fence
is refused inside the same atomic write that would have committed it.

That matters because the document locks that keep a row and its index entries
consistent are process-local: two servers on one database have no mutual
exclusion of their own, so their concurrent writes to the same row could leave
a query matching a row that no longer holds the value, or missing one that
does. The lease is what makes one server the writer; it is on by default and
needs no configuration.

`lease = false` turns it off and leaves one writer per database to you: give
each server its own database, or coordinate outside the engine. An embedded
engine (`EngineBuilder::set_store`) never takes a lease either — it is the raw
store you passed, so the single-writer rule is yours there too.

### Logging (`[log]`)

The server logs to stdout and to hourly rolling files under `[log].dir`
(`acts.log.<YYYY-MM-DD-HH>`, UTC). `[log].max_files` bounds how many of those
files are kept: the oldest goes at every rotation, and stale files are pruned
once at startup, so a restart also reclaims the space. It defaults to 168
(one week of hourly files); `0` keeps every file, and at least 2 files are
always kept (the current one and the previous).

```toml
[log]
dir = "/var/log/acts"
level = "INFO"     # ACTS_LOG overrides the level at runtime
max_files = 168
```

### Transports

```toml
[grpc]                          # acts-plugin-grpc
host = "127.0.0.1"              # bind address; "0.0.0.0" serves remote callers
port = 10080                    # default 10080
queue_size = 128                # messages that may wait for one subscriber
                                # (default 128); a full queue ends the stream

[web]                           # acts-plugin-web (only when this section exists)
host = "127.0.0.1"              # bind address; "0.0.0.0" serves remote callers
port = 10082                    # default 10082
queue_size = 100                # same for one SSE subscriber (default 100)

[nats]                          # acts-plugin-nats — only connected when
url = "nats://127.0.0.1:4222"   # this section is present
subject = "acts"
max_in_flight = 256             # actions running at once (default 256); past it
                                # a caller is answered `err` instead of started

[[nats.channels]]               # engine events forwarded to NATS
id = "ops"
type = "*"
state = "*"
uses = "*"
```

Plugin registration mirrors the config:
- the gRPC and web plugins always start (default ports 10080 / 10082);
- the NATS plugin is registered only when a `[nats]` section exists, so a
  server without NATS never tries to reach a broker.

`[nats].max_in_flight` bounds the actions running at once; a burst past it is
refused to its callers (`err`) rather than started, so a busy actions subject
cannot turn into unbounded work.

A subscription's queue is its only backlog: a message that does not fit is never
awaited on, and a subscriber that fills its queue has its stream ended instead
of leaving behind a task that waits for room with the message in hand. Its
unacked deliveries of processes that have not settled stay in the store, so the
retry timer re-sends them when the client subscribes again.

### Secure variables (`snap`)

Secure variable values are **not** configured in the server config and are
never stored by the engine. A business system registers a provider through
`snap:add` (the `deploy` grant):

```json
{ "provider": "tenant-a",
  "vars": ["profile", "securets"],
  "timeout_ms": 3000,
  "on_missing": "error",
  "secret": "registration-secret" }
```

The registration (`SnapProvider`) is persisted in the `snap` collection; only
a salted hash of the secret is kept, and the same secret is required to update
or remove it (`snap:rm`). A run reads `$profile` only when its owner context
names the provider (`context.provider`); a cache hit answers directly,
otherwise the engine emits a `type: "req"` message with
`inputs.params = { name, scope, provider, token }` and waits `timeout_ms`.
Task data and the owner context are not secure-variable sources.
The provider subscribes with `uses: "<provider>"`, validates the business
token (it travels in the acts user's `context`, together with the provider),
and answers through `snap:reply` (`{ req_id, data }`). The engine's req gate
admits the request only to a subscriber whose context names the same
provider. A timeout follows `on_missing` (`skip` or `error`). The answer lives
only in the in-memory snap cache for that run (keyed by run, provider and
variable, expiring with the registration's fetch timeout); it is never
written to the task data or the durable aggregate.

## Build & run (development)

```bash
cargo run -p acts-server
```

## Clients

- `acts-cli` — interactive client over gRPC
- `acts-channel` — gRPC client library (`ActsChannel`)
- any HTTP client against the web API (`/api/*`, `/hooks/{event-id}`)
- any NATS client against the actions/event subjects (see
  `plugins/acts-plugin-nats/README.md`)

## Transports

The three plugins share one action set (dispatch lives in
`acts::actions`): model/package/proc/task/message/act/event commands
plus secure-variable operations (`snap:add`, `snap:rm`, `snap:ls`,
`snap:reply`). Over HTTP the endpoints are `/api/snap/add`,
`/api/snap/rm`, `/api/snap/ls` and `/api/snap/reply`.

`ping` is the liveness/credential probe: gRPC `Ping` and HTTP
`GET /api/ping` answer `{ pong, version, timestamp }` (HTTP wraps it in the
standard response envelope) without requiring a grant, while an invalid
credential is still refused. A client that lost the server polls it to detect
the restart, then reconnects and re-subscribes; the server keeps the persisted
subscription rows and resumes their backlog. `GET /health` remains the open,
unauthenticated process probe.

`model:graph` (`POST /api/model/graph` with `{ "id": "<model-id>" }`, or gRPC
`Send { name: "model:graph", data: { "id": … } }`) returns the deployed model's
declared nodes (`ModelGraph { id, name, nodes }`) in declaration order: each
node has the same `GraphNode` shape as `proc:graph` (`nid`, `name`, `kind` of
`workflow`/`branch`/`step`, `uses`, `parent`, `order`, `next`, `params`, `vars`,
`virtual`) with no run state, including container inline acts as virtual
wrappers. A client draws the flow from the model graph and applies run states
and approvers by `nid` as the process/messages arrive.

### Access control

Access control is always on, and it is no longer configured in the file: an
`[acl]` section in `acts.toml` is ignored with a warning, and there is no config
token, no role and no default role. The policy types (and the `AccessControl`
port, `Engine::acl()`, `EngineBuilder::set_acl`) are in the `acts` crate; the
shipped registry is the `acl` feature's `UserAcl`, which this server installs in its
`engine_builder` (`Engine::builder().with_user_acl()`), keeping its rows in
the server's own database. Users live in the store and are managed at runtime
(`acl:setuser` and friends, driven by `acts-cli auth user …`), and every server
starts with the builtin `admin` — unrestricted, with its password from
`ACTS_ADMIN_PASSWORD` or generated and printed to the log once on the first
start of a fresh store.

A caller logs in with `acl:login` (user + password) and receives a session: an
access token (one hour, the `authorization: Bearer …` credential) plus a refresh
token (seven days) that rotates the pair (`acl:refresh`; the old one dies with
the rotation). `acl:logout` revokes it, and the store keeps only the tokens'
sha256 digests. A caller the engine cannot attribute to a user — no token, or
an unknown/expired one — gets nothing: every action is refused as
`unauthenticated`, the model/package catalogue included. Only `acl:login`,
`acl:refresh` and `acl:logout` (their own payload is the credential), the
identity probe `acl:whoami` and the liveness probe `ping` answer without a
session (`ping` needs no grant; an invalid credential is still refused).
`Engine::builder().disable_acl()` is the explicit opt-out: every caller is
unrestricted.

| Transport | Credential |
|-----------|------------|
| gRPC | `authorization: Bearer <token>` metadata, on actions and the `on_message` subscription |
| HTTP | `authorization: Bearer <token>` header; `/health` stays open; `/api/ping` is the API liveness probe (`ping`) |
| NATS | the `token` field of the action JSON body |

Grants are the Redis-ACL shape. `allow`/`deny` hold command patterns over
action names (`model:*`, `proc:start`) and catalog groups — `@read` (the
catalogue and row reads), `@deploy` (`model:deploy`, `pack:publish`,
`snap:add`, `snap:rm`),
`@execute` (`proc:start`, `evt:start`, every `act:*`, `msg:ack`), `@write`
(the removals, `snap:reply`, the user registry, and `sys:status` —
a read, but one that echoes the server's own configuration) and `@all`
(everything, also usable in `deny` to refuse everything) — with `deny`
winning and the default deny: an action nothing claims is `write`. `patterns` are resource-name
(`rn`) patterns over the workflow's declared resource (`orders:eu`): a user may
only deploy and start models whose `rn` it matches, and a model with no `rn`
claims nothing, so only an unrestricted user may run it. Opening a message stream is itself an action (`msg:sub`), and a
subscription's channel is namespaced by the caller's subject, so one caller
cannot take over another's channel.

Every operation is checked — including the ones an embedder performs through
`Engine::executor(&principal)` — and the executor seals the principal's
`ScopePolicy` (workdir root and owner context) into every run it starts. The
owner context's `provider`/`token` are what a secure-variable fetch carries.

`workdir` is a global engine setting (top level in `acts.toml`, `Config::workdir()`)
and a **root**: each run gets its own directory `<workdir>/<pid>` and its
filesystem access is confined to that one. The process id becomes a path segment
(so one that is not a single safe component is refused), acts read the directory
through `Context::workdir()`, and a script reads the same directory as
`$env.WORK_DIR` (`$env` is read-only). The directory is
removed together with the run's rows — once the run finished and every delivery
of its messages settled — so it does not accumulate one directory per historical
process; a run whose row is kept (an errored delivery awaiting a manual retry)
keeps its directory too, and anything a run needs to outlive itself must be
exported, not left in the workdir.

`acts.app.shell` mounts that directory as the root of the script's filesystem:
the script runs in [bashkit](https://github.com/everruns/bashkit), a virtual
bash with no process behind it, where `/` is the run's own directory and the
rest of the host filesystem is not part of the filesystem it was given. A file
the host puts there is readable at the same relative path, and what the script
writes there is the file the host sees. A run with no workdir still runs its
script, on an in-memory filesystem with no host behind it. The package also
adds a script policy of its own: `[shell] allow`/`deny` are globs over the whole
script text (`*` spans `/` and newlines, `deny` wins), and a script the policy
refuses fails the act before anything runs. `shell: bash` is the only accepted
shell.

See the commented template in the generated default config
(`~/.acts/acts.toml`) or the access-control chapter of the book.

## Tests

`cargo test -p acts-server --test nats` boots the same engine the binary
runs (NATS plugin only) and exercises snapshot actions over NATS; it skips
when no broker is reachable (`ACTS_NATS_URL`, default
`nats://127.0.0.1:4222`). CI provides a NATS service container.
