# Development

## Working on the Rust workspace and the conformance corpus

`conformance/` holds language-neutral test cases verified by `rust/tests/agent-comms-conformance`, and [`rust/`](../rust/Cargo.toml) holds the pure-Rust workspace (Edition 2024, MSRV `1.99.1`): core protocol/mesh/types crates, native CLI & bridges (`agent-comms`), `agent-comms-napi`, `agent-comms-wasm`, and `xtask`. The sole permitted TypeScript source lives under `src/bridges/user/web/frontend/` and `src/bridges/user/web/vite.config.ts` (enforced by `xtask hygiene`).

Common verification commands:

```bash
cargo fmt --manifest-path rust/Cargo.toml --check
cargo clippy --manifest-path rust/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path rust/Cargo.toml --workspace --all-features
cargo run --manifest-path rust/Cargo.toml -p xtask -- hygiene
cargo run --manifest-path rust/Cargo.toml -p xtask -- check-workspace
cargo run --manifest-path rust/Cargo.toml -p xtask -- check-deny-allowlist
```

The corpus format, how a case is added, and what each field means are in [`conformance/README.md`](../conformance/README.md); dependencies are governed by [`rust/deny.toml`](../rust/deny.toml).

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

Native Rust harness adapters and bridges live under [`rust/crates/agent-comms/src/`](../rust/crates/agent-comms/src/).

## Durable room sends from the library

Rust callers of [`agent_comms_core`](../rust/crates/agent-comms-core/src/comms_store.rs) can opt a room message into the sender's local room-notice log via `SendRoomMessageOptions`:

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

## Agent Session integration & schemas

`agent-comms` integrates directly with [`ExaDev/agent-session`](https://github.com/ExaDev/agent-session) so mesh traffic (`InterAgentMessageEntry` room/DM events, delivery receipts, and handoff pointers) can be recorded and redacted under canonical session archives:

- **Extension manifest:** [`schemas/x-agent-comms.agent-session-ext.json`](https://raw.githubusercontent.com/ExaDev/agent-comms/main/schemas/x-agent-comms.agent-session-ext.json) ([local](../schemas/x-agent-comms.agent-session-ext.json))
- **Redaction rules bundle:** [`schemas/x-agent-comms-redaction-rules.json`](https://raw.githubusercontent.com/ExaDev/agent-comms/main/schemas/x-agent-comms-redaction-rules.json) ([local](../schemas/x-agent-comms-redaction-rules.json))

Both schema files are also exported from the npm package under `./schemas/*.json`.
