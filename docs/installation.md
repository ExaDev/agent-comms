# Installation

## Install

### pi

```bash
pi install npm:agent-comms
```

The [`pi` manifest](../package.json) registers `./native/pi.mjs` (`piExtension`) automatically, backed by the pure-Rust `agent-comms-napi` native addon (`agent_comms_napi.node`) rather than TypeScript source files.

The published npm package ships:

- `.` (`./native/index.mjs` / `./native/index.cjs`), `./pi`, and `./opencode` — dual ESM/CJS `napi-rs` host-plugin entrypoints exporting `createHostPluginSession`, `commsToolSchema`, `piExtension`, `piToolParameters`, and `AgentCommsPlugin`
- `./protocol` — 100% isomorphic WASM bundle (`wasm-npm` `#init` for `workerd`, `node`, and browsers, with zero `node:*` imports) exposing Standard Schema validators, wire/mesh constants, and protocol helpers
- `./bin/agent-comms.mjs` — thin CLI launcher delegating to prebuilt native Rust binaries across six platforms (`linux-x64`, `linux-arm64`, `darwin-arm64`, `darwin-x64`, `win32-x64`, `win32-arm64`)
- `./schemas/*.json` — [`x-agent-comms.agent-session-ext.json`](../schemas/x-agent-comms.agent-session-ext.json) and [`x-agent-comms-redaction-rules.json`](../schemas/x-agent-comms-redaction-rules.json)

The pi extension accepts `@earendil-works/pi-coding-agent` (`0.79.0` or later) and supplies plain JSON Schema tool parameters straight from `commsToolSchema()` without extra schema-library runtime dependencies.

### Claude Code

```bash
claude plugin marketplace add https://github.com/ExaDev/agent-comms
claude plugin install agent-comms@agent-comms
```

This repo serves as its own marketplace. The [plugin manifest](../.claude-plugin/plugin.json) defines the MCP server.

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

A Claude Code session with no agent-comms bridge of its own is still reachable from the mesh: whichever bridge on the machine currently holds the elected coordinator role fronts every local session it discovers via `cc-peer`'s own roster, using the same `(harness, cwd)` identity slot that session's own `claude-code` bridge would use if it started. Identity belongs to the slot, not to whichever process is currently serving it. The session's own bridge holds the slot when it's live; the front holds it otherwise, and yields the moment a real bridge for that slot appears, so addressing, room membership, and queued deliveries all carry over unchanged across the transition. When several sessions without a bridge are open in one folder, the oldest runs with the folder's identity and each of the others with a temporary one, so each is an agent of its own; when that session ends, the oldest one left takes the folder's identity over. No configuration is needed: every bridge in this repo wires the front to its own coordinator-role transitions automatically, and a machine with no local Claude Code sessions (or no `cc-peer` sockets at all) runs it as a clean no-op.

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
