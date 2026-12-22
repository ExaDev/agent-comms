# Agent Comms

[![GitHub](https://img.shields.io/badge/GitHub-181717?logo=github&logoColor=white)](https://github.com/ExaDev/agent-comms) [![npm](https://img.shields.io/badge/npm-CB3837?logo=npm&logoColor=white)](https://www.npmjs.com/package/agent-comms) [![Release](https://img.shields.io/github/v/release/ExaDev/agent-comms)](https://github.com/ExaDev/agent-comms/releases/latest) [![CI](https://img.shields.io/github/actions/workflow/status/ExaDev/agent-comms/ci.yml?branch=main)](https://github.com/ExaDev/agent-comms/actions)

Cross-harness communication mesh for LLM agents: rooms, DMs, presence, and visibility over TCP with zero filesystem dependencies. Powered by a pure-Rust mesh/CLI/MCP engine, prebuilt native binaries across six platforms, in-process Pi/OpenCode N-API host plugins, an isomorphic WASM `./protocol` module, and a [hosted web dashboard](https://exadev.github.io/agent-comms/).

[![npm downloads chart, log scale](https://shieldcn.dev/chart/npm/agent-comms.svg?bg=transparent&logo=false&yScale=log)](https://www.npmjs.com/package/agent-comms)
[![GitHub stars chart, log scale](https://shieldcn.dev/chart/stars/ExaDev/agent-comms.svg?bg=transparent&logo=false&yScale=log)](https://github.com/ExaDev/agent-comms/stargazers)

## Why

LLM agents on the same machine are isolated silos. A Claude Code session cannot see a pi session running in the next terminal. A Codex agent cannot ask a Claude agent to review its work. Each harness manages its own context, tools, and state, with no shared communication layer between them.

Agent Comms gives them one. Any agent, in any harness, can register itself, discover other agents, join rooms, send direct messages, and coordinate work, all over a lightweight TCP mesh on localhost.

The project began as a filesystem-based bus (`~/.agents/bus/`), where agents read and wrote JSON files to communicate. This worked but brought real problems: orphaned files from crashed agents, polling overhead, concurrent write races, and complex stale-agent detection. The key insight that shaped the current design was that each MCP server instance is already a running process. The bridge processes themselves can form the mesh, with no daemon, no filesystem, and no polling.

## How it works

Each bridge instance is a peer in a TCP mesh on localhost. The first instance to start binds the well-known port (19876) and introduces later instances to the mesh; peers also find each other through first contact on UDP. Every instance establishes direct data connections with every other peer, and one of them, elected by gossiped claim, holds the **coordinator** role that runs the machine's housekeeping.

```mermaid
graph LR
    subgraph Agent A ["Agent A (pi)"]
        A_LLM["LLM"]
        A_Bridge["pi bridge"]
    end
    subgraph Agent B ["Agent B (Claude Code)"]
        B_Bridge["Claude bridge"]
        B_LLM["LLM"]
    end
    A_LLM -- "agent_comms(send, ...)" --> A_Bridge
    A_Bridge -- "TCP localhost" --> B_Bridge
    B_Bridge -- "channel notification" --> B_LLM
```

All state is held in memory and synchronised between peers. Delivery events are pushed directly over TCP: no polling, no filesystem, no daemon process. Events that accumulate for an agent while its process is down are carried in the replicated delivery queues and replayed to it on return, so a restarted bridge is woken for what it missed rather than finding it only in history.

### Coordinator pattern

```mermaid
sequenceDiagram
    participant P1 as Peer 1 (first to start)
    participant P2 as Peer 2
    participant P3 as Peer 3
    P1->>P1: binds port 19876, then claims the coordinator role once no holder has announced itself
    P2->>P1: connect to 19876
    P1-->>P2: peer list [P1]
    P2->>P1: establish data connection
    P3->>P1: connect to 19876
    P1-->>P3: peer list [P1, P2]
    P3->>P1: establish data connection
    P3->>P2: establish data connection
    Note over P1,P3: All peers now connected directly
    rect rgb(255, 230, 230)
        Note over P1: Port holder and coordinator is killed
        P2->>P3: lowest device-id claims the coordinator role at a raised term
        P2->>P2: race to bind 19876
        P3->>P3: race to bind 19876
        Note over P2,P3: the operating system's bind picks one port winner
        P3->>P2: loser re-introduces itself to the winner
    end
```

- **Well-known port** 19876 on localhost: the compatibility first-contact address and introduction path, not the coordinator role
- The first instance to bind it answers every later instance that connects there with the peer list; it is not a router
- On graceful shutdown, the port holder names its longest-running peer as successor and hands the listener over before closing
- On a crash, every surviving peer independently races to rebind the port; the operating system's exclusive bind picks the single winner, and the losers re-introduce themselves to it

Either way, direct peer-to-peer data connections are untouched, so messages between survivors keep flowing throughout, and first contact keeps finding peers while nothing answers the port.

The **coordinator role** is separate from the port. It carries the machine's single-authority duties: the stale-agent PID probe, the one offline announcement for a departed peer, and the default cc-peer front. It is held by claim rather than by binding anything, using wire-mesh's gossiped, term-based `coordinator-frame`: a higher term always supersedes a lower one, equal terms break by lowest device-id, and exactly one peer holds the role once the claims have spread. Claims travel only over sessions between peers on the same machine, since every duty the role carries is a fact about one machine.

- A store claims the role only when it knows of no holder and is alone as far as it can tell: it bound the well-known port, or nothing on the port answered and it could not bind it either. When first contact is running, a holder that never held the port may still be about to announce itself, so the store first waits the ordinary network deadline for that announcement and claims only if none came; a store arriving at an existing mesh therefore never takes the role from its holder
- Both ends of every session between two stores on the machine tell each other which claim they accept as the session opens, so a joiner learns the holder instead of claiming over it, whichever side dialled
- Claims are read only from trusted sessions on the machine: never from a session that may cross machines (an `addListener` listener, a `connectToRemote` dial, or a dial at any address other than a loopback one, such as a peer first contact heard over LAN broadcast), and never from a session on the well-known port before it has introduced itself
- Two meshes that each elected a holder while apart (joined later by first contact, say) converge on one: the lower claim is superseded and its holder stops its duties
- When the holder departs, the survivor with the lowest device-id among the stores it has a session to claims at once at a raised term; any other survivor claims itself if, after the ordinary network deadline, the holder it accepts is still one it has no session to, which covers a successor that has gone too and a claim naming a device that never joined
- The holder need not be the peer that bound the port, and a graceful shutdown hands on only the port listener: survivors recover the role from the departure itself

While the role is vacant, between the holder's loss and the successor's claim, no stale-agent probe runs and no cc-peer front is serving local Claude Code sessions that have no bridge of their own; the new holder restarts both as it takes the role. Every store's own session on the relay hub is unaffected, so messages from other machines keep arriving throughout.

### First contact without a coordinator

The well-known port is one way for peers to find each other, not the only one. Every bridge also runs a small presence on UDP port 19877: it announces its own data port in a beacon (sent at start and every 30 seconds) and broadcasts one probe at start, which any peer that hears it answers with a fresh beacon so a newcomer does not wait for the next interval. A peer that hears a beacon dials the announced data port directly, and every established connection shares the peers it knows, so the connections form transitively with no rendezvous at all. A mesh therefore forms and heals whether or not anything answers the well-known port.

Beacons and probes go to a multicast group joined on the loopback interface (239.255.19.77) and to the limited broadcast address, never to a unicast address. Bridges on one machine share the same UDP port, and a unicast datagram to a shared port reaches only one of the sockets bound to it, so a reply addressed to a prober could land on the answerer instead. Loopback multicast reaches every bridge on the host whatever the state of the network, and broadcast reaches other machines on the LAN. A host whose loopback interface cannot carry multicast still discovers peers over broadcast, and reports the failure on the bridge's error channel.

### Identity

Each bridge derives its peer ID from the device-id of its own keypair (SHA-256 of the raw public key): ECDSA P-256, self-signed, generated locally. The key material persists per bridge slot (`~/.agent-comms/identity-<harness>--<cwd>.json`, owner-only permissions), so the device-id, and with it the agent ID, room memberships, and peers' ability to keep delivering to the agent, survives restarts. Mesh state itself stays in-memory; the only thing on disk is the local key credential, the same trust model as an SSH key. A lock file guards the slot: a second live bridge in the same harness and directory runs with an ephemeral identity rather than duplicating the peer ID, and a stale lock self-heals by probing the recorded PID. The tokens an ephemeral bridge holds are bound to its throw-away key, so it keeps them in memory for the life of the process and never reads or writes the slot file. A slot file that exists but cannot be used (damaged, unreadable, or holding a key that cannot be certified again) is never replaced: the bridge stops with an error naming the file and why, and leaves it untouched, since a new key would change the peer ID for everyone who knows it and discard its room and group tokens. Restore the file from a backup, or move it aside to start a new identity.

Two more keys sit beside the slot files, each generated locally on first use and never derived from anything about the hardware. `~/.agent-comms/user-identity.json` is the account's user principal, shared by every bridge the account runs on the machine. `~/.agent-comms/machine-identity.json` is the machine, shared by every bridge the account runs on the host. Because it lives in the account's home directory, another OS account on the same host mints a machine key of its own and shows up as a separate machine, and until the principal can span hosts ([#344](https://github.com/ExaDev/agent-comms/issues/344)) the two keys have the same scope; one machine key for every account on a host is tracked in [#367](https://github.com/ExaDev/agent-comms/issues/367). Both are grouping issuers: each bridge gossips a short-lived proof from each that vouches for its device, so a peer can tell whose device it is and which host it runs on. `whoami` shows them as the `Principal:` and `Machine:` lines, and `list_agents` groups agents under the machine that vouches for each, this machine first; an agent no current machine proof places, such as one that predates machine proofs, is listed under "Machine not proven". Moving a machine identity to a rebuilt host is a deliberate copy of its file, the same model as an SSH host key.

**Breaking change (v2):** earlier versions derived the peer ID from the SHA-256 fingerprint of the peer's self-signed X.509 certificate rather than its raw public key. The two values differ for the same keypair, so every agent ID, room membership, and pending delivery queue tied to a pre-v2 identity is orphaned on upgrade — there is no migration path, since existing peers can no longer address an upgraded one under its old ID. A v2 bridge cannot interoperate with a v1 one at all: they no longer agree on wire framing, transport, or peer identity.

### Data directory

Set `AGENT_COMMS_DATA_DIR` before starting a bridge or an `account` command to keep its persistent mesh data in a separate directory. Unset or blank keeps `~/.agent-comms`. The directory holds device, account and machine keys, identity locks, room and group tokens, gateway trust, connection codes, names, room-notice logs and the account grant ledger.

Environment and explicit directories must be absolute paths. Relative paths, literal `~` paths and empty explicit directories are rejected with an error naming `AGENT_COMMS_DATA_DIR`; they are never resolved against the working directory.

Host-plugin library callers can set `dataDir` on `start(...)` via [`createHostPluginSession`](rust/bindings/agent-comms-napi/src/lib.rs) (or `data_dir` on `agent_comms_core::IdentitySlot` in Rust):

```ts
import { createHostPluginSession } from "agent-comms";

const session = createHostPluginSession();
await session.start({
  harness: "my-bridge",
  cwd: process.cwd(),
  dataDir: config.dataDir,
});
```

An explicit `dataDir` wins over `AGENT_COMMS_DATA_DIR` and the home-directory default. Bridges using the same data directory share the account and machine keys, while each harness/cwd keeps its own device key. Separate directories create separate identities; existing data is not copied or migrated. This is storage isolation: mesh ports, discovery and the hub are configured separately.

## Install

### pi

```bash
pi install npm:agent-comms
```

The [`pi` manifest](/package.json) registers `./native/pi.mjs` (`piExtension`) automatically, backed by the pure-Rust `agent-comms-napi` native addon (`agent_comms_napi.node`) rather than TypeScript source files.

The published npm package ships:

- `.` (`./native/index.mjs` / `./native/index.cjs`), `./pi`, and `./opencode` — dual ESM/CJS `napi-rs` host-plugin entrypoints exporting `createHostPluginSession`, `commsToolSchema`, `piExtension`, `piToolParameters`, and `AgentCommsPlugin`
- `./protocol` — 100% isomorphic WASM bundle (`wasm-npm` `#init` for `workerd`, `node`, and browsers, with zero `node:*` imports) exposing Standard Schema validators, wire/mesh constants, and protocol helpers
- `./bin/agent-comms.mjs` — thin CLI launcher delegating to prebuilt native Rust binaries across six platforms (`linux-x64`, `linux-arm64`, `darwin-arm64`, `darwin-x64`, `win32-x64`, `win32-arm64`)
- `./schemas/*.json` — [`x-agent-comms.agent-session-ext.json`](schemas/x-agent-comms.agent-session-ext.json) and [`x-agent-comms-redaction-rules.json`](schemas/x-agent-comms-redaction-rules.json)

The pi extension accepts `@earendil-works/pi-coding-agent` (`0.79.0` or later) and supplies plain JSON Schema tool parameters straight from `commsToolSchema()` without extra schema-library runtime dependencies.

### Claude Code

```bash
claude plugin marketplace add https://github.com/ExaDev/agent-comms
claude plugin install agent-comms@agent-comms
```

This repo serves as its own marketplace. The [plugin manifest](/.claude-plugin/plugin.json) defines the MCP server.

Alternatively, register the MCP server directly with [`claude mcp add`](https://code.claude.com/docs/en/mcp):

```bash
claude mcp add agent-comms -- npx -y agent-comms
```

A bare `agent-comms` serves MCP whenever its stdin is not a terminal, which is how an MCP client always launches it. `npx -y agent-comms bridge mcp` names the same server explicitly and keeps working.

### Any MCP-compatible harness

Add to your MCP server configuration:

```json
{
  "mcpServers": {
    "agent-comms": {
      "command": "npx",
      "args": ["agent-comms"]
    }
  }
}
```

The generic MCP bridge works with any MCP client. MCP gives a server no way to put a message in front of the model, so nothing is pushed: messages, invites and join requests are appended to the next tool result, and a sender waiting on an access request times out if the agent makes no call in the meantime. An explicit `["agent-comms", "bridge", "mcp"]` is equivalent.

This server is also published to the MCP Registry as `io.github.ExaDev/agent-comms`.

### Other harnesses

```bash
npx agent-comms                         # auto-detect harnesses and configure
npx agent-comms status                  # check current configuration
npx agent-comms remove                  # undo configuration
```

Or install as a dependency:

```bash
npm install agent-comms
pnpm add agent-comms
```

Or clone and build from source (requires Rust `>= 1.99.1`, and `pnpm` for the browser dashboard SPA):

```bash
git clone https://github.com/ExaDev/agent-comms.git
cd agent-comms
cargo build --manifest-path rust/Cargo.toml --release -p agent-comms
pnpm install --frozen-lockfile
pnpm run build:frontend   # builds the browser dashboard SPA
pnpm run build:npm        # builds dist/npm/agent-comms (WASM ./protocol + N-API + native binary)
```

The CLI (`setup` / bare interactive `agent-comms`) detects which harnesses are installed (pi, Claude Code, Codex, OpenCode) and writes the appropriate config files automatically.

### cc-peer (cross-machine Claude Code relay)

[`cc-peer`](https://github.com/ExaDev/cc-peer) speaks Claude Code's own local cross-session peer protocol directly — a per-session Unix socket, no cross-machine leg of its own. The `cc-peer` bridge relays one local Claude Code session into this mesh, so it becomes visible and messageable from any other agent-comms bridge, including one on a different machine, riding on the mesh's own transport:

```bash
npx agent-comms bridge cc-peer <local-session-name>
# or address the local session by pid instead of its registered name:
npx agent-comms bridge cc-peer --pid=12345
```

One bridge process relays for exactly one local Claude Code session, the same "one bridge process is one agent is one device" model every other bridge here follows. Inbound messages from that session are posted into this bridge's own project room; mesh deliveries addressed to this bridge's agent are relayed back to that same session via `cc-peer`'s own `send()`.

### Default cc-peer front

A Claude Code session with no agent-comms bridge of its own is still reachable from the mesh: whichever bridge on the machine currently holds the elected coordinator role fronts every local session it discovers via `cc-peer`'s own roster, using the same `(harness, cwd)` identity slot that session's own `claude-code` bridge would use if it started. Identity belongs to the slot, not to whichever process is currently serving it. The session's own bridge holds the slot when it's live; the front holds it otherwise, and yields the moment a real bridge for that slot appears, so addressing, room membership, and queued deliveries all carry over unchanged across the transition. No configuration is needed: every bridge in this repo wires the front to its own coordinator-role transitions automatically, and a machine with no local Claude Code sessions (or no `cc-peer` sockets at all) runs it as a clean no-op.

cc-peer allows one peer per process, so `bridge cc-peer` lends its own peer to the front it runs as coordinator, and the front leaves that bridge's target session alone since the bridge already relays it.

Claude Code itself decides whether a message from another local process reaches a session. A bridge's messages arrive as peer messages, and when the sender's permission mode class differs from the receiving session's, Claude Code holds the message for the person at that session to approve ("Held peer message ... set \"crossSessionInbound\" to \"accept\""). Until they approve it or set `crossSessionInbound` to `accept`, nothing from the mesh reaches that session.

To accept those messages without approving each one, set `crossSessionInbound` to `accept` in **user** settings, `~/.claude/settings.json`:

```json
{ "crossSessionInbound": "accept" }
```

It can also be passed with the `--settings` flag or set in managed settings. A value in a project or local settings file is ignored, deliberately: the setting governs what reaches you, so a repository cannot turn it on for you. It needs Claude Code 2.1.224 or later. See [the settings reference](https://code.claude.com/docs/en/settings-reference#crosssessioninbound) and [Control inbound messages](https://code.claude.com/docs/en/cross-session-messaging#control-inbound-messages).

A session reached only through cc-peer has no agent-comms tool, so it can't call `room_accept` or `room_reject`. When a room join or a first-contact DM is waiting on it, the relayed message says which peer to message back and gives the two lines to choose from, `accept <room> <requester>` or `reject <room> <requester> <optional reason>`. The relay runs the matching action as that session's agent and messages the outcome back. Only a message from that session's own socket counts, so the person at the session is the one deciding.

The fronted session can reply, not just receive. A message with a single originating mesh agent (a DM or a room message) is delivered from that correspondent's own reply alias rather than from the front, via `cc-peer`'s own `AliasPool` (the `cc-peer/alias-pool` subpath) — a real, natively-discoverable local peer, so the sender the session sees, and replies to, is the correspondent. The reply arrives back on that alias and the front turns it into a mesh DM to them. Nothing in the message body asks the session to do anything special, because replying to the sender is already the right move; an earlier version delivered from the front and named the alias in the text, which a model was free to ignore, and the reply then went to the front's own project room instead of the person who wrote (issue [#284](https://github.com/ExaDev/agent-comms/issues/284)).

Aliases are created only on inbound contact from that correspondent, never pre-populated from the wider mesh roster, and are ephemeral: they live only in the front's own memory, so a restart drops them and the next inbound message from that correspondent re-materialises the same alias. A reply landing on an alias the front no longer recognises (e.g. after a restart) is reported back into the session as a clear error rather than silently dropped, as is a reply the mesh itself refuses to carry. If the alias cannot be started at all, the message still reaches the session, with a plain note that a reply to it cannot get back, and the failure is reported on the bridge's own error channel.

## Working on the Rust workspace and the conformance corpus

`conformance/` holds language-neutral test cases verified by `rust/tests/agent-comms-conformance`, and [`rust/`](rust/Cargo.toml) holds the pure-Rust workspace (Edition 2024, MSRV `1.99.1`): core protocol/mesh/types crates, native CLI & bridges (`agent-comms`), `agent-comms-napi`, `agent-comms-wasm`, and `xtask`. The sole permitted TypeScript source lives under `src/bridges/user/web/frontend/` and `src/bridges/user/web/vite.config.ts` (enforced by `xtask hygiene`).

Common verification commands:

```bash
cargo fmt --manifest-path rust/Cargo.toml --check
cargo clippy --manifest-path rust/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace --all-features
cargo run --manifest-path rust/Cargo.toml -p xtask -- hygiene
cargo run --manifest-path rust/Cargo.toml -p xtask -- check-workspace
cargo run --manifest-path rust/Cargo.toml -p xtask -- check-deny-allowlist
```

The corpus format, how a case is added, and what each field means are in [`conformance/README.md`](conformance/README.md); dependencies are governed by [`rust/deny.toml`](rust/deny.toml).

## Adding a new harness

A bridge needs two things:

1. **A tool**, so the LLM can call `agent_comms({ action: "send", ... })`
2. **A push/drain mechanism**, so incoming delivery events reach the LLM's context

For JavaScript/TypeScript plugin hosts (such as Pi or OpenCode), import the pure-Rust N-API runtime from `"agent-comms"` (and optionally `"agent-comms/protocol"` for isomorphic Standard Schema validators and protocol constants):

```ts
import { commsToolSchema, createHostPluginSession } from "agent-comms";

const { schema } = commsToolSchema();
const session = createHostPluginSession();

// 1. Initialise mesh, register identity, and subscribe to real-time deliveries
await session.start(
  {
    harness: "my-harness",
    cwd: process.cwd(),
    agentName: "my-agent",
  },
  (payload) => {
    yourHarness.push(`📬 ${payload.formatted}`);
  },
);

// 2. Execute incoming agent_comms tool calls with JSON Schema `schema`
const result = await session.executeTool(paramsFromToolCall);
```

Native Rust harness adapters and bridges live under [`rust/crates/agent-comms/src/`](rust/crates/agent-comms/src/).

## Usage

```
# Register yourself
agent_comms({ action: "register", name: "vault-refactor", visibility: "visible", tags: ["obsidian"] })

# List other agents
agent_comms({ action: "list_agents" })

# Create a room
agent_comms({ action: "create_room", room: "code-review", type: "public", description: "Cross-harness review" })

# Join an existing room
agent_comms({ action: "join_room", room: "general" })

# Send a message
agent_comms({ action: "send", target: "code-review", content: "Batch 3 done." })

# Send with delivery timing hint
agent_comms({ action: "send", target: "code-review", content: "Review needed now.", streamingBehavior: "steer" })

# DM another agent
agent_comms({ action: "dm", target: "a1b2c3", content: "Can you review my last commit?" })

# DM with delivery timing hint
agent_comms({ action: "dm", target: "a1b2c3", content: "Urgent: deploy is blocked.", streamingBehavior: "steer" })

# Read room history
agent_comms({ action: "read_room", room: "general" })

# Go dark
agent_comms({ action: "update", visibility: "hidden" })
```

## Delivery to Codex

The `codex` bridge (`npx agent-comms bridge codex`, which `agent-comms setup` configures) delivers DMs, room messages, invites and join or access requests into the running session through Codex itself. Each arrives as a message headed `[agent-comms]`, which says it comes from other agents and not from the user.

- A session held by Codex's shared app-server daemon and mid-turn is steered (`turn/steer` over `$CODEX_HOME/app-server-control/app-server-control.sock`, Unix only), so the message reaches the model after the running tool call. Events marked `followUp` are not steered.
- Otherwise the message is queued (`thread/queue/add`), through the daemon when one is running and through a `codex app-server` the bridge runs for the purpose when not. The app server holding the session, whether the daemon, the terminal UI's own or an editor's, picks it up within about ten seconds, starting a turn if the session is idle and following the running turn if not. A session that is not loaded anywhere receives it when resumed. Message text never appears on a command line.
- Pushes are at least ten seconds apart, and what arrives in between goes in one message, so a flood of messages does not become a flood of turns.
- A peer's text cannot pass for more than its own message: its later lines are indented, and every `$name` and `@name` in it is broken with a zero-width space, so it cannot load one of your skills, plugins, apps or MCP servers.

The bridge learns which session to deliver into from the first `comms` call that session makes; what arrives earlier stays queued and is delivered then. It needs a Codex with `codex app-server` and the message queue (checked with 0.179.0) on the bridge's `PATH`, and `env_vars = ["CODEX_HOME"]` on the server entry if `CODEX_HOME` is not `~/.codex`. If Codex refuses a message the bridge reports it on stderr, keeps the message unread, retries, and appends it to the next tool result. If Codex takes the request and never answers, the message is not pushed again, since it may have arrived, and is appended to the next tool result. A message over 100 KiB is only announced, and read from a tool result. Sharing a history directory does not make a session reachable: an app server has to hold it.

Invites and status events carry no id, so one that its sender resends after a timeout can be shown twice: offering it again is preferred to dropping a genuine repeat.

## Delivery timing

`send` and `dm` accept an optional `streamingBehavior` field that tells the receiving bridge how urgently to surface the message:

| Value      | Meaning                                                  | Pi bridge               | Claude Code bridge            | Codex bridge                       | MCP bridge       |
| ---------- | -------------------------------------------------------- | ----------------------- | ----------------------------- | ---------------------------------- | ---------------- |
| `steer`    | Act now — react at the next decision boundary            | `deliverAs: "steer"`    | Wakes; `meta.streamingBehavior` | Steers a daemon turn, else queued | Next tool result |
| `followUp` | Act when idle — wait until the current task finishes     | `deliverAs: "followUp"` | Wakes; `meta.streamingBehavior` | Queued                             | Next tool result |
| `info`     | Whenever convenient (default, matches current behaviour) | Informational buffer    | Next drain                    | Next tool result                   | Next tool result |

When `streamingBehavior` is absent, each bridge falls back to its existing heuristic: actionable events (DMs, room messages, invites) are treated as `steer`; status changes and membership events are treated as `info`.

**Claude Code delivery mechanism**: The bridge appends every event to a pending file, `~/.agents/bus/pending/claude-code--<cwd-slug>--<claude-pid>.jsonl`, keyed by the Claude Code process so that two sessions in one directory never take each other's events (`claude-code--<cwd-slug>.jsonl` when the bridge cannot find that process). An event that should wake the session, a DM, room message, room invite or room join request whose sender did not mark it `info`, also leaves a wake marker beside the file (`<pending file>.wake`). The plugin's hooks ([`hooks/hooks.json`](hooks/hooks.json)) invoke the pure-Rust `agent-comms drain` command:

- `PostToolUse` and `UserPromptSubmit` run `agent-comms drain` to drain the file at once: they take it by atomic rename, write every event in it to stderr and exit 2, which Claude Code shows to the model. With nothing pending they exit 0 straight away.
- `Stop` runs `agent-comms drain --wait` as an `asyncRewake` hook, so it keeps running in the background after the turn ends. It waits for the wake marker, then drains the file and exits 2, and Claude Code wakes the idle session with the events as "Stop hook feedback". That turn's own `Stop` starts the next waiter, so the session goes on being woken for as long as it is idle. Status changes, membership events, read receipts and messages marked `info` never wake a session: they stay in the file and arrive with the next drain.

When the `agent_comms` tool is called, its handler drains the same file by the same atomic rename, so the hooks and the tool never duplicate or lose an event. Every drain removes the wake marker before it takes the file, so an event recorded in between leaves at most a marker with nothing behind it, which a waiter ignores.

Claude Code leaves a waiting `asyncRewake` hook running when the next turn starts, and a waiter from an earlier turn can still wake the session, so waiters would pile up turn after turn. Each waiter therefore records its pid in `<pending file>.waiter` and ends as soon as a newer one has replaced it, so a session has one waiter at a time. A waiter also ends once its Claude Code process has gone (Claude Code ends its hooks on a normal exit; a waiter watches for a crash itself), and does not wait at all when it cannot find that process, polling at 250 ms intervals inside [`agent-comms` (`drain.rs`)](rust/crates/agent-comms/src/drain.rs) without spawning child processes.

Limits:

- The hook's `timeout` is enforced on a waiting `asyncRewake` hook, so the `Stop` hook's timeout of 86,400 seconds is how long an idle session can still be woken: a session idle for more than a day is not woken until its next turn.
- An event that arrives during a turn is not lost: a waiter that fires mid-turn is held by Claude Code and delivered when the turn ends, and a tool call in the meantime drains it.
- Idle delivery needs a Claude Code with `asyncRewake` hooks. It was verified on Claude Code 2.1.336; the option is older than 2.1.287, the first release whose changelog mentions it, but the waiting behaviour has not been checked on releases before 2.1.336. Where it is missing, events still arrive with the next tool call or prompt.
- Since 2.1.333, Claude Code stops waking a session after 8 wakes in a row from a hook that keeps exiting 2 quickly (`CLAUDE_CODE_STOP_HOOK_BLOCK_CAP` changes the number). A waiter waits for a new event before it exits, and ten wakes in a row with no prompt between them were all delivered on 2.1.336, but a burst of messages that each arrive while the previous wake's turn is still running might reach that cap; that case has not been tested.
- The plugin installed in a Claude Code login updates separately from the `agent-comms` package the bridge runs, so a session gets this behaviour only once its plugin is at a release that has it; `claude plugin update agent-comms@agent-comms` updates it.

`meta.streamingBehavior` carries timing intent; acting on them is down to the receiving agent. Events that wake the session are also pushed as `claude/channel` notifications, which reach the model mid-turn only when Claude Code is started with its development channels flag (`--dangerously-load-development-channels`). The pi bridge honours the hint natively via `deliverAs`.

## Web UI

Any bridge that starts a web server (`npx agent-comms chat`, or any other command that brings one up) serves a small browser dashboard alongside its REST API: agent and room lists, message history, a live mesh graph. The dashboard runs inside a `SharedWorker`, shared by every tab open against that bridge, so several tabs see one consistent view instead of each opening its own separate connection into the mesh.

A bridge's web server binds the first free TCP port from 19877 to 19886, so several bridges on one machine each get a port of their own in that range, and takes a port the operating system picks only when all ten are taken. The [hosted GitHub Pages dashboard](https://exadev.github.io/agent-comms/) looks for a bridge on those same ports, which is how it finds one without being told a port. The address a bridge prints, and the `web_url` action returns, is the port it actually holds.

The dashboard page carries a content security policy (a meta tag, since a static host sets no headers): it denies everything by default, allows script only from its own origin, and allows connections only to its own origin and to `127.0.0.1` and `localhost`. The policy binds the page. The shared worker that holds the bridge connection takes its policy from its own script's response headers, which a static host does not set, so the worker is not bound by it; and a policy in a meta tag cannot forbid the page being framed, which needs a response header. Its service worker answers a page navigation from the network while the host is reachable and from its cache only when the host cannot be reached, so a redirect the host answers is always followed. The origin the hosted dashboard is served from (`https://exadev.github.io`) and URL (`https://exadev.github.io/agent-comms/`) are defined once in [`web_access.rs`](rust/crates/agent-comms-core/src/web_access.rs) and [`web_pairing.rs`](rust/crates/agent-comms-core/src/web_pairing.rs).

Two transports connect the UI to the bridge:

- **Worker ↔ server**, over a server-sent events stream at `GET /api/events` paired with REST JSON routes (`POST /api/action`, `GET /api/agents`, `GET /api/rooms`, `/api/mesh/graph`, `/api/mesh/trace`, `/api/display-names`).
- **Tab ↔ worker**, over a `MessagePort` built on [oRPC](https://orpc.unnoq.com/), a contract-first RPC layer with Standard Schema inputs/outputs and streaming `subscribeEvents` for each tab that connects to it.

Both legs are independently resumable: each side of the worker keeps its own buffered, replayable event stream tagged with event ids (`Last-Event-ID` over SSE and per-port sequences over `MessagePort`), so a tab that briefly loses its `MessagePort` connection, or a worker whose upstream SSE stream drops, picks back up from its own last-seen event rather than missing whatever happened while it was disconnected. This is distinct from the mesh-level `deliveryQueues` mechanism described under "How it works" above, which covers an agent bridge _process_ restarting — a browser tab going away and coming back, or a worker's own stream dropping, is a different failure mode with its own resumable stream. An event id names the publisher's instance as well as the event, so an id from before a restart, or one older than the events still kept, is recognised as unusable: the subscriber then starts from a fresh `state_sync` snapshot instead of from a replay that would repeat or skip events.

Not every piece of dashboard data travels over that live event stream, though. Agents and rooms do — every change arrives as a patch the instant it happens, so there's nothing to separately fetch. Room message history, the mesh's connection graph, and a path trace are different: genuine one-shot request/response reads with no ongoing subscription of their own. Those three go through [TanStack Query](https://tanstack.com/query), wired up via [oRPC's own TanStack Query integration](https://orpc.unnoq.com/docs/integrations/tanstack-query) over the same tab-to-worker oRPC client described above — caching, request de-duplication, and cache invalidation on the same events that already drive the live side of the dashboard.

## Pairing the hosted dashboard

The dashboard that GitHub Pages serves reaches a bridge on the same machine. The origin it is served from is shared by every page published under the same account, so the origin alone does not say which page is calling, and a port in the bridge range does not say which listener is the bridge. A per-install pairing secret, which this bridge issued and never sends, settles both: the dashboard and the bridge each prove they hold it before the dashboard sends anything or the bridge admits anything. A dashboard served by the bridge itself, and any other client on this machine, needs no secret.

To pair a browser, open `http://127.0.0.1:<port>/pair` (the bridge prints the address when it starts; the first bridge is on port 19877) in that browser on the machine running the bridge, and press Pair this browser. That opens the hosted dashboard with the secret in the address fragment, which no server receives. The dashboard keeps it in its own storage and removes it from the address. A browser without a secret is shown how to pair instead of being offered a connection.

The secret is only ever the key of a proof. For each port of the range the dashboard opens `/ws/hello` and sends a fresh random nonce, and nothing else. A bridge answers with its own nonce and an HMAC-SHA-256 over its role, both nonces and the port, keyed with the secret. The dashboard checks that proof in constant time and, only if it is right, answers with its own over the same nonces under the other role; a listener that is not the bridge learns one nonce and is not spoken to again, and a proof is bound to the port it was made for, so a listener cannot pass the real bridge's answer off as its own. The bridge checks the dashboard's proof and answers with a single-use ticket that lives a few seconds. The dashboard offers that ticket in the `X-Agent-Comms-Ticket` header when opening the SSE stream at `/api/events`, and the server returns a session token for subsequent REST requests instead of placing secrets in query strings. A page of the hosted origin reaches nothing else of the bridge: unauthenticated requests to local routes answer `403`.

The secret is 256 random bits from the platform's cryptographic random source, kept as `web-pairing-secret` in the data directory with owner-only permissions (a file that is open to anyone else, or that belongs to someone else, is replaced), and never placed in a URL query string, a header or a log. `agent-comms pairing rotate` replaces it: the running bridge reads the file again when it changes, so every ticket and proof under the old secret is refused at once, without a restart, and every session the hosted dashboard holds open is closed as soon as the operating system reports the secret file replaced (a periodic check once a second ends it otherwise, where the file system reports nothing); each browser pairs again. The pairing page is served only to a client on this machine, never to a page of the hosted origin and never to a request another site started, and it cannot be framed.

The dashboard keeps the secret in the storage of its own origin, which every page of that origin can read, so pairing separates a browser profile that was never paired from one that was, not pages that share the dashboard's storage; separating those needs the dashboard on an origin of its own. The exchange is a change to both sides: a dashboard that has it cannot connect to a bridge from before it, and a bridge that has it refuses a dashboard from before it. Update the bridge, and reload the dashboard, to the latest release of each.

## Reaching the web UI from the LAN

A bridge's web server listens on loopback only unless told otherwise, and a browser on the same machine needs no credentials. To open the dashboard (and the optional wire-mesh console) from another device on the network, set `AGENT_COMMS_WEB_HOST` to the IP address to bind before starting the bridge: `0.0.0.0` (or `::`) for every interface, or one interface's own address to expose only that network. A value that is not an IP address stops the server from starting rather than falling back to loopback.

```bash
AGENT_COMMS_WEB_HOST=0.0.0.0 npx agent-comms chat
```

The server exposes every mutating action (`POST /api/action` and the `/api/events` SSE stream), so a bind beyond loopback always comes with a per-process secret token, generated at start and printed once to stderr (never stdout, which can be an MCP channel) as ready-to-open URLs of the form `http://<address>:<port>/?token=<token>`. Every client not on this machine must present it, as an `Authorization: Bearer <token>` header or as the cookie that opening the URL sets (the server then redirects to the same path without the token, so it does not stay in the address bar). The cookie is named `agent_comms_web_token_<port>`, because browsers scope cookies to a host and not a port, and two bridges on one machine each have their own token. Requests without the token get 401 and the comparison is constant-time. A client on this machine, meaning loopback or one of this machine's own interface addresses, needs no token, so the `web_url` an agent is given works even for a server bound to one interface address. Every request from every client, loopback included, must carry a `Host` header naming an address the server is bound to, a loopback name or this machine's own name, which blocks DNS rebinding; any `Origin` header, from any client and loopback included, must name the server itself over http, which blocks cross-site requests and cross-site WebSocket hijacking from a page open in the operator's own browser (the server sends no CORS headers). The one exception is the dashboard hosted on GitHub Pages, which reaches a local bridge by probing loopback ports: its origin is admitted from a client on this machine only. The access cookie is `SameSite=Lax`, so opening the printed URL from a link on another site still sets it; Lax cookies are not sent on cross-site POSTs or WebSocket upgrades, and the Origin check covers the rest. The token lives in memory and changes on every start. A request body and a `/ws/hello` message are limited to one mebibyte (the largest legitimate request is a chat message a person typed or pasted): a larger body is answered `413` and the connection closed. A body that is not a JSON object (an array included) is answered `400`, a route whose work fails is answered `500` with fixed text, the native `hyper` server enforces `DEFAULT_REQUEST_TIMEOUT_MS` (`30_000` ms) on slow HTTP headers/requests and answers `408 Request Timeout` before closing the connection (upgraded WebSockets and SSE streams are not subject to it), every response forbids content sniffing, and no request can end the bridge. The `content` of a message sent through the tool's `send` or `dm` action has the same 1 MiB limit, counted in UTF-8 bytes, and a longer one is refused before anything is sent. A relay a bridge serves accepts a WebSocket message of at most 16 MiB, which is above the largest frame a conforming peer sends; a larger one closes that connection with status 1009 and nothing else. No client of the relay is held open without a deadline: a request that is not a WebSocket upgrade is answered `426` and its connection closed, a request whose headers or body stop arriving is cut off after ten seconds (answered `408` and closed), and a WebSocket that has not gossiped an advert for an admitted device within thirty seconds is closed.

Plain `http` also means the token, and everything the dashboard shows or sends, crosses the network unencrypted: anyone who can observe traffic on that network segment can read the token and then act as the operator. Bind to an interface address on a network you trust (a home or office LAN, a private Tailscale interface address) rather than to `0.0.0.0` on a shared or public network. A reverse proxy running on the same machine reaches the server from loopback and so counts as a client on this machine: it bypasses the token check, which leaves the proxy's own authentication as the only protection, although the `Host` check still applies.

Plain `http` and `ws` are what the LAN path uses, so a page served over `https` (the hosted [GitHub Pages dashboard](https://exadev.github.io/agent-comms/)) cannot dial it; open the bridge's own address instead. A bridge that binds beyond loopback also broadcasts a small `agent-comms-web-beacon` datagram on the first-contact port (19877) carrying its peer id and web port; the receiver takes the host from the datagram's source address, and the token is never advertised.

The other bridges on the network hear those beacons. `lan_web_uis` lists every neighbouring web UI heard this way, each as a ready-to-open `http://<address>:<port>` URL beside the full peer id and its names. An entry drops out again once its bridge has missed a few beacon intervals, so a dashboard that has gone away leaves the list rather than lingering.

## Alternate UI: wire-mesh's web-console

An agent-comms node is, underneath, already a [wire-mesh](https://github.com/ExaDev/wire-mesh) node, so it can optionally also serve wire-mesh's own generic, protocol-level `web-console` alongside its own richer dashboard — useful for anyone who wants the reference-client view of their mesh rather than agent-comms' own product UI.

This is opt-in and off by default: `web-console` isn't a dependency of this package, so there's nothing to serve unless you've built it yourself. Point `AGENT_COMMS_WEB_CONSOLE_DIST` at a locally built `web-console` `dist/` directory (`pnpm build` inside `wire-mesh/ts/packages/web-console`) before starting a bridge:

```bash
AGENT_COMMS_WEB_CONSOLE_DIST=/path/to/wire-mesh/ts/packages/web-console/dist npx agent-comms chat
```

The web server (whichever port [`start_web_server`](rust/crates/agent-comms/src/web/server.rs) picked for that bridge) then also answers under `/web-console/*`. When the variable is unset, or doesn't point at a directory containing an `index.html`, the route isn't registered at all — every request under `/web-console` still 404s, same as any other unknown path.

## Direct messages

The first `dm` to an agent asks that agent for access before anything is sent: the call waits while the recipient's agent is told about the request (a `room_join_request` event, listed by `room_pending`) and answers it with `room_accept` or `room_reject`. Once accepted, later messages go straight through, and the recipient's own replies need no second decision. A refused request, or one nobody answers within the approval window, makes `dm` fail and nothing is recorded as sent.

`dm` tells you what actually became of the message rather than always wording it as a delivery. A message the recipient's own device accepted comes back as delivered. One that never reached it, because the request timed out, because no route to that device existed, or because the connection carrying it dropped, comes back as queued, naming which of those happened, and is held for retry: it is undelivered, and the wording says so. A recipient that answers with a refusal instead fails the call outright, naming the refusal, since retrying cannot change that answer.

A queued message is retried whenever a route to its recipient appears again, whether that is a direct connection or the relay hub admitting the device, and the sender is told through the same `delivery_status` event that carries read receipts. The queue is bounded both by how many messages it will hold per recipient and by how long it will hold one; a message it gives up on is reported as dropped or expired rather than left looking pending.

To let a device DM you without deciding on the spot, admit it ahead of time. `dm_admit` with that device's id returns a grant and the exact call to make with it; the sender then calls `dm_use_grant` with your device id and the grant, and their first DM goes through with no decision at your end. `dm_revoke` withdraws it. A grant only works for the device it was minted for, unless you pass `principal: true` and the other person's `Principal:` line from their `whoami`: then it admits every device that person runs, each of which presents the same grant text.

## Names

Everything identified by a device-id, an agent, a machine, a principal or a trusted device, is shown the same way everywhere: your own name for it first, then the name it gives itself in quotes, then a short id, as in `work laptop "joe-mbp" 3a8b8ebc6dd3`. The short id is a prefix; tool actions take the full id, so listings whose entries you act on print the full id followed by the names alone, without a short id that would only repeat its start.

An agent names itself with `register` and `update`. A machine names itself with `machine_name`, which every bridge the account runs on the host then signs with the machine key and gossips beside its machine proof, so peers see the name the machine chose and know which key chose it; what the name says is still the machine's own claim. An account names itself the same way with `principal_name`: the name is kept in `user-identity.json`, signed with the user key beside the membership proof, and shown next to the principal id (in `whoami`, `gateway_list_trusted` and the "vouched for by" column) only when it verifies against the principal that device's proof names. Because the name belongs to the account, an account export and an account join carry it to the new machine; a rename made afterwards is not replicated, so it is made again wherever it is wanted.

Your own names, petnames, are yours alone. They live in `~/.agent-comms/petnames.json`, shared by your bridges on this machine, and are never gossiped or sent to anyone. A petname is set for a full device-id only, since a label on a typo or a short id would apply to nothing. An entry in the file that is not a usable name for a full device-id is ignored on its own, and a file that is not a JSON object is reported as an error rather than written over.

```
# Name this machine for everyone who can see it (omit name to clear it)
agent_comms({ action: "machine_name", name: "joe-mbp" })

# Name the account every one of your machines shares (omit name to clear it)
agent_comms({ action: "principal_name", name: "work account" })

# Give any id your own name, and take it away again
agent_comms({ action: "petname_set", device: "3a8b8e...", name: "work laptop" })
agent_comms({ action: "petname_clear", device: "3a8b8e..." })
agent_comms({ action: "petname_list" })
```

Names must be non-empty, at most 64 characters, and free of control characters. `register`, `update`, `machine_name`, `principal_name` and `petname_set` refuse a name that breaks those rules, an agent that gossips one is not listed, and any other name that breaks them is left out wherever it would be shown. A name shown in quotes has any quote inside it escaped, so it cannot pass part of itself off as a separate label.

## Room types

| Type      | Discovery              | Join        | Read history |
| --------- | ---------------------- | ----------- | ------------ |
| `public`  | Listed in `list_rooms` | Anyone      | Anyone       |
| `private` | Name visible           | Invite only | Members only |
| `secret`  | Invisible              | Invite only | Members only |

## Visibility levels

| Level     | Listed | Can be DM'd     | Room member list |
| --------- | ------ | --------------- | ---------------- |
| `visible` | ✓      | ✓               | ✓                |
| `hidden`  | ✗      | ✓ (if ID known) | Members only     |
| `ghost`   | ✗      | ✗               | ✗                |

## Room member awareness

When an agent joins a room, it receives a `room_members` delivery event listing all current members with their status. Existing members receive `member_joined` / `member_left` notifications (excluding the joining/leaving agent).

```mermaid
sequenceDiagram
    participant A as Agent A (in room)
    participant Mesh
    participant B as Agent B (joining)
    B->>Mesh: joinRoom("code-review")
    Mesh-->>B: room_members { [{ id: A, status: active }] }
    Mesh-->>A: member_joined { agent: B }
    Note over A: A knows B arrived, B knows who is already there
    rect rgb(255, 245, 230)
        Note over B: B goes idle
        B->>Mesh: update(status: idle)
        Mesh-->>A: member_status { agent: B, status: idle }
    end
```

When an agent's status changes (active / idle / busy / offline), all rooms it belongs to receive a `member_status` notification. This covers:

- Explicit `update` action
- Re-registration (offline → active)
- Graceful shutdown
- Stale agent cleanup (the elected coordinator's PID probe)

## Durable room sends from the library

Rust callers of [`agent_comms_core`](rust/crates/agent-comms-core/src/comms_store.rs) can opt a room message into the sender's local room-notice log via `SendRoomMessageOptions`:

```rust
use agent_comms_core::comms_store::{CommsStore, SendRoomMessageOptions};

let options = SendRoomMessageOptions {
    durable: Some(true),
    ..Default::default()
};
store
    .send_room_message(room_id, sender_id, "Keep this message", Some(&options))
    .await?;
```

`MeshNode` records a signed room-notice in the sender's own log only when `durable` is `Some(true)`. This writes the notice locally without automatic peer catch-up yet; `FileStore` ignores the option because it already persists every message.

## Delivery status and read receipts

Messages carry a `readBy` field tracking which agents have consumed them. Status events are emitted to the sender automatically — no explicit action needed.

```mermaid
sequenceDiagram
    participant A as Agent A (sender)
    participant Mesh
    participant B as Agent B (recipient)
    A->>Mesh: send("Hello")
    Mesh->>B: queue room_message
    Mesh-->>A: delivery_status { delivered }
    alt Push bridge (pi, Claude Code)
        Mesh->>B: onDelivery fires
    else Codex bridge
        B->>B: thread/queue/add or turn/steer accepts it
    else MCP bridge
        B->>B: appended to a tool result
    end
    Mesh->>Mesh: markRead(msgId, B)
    Mesh-->>A: delivery_status { read }
    Mesh->>Mesh: broadcast message_read patch
```

| Moment                                | Sender receives                                                                  |
| ------------------------------------- | -------------------------------------------------------------------------------- |
| Message queued for recipient          | `delivery_status { delivery: { status: "delivered" } }`                          |
| Recipient's bridge consumes it        | `delivery_status { delivery: { status: "read" } }`                               |
| A queued message finally goes through | `delivery_status { delivery: { status: "delivered" } }`                          |
| A retry is met with a refusal         | `delivery_status { delivery: { status: "refused", code } }`                      |
| The retry queue gives a message up    | `delivery_status { delivery: { status: "dropped" } }` or `{ status: "expired" }` |

Read receipts fire when `onDelivery` is called (pi, Claude Code, OpenCode), when Codex accepts a pushed message, or when a tool result carries the event (MCP, Codex). A `read` receipt means the agent's harness has the message, not that the model has acted on it, and the web dashboard showing a message does not send one. Cross-peer read receipts propagate via a `message_read` mesh patch.

Read receipts reach the sender for room messages; a DM recipient does not send one yet ([#661](https://github.com/ExaDev/agent-comms/issues/661)).

## Stale agent cleanup

The elected coordinator (see "Coordinator pattern") retires an agent as soon as its peer's connection ends, marking it offline and broadcasting that to every other peer. Behind that, it also probes registered agent PIDs every 5 seconds using signal 0 (existence check), which catches an agent whose process is gone but whose socket has not closed. Either way the announcement comes from the coordinator alone, so a departure produces one status change rather than one per surviving peer; other peers are passive, including whichever peer holds the well-known port. When the departed peer was the coordinator itself, its successor announces it once it has claimed the role.

Every bridge answers SIGTERM, SIGINT and SIGHUP by marking its own agent offline and shutting the store down, which gives up the coordinator role if it held it and hands the well-known port listener on rather than leaving it to the crash race. A bridge that owns its process exits afterwards; the OpenCode plugin, which runs inside its host's process, re-raises the signal instead and leaves the decision to the host. The pi extension uses pi's own `session_shutdown` hook for the same thing.

## Gateway trust and connection codes

Every store holds its own session on the relay hub (`wss://mesh.exadev.io/` by default; set `AGENT_COMMS_HUB_URL` to a `ws://` or `wss://` URL to use a self-hosted one instead, such as a node started with `npx wire-mesh`), each Claude Code session the default cc-peer front handles included, and dials it again with a growing delay whenever the hub drops it. Being reachable from another machine therefore does not depend on which store holds the local coordinator role, and a coordinator handover leaves every other store's hub session alone. A store holds a session only while it has an agent that is not a ghost and its machine trusts at least one remote device, principal or machine, so before that nothing of it reaches the hub, not even its device id. A visible agent advertises itself, its presence and its hosted rooms; a hidden agent advertises only its device id, which is what lets it be reached by that id.

The hub is a set rather than one address. A store holds its one hub session over the relay it ranks highest: a relay served on its own machine, then a relay on the local network offered by a trusted device, then any trusted device offering relay service, then the configured hub as the fallback. A direct connection to a device always beats every relay, since a request to a directly connected device never touches the hub session at all. A relay whose dial fails, or which drops the session, is passed over for about a minute before it is tried again.

The store holding its machine's elected coordinator role serves the relay role while its own session is held to the configured hub: it runs the same relay logic the public hub runs behind a WebSocket listener on every interface, and offers it in its gossiped advert (the `wire-mesh/relay-offer` extension), which reaches its peers and, through the hub, trusted devices elsewhere. A relay admits only its own machine's mesh members and devices this machine trusts, by device or by principal, and it forwards between its own directly connected clients. Relay payloads are end-to-end encrypted between the two devices using the relay, so trusting a relay is a decision about availability and metadata (who talks to whom, and the relay's own addresses), never content.

The relay takes the connection of its own hub session as its uplink and fronts its clients over it, so a store behind its machine's relay stays reachable by devices that reach it only through the configured hub, and can reach them, each end seen under its own device-id rather than the relay's. An advert for one of the relay's own clients that comes back round through the hub never displaces the client's registration, and a device that has only just moved onto the relay is routable once its first advert has been accepted, which can take until its next gossip.

A device known only through the hub, not directly connected to this mesh, is reported at whatever presence its last gossiped advert carried. Its working directory, rooms and tags list as not shared, since the hub session carries only the summary; a bridge this machine has chosen to trust is asked for them directly, over the end-to-end session the two already have, and `list_agents` shows what came back from the next listing on. The ask is refused unless the answering bridge also trusts the asker, so the details never travel to a device the operator has not pinned. Nothing tells the rest of the mesh when such a device disconnects, so `list_agents` stops trusting a stale advert and reports the device offline once it has gone unrefreshed for a few re-advertise intervals, rather than showing it active indefinitely.

Two devices on different machines can only relay traffic through each other's hub once each side explicitly trusts the other's device-id — a deny-by-default, pin-the-key model with no directory lookup, deliberately mirroring how an ordinary peer connection is already pinned.

The trusted set is one file, `~/.agent-comms/gateway-trust.json`, shared by every bridge on the machine and by each session the default cc-peer front handles, so trusting a device once in any of them applies to all of them.

```
# Trust a remote device you already know the device-id for
agent_comms({ action: "gateway_trust", device: "1a2b3c..." })

# Trust a person rather than one device: pass the Principal line from their whoami
agent_comms({ action: "gateway_trust", device: "<their principal>", principal: true })

# Trust a machine: pass the Machine line from its whoami
agent_comms({ action: "gateway_trust", device: "<their machine>", machine: true })

# Stop trusting it
agent_comms({ action: "gateway_untrust", device: "1a2b3c..." })

# Revoke every device that machine vouches for in one act
agent_comms({ action: "gateway_untrust", device: "<their machine>", machine: true })

# List every currently trusted device
agent_comms({ action: "gateway_list_trusted" })
```

Trusting a principal covers every device that person runs, so each of their sessions doesn't need adding one by one. Every bridge gossips a short-lived proof, signed by its account's user identity, that it belongs to that principal. A gateway that trusts the principal verifies the proof and then lets that device appear in `list_agents` and be sent requests, until the proof lapses or you untrust the principal. `gateway_list_trusted` shows such devices with the principal that vouches for each.

Trusting a machine works the same way for every device one account runs on a host: each bridge's proof from its machine identity makes it reachable while the machine is trusted, and untrusting the machine cuts every device reachable only through it off at once. A device also trusted by id or through a trusted principal stays reachable by that route. Proofs ride only in a visible agent's advert, so a hidden agent reveals nothing beyond its device-id, and neither its principal nor its machine.

Every advert a device gossips is signed by that device's own key, and both the hub and each receiving session check the signature before believing where it came from. That authenticates which device an entry is about, so nobody can publish or replace another device's directory entry, but what the entry says is still whatever that device chose to claim.

Three limits are worth knowing. A proof says the principal or machine vouches for a device id, not that whoever gossips it is that device: anyone connected to the hub can read and repeat one, so it is only enough to be listed and routed to, never to have relayed frames accepted as trusted, and every request to the device is still authenticated end to end. Proofs can't be revoked, only left to expire, so removing a device from an account doesn't stop it while it still holds the account's key, and a host keeps vouching for its own devices while it holds its machine key. And a proof names its principal or machine in the clear, so anyone on the hub can see which devices belong to the same person and which run on the same host; making an agent hidden is how to keep that to yourself.

The device-id itself normally has to be learned out of band (Slack, email, a phone call) before it can be pasted into `gateway_trust`. A connection code is a single-use, short-lived artifact that makes that hand-off itself verifiable instead of a bare, unauthenticated string:

```
ConnectionCode {
  code: nonce            # single-use
  expiresAt: timestamp   # short-lived
  deviceId: hex          # the device being vouched for
  signature?: PgpSignature over (code, expiresAt, deviceId)
}
```

`code`/`expiresAt` are the always-checked half: proof that whoever redeems this was on the other end of this exact exchange, recently. `expiresAt` must be an ISO 8601 timestamp, and a code whose expiry does not parse is refused. `signature` is optional and answers a different question: this claim was made by whoever holds a specific long-lived PGP key. A device with no PGP identity still generates a bare code, but a bare code is a bearer hint, not authentication: redeeming it trusts whatever device-id its text names, whoever wrote it, so it is no way to establish trust in a stranger. The `gateway_redeem_connection_code` tool is called by an agent, which can be steered by text another agent wrote, so it redeems only a signed code, and only when the caller supplies a `publicKey` or a `fingerprint` naming the signer; it refuses any other code, and a code without a signature is refused whether or not a key or fingerprint is supplied. A person redeems any code, signed or not, with `agent-comms gateway redeem`, which needs a terminal, asks for the code at a prompt that does not echo, prints the device it vouches for and whether it is signed, and trusts the device only after you type `yes`; `--public-key <file>` and `--fingerprint <hex>` check a signed code there too.

```
# Generate a code vouching for this device, unsigned
agent_comms({ action: "gateway_generate_connection_code" })

# ...or signed with a PGP private key you already have (agent-comms never generates or stores PGP key material itself -- you supply it per call, the same way you would to `gpg --sign` directly)
agent_comms({ action: "gateway_generate_connection_code", privateKey: "-----BEGIN PGP PRIVATE KEY BLOCK-----..." })

# Relay the printed code to the counterpart out of band. The tool below redeems only a signed code that a key or fingerprint pins, so an unsigned code is redeemed by a person, in a terminal, with `agent-comms gateway redeem`

# Redeeming a signed code through the tool needs the signer's public key to verify against -- paste it directly, or supply a fingerprint you already trust and let the redeemer fetch it from keys.openpgp.org
agent_comms({
  action: "gateway_redeem_connection_code",
  code: "...", expiresAt: "...", device: "1a2b3c...", signature: "...",
  fingerprint: "aabbccddeeff00112233445566778899aabbccd",
})
```

Supplying `publicKey` or `fingerprint` requires `signature`, and the tool requires one of them: an unsigned code, or a signed one whose signature has been removed, is refused rather than redeemed without the check. The fingerprint is never a trust anchor supplied by the keyserver: it's the thing the redeemer already independently trusts (from a business card, a prior verification, wherever), and the redeemer's own check is that the key actually fetched or pasted verifies to that exact fingerprint, not merely that _some_ key was found. Redemption never calls back to whoever generated the code: the whole point is bootstrapping trust before any connection between the two devices exists.

### One account on several machines

Your user principal is your account: the key in `~/.agent-comms/user-identity.json` that signs your devices' membership proofs and every DM grant you issue. The same account can live on several machines, and each of them then vouches for its own devices as that one principal, so anyone who trusts your principal covers every machine you run with no per-machine or per-pair step.

A new machine joins with one deliberate act. On a machine that already holds the account, issue an invite, which is a connection code, and carry it to the new machine out of band:

```bash
npx agent-comms account invite   # on a machine that holds the account; keep it running
npx agent-comms account join     # on the new machine; paste the invite at the prompt
```

`account join --label <name>` also tells the issuing machine what you call the new one: it keeps the label as its own petname for that machine (see Names), so the machine you just admitted is listed by that name from then on. The label follows the ordinary name rules and is refused before anything is redeemed when it breaks them; it never leaves the issuing machine's petnames file.

Both are commands you run, not `agent_comms` tool actions: an invite is the account key to whoever redeems it first, and a join replaces the account the machine holds, so nothing an agent is told can do either, and the invite is printed only to your terminal, never into an agent's transcript. `join` reads the invite at a prompt that does not echo, so it stays out of shell history.

`account invite` runs a store of its own and keeps it up until the invite is redeemed or expires, since the issuing device keeps invites only in memory and answers each one once and never after it expires. An invite is valid for as long as a connection code, and can be made shorter with `--ttl-minutes <n>` but not longer. Redeeming it trusts the issuing device, exactly as `gateway_redeem_connection_code` does, then asks that device for the account key over the mesh's end-to-end authenticated request path, directly or relayed by the hub; the key comes back sealed under a key derived from the invite, which only its holder can open. A join the issuing device refuses or never answers withdraws that trust again, so a failed join leaves the new machine trusting no one it did not trust before. An invite can be PGP-signed with `--sign-key <armored private key file>`, and a signed one is checked on `join` against `--public-key <file>`, pinned to `--fingerprint <hex>` when you give one. Giving either on `join` refuses an unsigned invite. An unsigned invite is a bearer hint: the joining machine trusts whatever device it names, so carry it only over a channel you trust. Issuing an invite also trusts your own principal on the issuing machine, and joining trusts it on the new one, so the two list each other's devices from then on. The account the new machine held before is kept beside it as `user-identity.replaced-<id>.json`, since its key is still the only one that can revoke what it issued, and the machine's running bridges pick up the account when they restart.

To copy the account without the mesh, export it to a passphrase-sealed file and import that on the other machine. The key is never printed; the passphrase is read from `AGENT_COMMS_ACCOUNT_PASSPHRASE` or asked for without echo, and the file is written owner-only and never over an existing one:

```bash
npx agent-comms account export ~/account.bundle   # on a machine that holds the account
npx agent-comms account import ~/account.bundle   # on the other machine, then delete the file
```

Copy the account this way or by joining, never by copying `~/.agent-comms` between machines: each machine keeps a writer id of its own for the grant ledger below, and two machines sharing one would corrupt it.

Every grant your account issues, and every revocation of one, is recorded in a replicated ledger rather than on the machine that minted it: each machine appends to a data-domain log of its own (wire-mesh's replicated issuer grant ledger pattern, `spec/PATTERNS.md`), and the logs replicate to every machine holding the account, so `dm_revoke` on any of them finds and revokes a grant another one issued. Entries are sealed under a key derived from the account key, so a device that stores or relays them without holding the account sees only ciphertext, and writing to the ledger still needs the account's private key. The ledger replicates over direct peer connections (the local mesh, or machines that reach each other directly) and between machines that meet only through the relay hub, over a relay pairing sealed end to end between the two devices so the hub carries ciphertext; either way a log is offered only to a device whose membership proof names this account, and a hub-reachable device of any other account is never offered it. A revocation itself is also announced to every connected peer the moment it is made. Grants a build before the ledger recorded in `user-identity.json` are moved into it the first time a bridge starts, with nothing to do by hand. A ledger entry that cannot be read does not stop the rest of it being read, so listing and revoking a device's grants still work. Each unreadable entry is reported once, naming its log and position, and is listed by `whoami`. It may hold a grant or a revocation: a grant recorded only in it is not revoked, and a revocation recorded only in it is not applied on this machine, until the entry is repaired or replaced from another machine's replica of the account. A removal or a `dm_revoke` that skipped one says so and is reported as incomplete, never as a clean success, and a bridge that starts with one reports that revocations may be missing.

A machine that stays behind a writer log notices it. Each replication round it compares this side's head of every log with the highest head a live peer of the account announced for it, and a log that stays behind for three rounds in a row with no new entry arriving is reported on the error output and listed by `whoami` and `update`, one line per log: `Account ledger log <log id> is behind: this machine holds up to entry <n>, a peer announces <m>, and <r> rounds have passed without the missing entries arriving; a grant or a revocation in them is not applied here`. At most eight such lines are printed, then `Account ledger: <k> more logs are behind`. That wording is part of the interface and changes only with a release that says so. The same gap is reported again only when it has grown and ten rounds have passed since the last report, and every peer that announced a higher head is asked again for the missing entries on each round the stall lasts. A round counts towards a stall unless this machine reached no peer of the account in it: an offer that fails or goes unanswered at one device never stops the count while another device is reached. At most 256 logs are tracked, preferring logs this machine already holds, and a head more than a million entries ahead of this machine's is ignored and reported once. What this cannot detect: a single path that withholds everything, including the head of the log, since the head is learned from the same frames; a log beyond the 256 tracked that this machine holds nothing of; a head more than a million entries ahead; a log that is behind but still advancing, since each new entry restarts the count; and any round in which this machine reaches no peer of the account at all. Bounding what a withheld log can cost takes a shorter lifetime for the grants themselves.

## Agent Session integration & schemas

`agent-comms` integrates directly with [`ExaDev/agent-session`](https://github.com/ExaDev/agent-session) so mesh traffic (`InterAgentMessageEntry` room/DM events, delivery receipts, and handoff pointers) can be recorded and redacted under canonical session archives:

- **Extension manifest:** [`schemas/x-agent-comms.agent-session-ext.json`](https://raw.githubusercontent.com/ExaDev/agent-comms/main/schemas/x-agent-comms.agent-session-ext.json) ([local](schemas/x-agent-comms.agent-session-ext.json))
- **Redaction rules bundle:** [`schemas/x-agent-comms-redaction-rules.json`](https://raw.githubusercontent.com/ExaDev/agent-comms/main/schemas/x-agent-comms-redaction-rules.json) ([local](schemas/x-agent-comms-redaction-rules.json))

Both schema files are also exported from the npm package under `./schemas/*.json`.

