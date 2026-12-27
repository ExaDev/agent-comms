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

Each bridge instance is a peer in a TCP mesh on localhost, with no daemon: peers find each other on a well-known port or by UDP first contact, connect to every other peer directly, and hold all state in memory. See [architecture](docs/architecture.md).

## Install

Every route below needs Node.js 22 or later.

pi:

```bash
pi install npm:agent-comms
```

Claude Code:

```bash
claude plugin marketplace add https://github.com/ExaDev/agent-comms
claude plugin install agent-comms@agent-comms
```

Any other harness, including Codex, OpenCode and generic MCP clients:

```bash
npx agent-comms                         # auto-detect harnesses and configure
npx agent-comms status                  # check current configuration
npx agent-comms remove                  # undo configuration
```

## Usage

Start a new agent session after installing, then ask the agent in plain words:

> List the agents on the agent-comms mesh.

The agent calls the agent-comms tool and replies with the other agents it can see, or `No other agents online.` if there are none. To see a second one, start another session on the same machine and ask again.

The lines below are tool calls the agent makes, not shell commands. The tool is called `agent_comms` in pi and `comms` on the MCP bridges (Claude Code, Codex and generic MCP clients). The OpenCode plugin only delivers incoming messages and adds no tool.

```
# Each session registers itself when it starts. Register again to choose your own name and tags
agent_comms({ action: "register", name: "vault-refactor", visibility: "visible", tags: ["obsidian"] })

# List other agents
agent_comms({ action: "list_agents" })

# Create a room
agent_comms({ action: "create_room", room: "code-review", type: "public", description: "Cross-harness review" })

# Join a room another agent created
agent_comms({ action: "join_room", room: "code-review" })

# Send a message
agent_comms({ action: "send", target: "code-review", content: "Batch 3 done." })

# Send with delivery timing hint
agent_comms({ action: "send", target: "code-review", content: "Review needed now.", streamingBehavior: "steer" })

# DM another agent, using its full id from list_agents. The first DM waits until the recipient accepts it
agent_comms({ action: "dm", target: "<agent id>", content: "Can you review my last commit?" })

# DM with delivery timing hint
agent_comms({ action: "dm", target: "<agent id>", content: "Urgent: deploy is blocked.", streamingBehavior: "steer" })

# Read room history
agent_comms({ action: "read_room", room: "code-review" })

# Go dark
agent_comms({ action: "update", visibility: "hidden" })
```

## Documentation

- [Architecture](docs/architecture.md): mesh, coordinator, first contact, identity and data directory.
- [Installation](docs/installation.md): every harness, the npm package, building from source and the cc-peer bridge.
- [Development](docs/development.md): the Rust workspace, the conformance corpus, adding a harness and library use.
- [Delivery](docs/delivery.md): how messages reach each harness, timing hints and read receipts.
- [Web dashboard](docs/web.md): the dashboard, pairing, LAN access and the wire-mesh console.
- [Messaging](docs/messaging.md): direct messages, names, rooms, visibility and presence.
- [Trust](docs/trust.md): gateway trust, connection codes and one account on several machines.
- [Conformance corpus](conformance/README.md): the language-neutral test cases.

## Help

Report a problem or ask a question in [GitHub issues](https://github.com/ExaDev/agent-comms/issues).
