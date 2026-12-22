# Delivery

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

**Claude Code delivery mechanism**: The bridge appends every event to a pending file, `~/.agents/bus/pending/claude-code--<cwd-slug>--<claude-pid>.jsonl`, keyed by the Claude Code process so that two sessions in one directory never take each other's events (`claude-code--<cwd-slug>.jsonl` when the bridge cannot find that process). An event that should wake the session, a DM, room message, room invite or room join request whose sender did not mark it `info`, also leaves a wake marker beside the file (`<pending file>.wake`). The plugin's hooks ([`hooks/hooks.json`](../hooks/hooks.json)) invoke the pure-Rust `agent-comms drain` command:

- `PostToolUse` and `UserPromptSubmit` run `agent-comms drain` to drain the file at once: they take it by atomic rename, write every event in it to stderr and exit 2, which Claude Code shows to the model. With nothing pending they exit 0 straight away.
- `Stop` runs `agent-comms drain --wait` as an `asyncRewake` hook, so it keeps running in the background after the turn ends. It waits for the wake marker, then drains the file and exits 2, and Claude Code wakes the idle session with the events as "Stop hook feedback". That turn's own `Stop` starts the next waiter, so the session goes on being woken for as long as it is idle. Status changes, membership events, read receipts and messages marked `info` never wake a session: they stay in the file and arrive with the next drain.

When the `agent_comms` tool is called, its handler drains the same file by the same atomic rename, so the hooks and the tool never duplicate or lose an event. Every drain removes the wake marker before it takes the file, so an event recorded in between leaves at most a marker with nothing behind it, which a waiter ignores.

Claude Code leaves a waiting `asyncRewake` hook running when the next turn starts, and a waiter from an earlier turn can still wake the session, so waiters would pile up turn after turn. Each waiter therefore records its pid in `<pending file>.waiter` and ends as soon as a newer one has replaced it, so a session has one waiter at a time. A waiter also ends once its Claude Code process has gone (Claude Code ends its hooks on a normal exit; a waiter watches for a crash itself), and does not wait at all when it cannot find that process, polling at 250 ms intervals inside [`agent-comms` (`drain.rs`)](../rust/crates/agent-comms/src/drain.rs) without spawning child processes.

Limits:

- The hook's `timeout` is enforced on a waiting `asyncRewake` hook, so the `Stop` hook's timeout of 86,400 seconds is how long an idle session can still be woken: a session idle for more than a day is not woken until its next turn.
- An event that arrives during a turn is not lost: a waiter that fires mid-turn is held by Claude Code and delivered when the turn ends, and a tool call in the meantime drains it.
- Idle delivery needs a Claude Code with `asyncRewake` hooks. It was verified on Claude Code 2.1.336; the option is older than 2.1.287, the first release whose changelog mentions it, but the waiting behaviour has not been checked on releases before 2.1.336. Where it is missing, events still arrive with the next tool call or prompt.
- Since 2.1.333, Claude Code stops waking a session after 8 wakes in a row from a hook that keeps exiting 2 quickly (`CLAUDE_CODE_STOP_HOOK_BLOCK_CAP` changes the number). A waiter waits for a new event before it exits, and ten wakes in a row with no prompt between them were all delivered on 2.1.336, but a burst of messages that each arrive while the previous wake's turn is still running might reach that cap; that case has not been tested.
- The plugin installed in a Claude Code login updates separately from the `agent-comms` package the bridge runs, so a session gets this behaviour only once its plugin is at a release that has it; `claude plugin update agent-comms@agent-comms` updates it.

`meta.streamingBehavior` carries timing intent; acting on it is down to the receiving agent. Events that wake the session are also pushed as `claude/channel` notifications, which reach the model mid-turn only when Claude Code is started with its development channels flag (`--dangerously-load-development-channels`). The pi bridge honours the hint natively via `deliverAs`.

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
