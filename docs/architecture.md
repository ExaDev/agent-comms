# Architecture

## How it works

Each agent session runs a bridge, the process that connects its harness to the mesh. Each running bridge is one instance, and one peer in a TCP mesh on localhost, identified by a device id derived from its own key (see [Identity](#identity)). The first instance to start binds the well-known port (19876) and introduces later instances to the mesh; peers also find each other through first contact on UDP. Every pair of instances holds one direct connection, also called a session. A later instance's connection to the port holder is that pair's session, whichever of the two has the lower id. For every other pair, the instance with the lower device id opens it, and neither opens a second one to a peer it is already connected to. The exception is a peer running 11.4.2 or earlier: such a release sends its state only to whoever dials it, so a newer instance dials it whichever of the two has the lower id, even if they are already connected, and that pair can hold two connections. One instance, elected by gossiped claim, holds the **coordinator** role that runs the machine's housekeeping.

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
    P3->>P1: connect to 19876
    P1-->>P3: peer list [P1, P2]
    P2->>P3: connect (P2 has the lower device id)
    Note over P1,P3: One connection per pair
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
- An instance that neither listens on the port nor has a session with whoever does dials it again until one is true, so one that missed the holder at startup still joins its mesh. If the holder turns out to be a peer it already shares a session with, that session is the one it keeps

Either way, direct peer-to-peer data connections are untouched, so messages between survivors keep flowing throughout, and first contact keeps finding peers while nothing answers the port.

The **coordinator role** is separate from the port. It carries the machine's single-authority duties: the stale-agent PID probe, the one offline announcement for a departed peer, and the default cc-peer front. It is held by claim rather than by binding anything, using wire-mesh's gossiped, term-based `coordinator-frame`: a higher term always supersedes a lower one, equal terms break by lowest device-id, and exactly one peer holds the role once the claims have spread. Claims travel only over sessions between peers on the same machine, since every duty the role carries is a fact about one machine.

- A store claims the role only when it knows of no holder and is alone as far as it can tell: it bound the well-known port, or nothing on the port answered and it could not bind it either. When first contact is running, or something else has the port, a holder may still be about to announce itself, so the store first waits the ordinary network deadline for that announcement and claims only if none came; a store arriving at an existing mesh therefore never takes the role from its holder
- Both ends of every session between two stores on the machine tell each other which claim they accept as the session opens, so a joiner learns the holder instead of claiming over it, whichever side dialled
- Claims are read only from trusted sessions on the machine: never from a session that may cross machines (an `addListener` listener, a `connectToRemote` dial, or a dial at any address other than a loopback one), and never from a session on the well-known port before it has introduced itself
- Two meshes that each elected a holder while apart (joined later by first contact, say) converge on one: the lower claim is superseded and its holder stops its duties
- When the holder departs, the survivor with the lowest device-id among the stores it has a session to claims at once at a raised term; any other survivor claims itself if, after the ordinary network deadline, the holder it accepts is still one it has no session to, which covers a successor that has gone too and a claim naming a device that never joined
- The holder need not be the peer that bound the port, and a graceful shutdown hands on only the port listener: survivors recover the role from the departure itself

While the role is vacant, between the holder's loss and the successor's claim, no stale-agent probe runs and no cc-peer front is serving local Claude Code sessions that have no bridge of their own; the new holder restarts both as it takes the role. A store whose hub session ran over the departed holder's relay dials the configured hub itself until the new holder offers one, so messages from other machines keep arriving.

### First contact without a coordinator

The well-known port is one way for peers to find each other, not the only one. Every bridge also runs a small presence on UDP port 19877: it announces its own data port in a beacon (sent at start and every 30 seconds) and broadcasts one probe at start, which any peer that hears it answers with a fresh beacon so a newcomer does not wait for the next interval. A peer that hears a beacon applies the same rule: if its device id is the lower of the two it dials the announced data port directly, on its own machine whatever address the peer is listed at, and otherwise the sender dials it on hearing its beacon. Every established connection shares the peers it knows, so the connections form transitively with no rendezvous at all. A mesh therefore forms and heals whether or not anything answers the well-known port.

Beacons and probes go to a multicast group joined on the loopback interface (239.255.19.77) and to the limited broadcast address, never to a unicast address. Bridges on one machine share the same UDP port, and a unicast datagram to a shared port reaches only one of the sockets bound to it, so a reply addressed to a prober could land on the answerer instead. Loopback multicast reaches every bridge on the host whatever the state of the network. A host whose loopback interface cannot carry multicast still discovers its peers over broadcast, and reports the failure on the bridge's error channel. Broadcast also reaches other machines on the LAN, where a bridge ignores a beacon that did not come from its own machine: a peer found this way joins the mesh with nobody asked. Machines meet through a relay hub or a direct connection someone approves, never by first contact.

### Identity

Each bridge derives its peer ID from the device-id of its own keypair (SHA-256 of the raw public key): ECDSA P-256, self-signed, generated locally. The key material persists per bridge slot (`~/.agent-comms/identity-<harness>--<cwd>.json`, owner-only permissions), so the device-id, and with it the agent ID, room memberships, and peers' ability to keep delivering to the agent, survives restarts. Mesh state itself stays in-memory; the only thing on disk is the local key credential, the same trust model as an SSH key. A lock file guards the slot: a second live bridge in the same harness and directory runs with an ephemeral identity rather than duplicating the peer ID, as does each further session the default cc-peer front serves from one directory, and a stale lock self-heals by probing the recorded PID. The tokens an ephemeral bridge holds are bound to its throw-away key, so it keeps them in memory for the life of the process and never reads or writes the slot file. A slot file that exists but cannot be used (damaged, unreadable, or holding a key that cannot be certified again) is never replaced: the bridge stops with an error naming the file and why, and leaves it untouched, since a new key would change the peer ID for everyone who knows it and discard its room and group tokens. Restore the file from a backup, or move it aside to start a new identity.

Two more keys sit beside the slot files, each generated locally on first use and never derived from anything about the hardware. `~/.agent-comms/user-identity.json` is the account's user principal, shared by every bridge the account runs on the machine. `~/.agent-comms/machine-identity.json` is the machine, shared by every bridge the account runs on the host. Because it lives in the account's home directory, another OS account on the same host mints a machine key of its own and shows up as a separate machine, and until the principal can span hosts ([#344](https://github.com/ExaDev/agent-comms/issues/344)) the two keys have the same scope; one machine key for every account on a host is tracked in [#367](https://github.com/ExaDev/agent-comms/issues/367). Both are grouping issuers: each bridge gossips a short-lived proof from each that vouches for its device, so a peer can tell whose device it is and which host it runs on. `whoami` shows them as the `Principal:` and `Machine:` lines, and `list_agents` groups agents under the machine that vouches for each, this machine first; an agent no current machine proof places, such as one that predates machine proofs, is listed under "Machine not proven". Moving a machine identity to a rebuilt host is a deliberate copy of its file, the same model as an SSH host key.

**Breaking change (v2):** earlier versions derived the peer ID from the SHA-256 fingerprint of the peer's self-signed X.509 certificate rather than its raw public key. The two values differ for the same keypair, so every agent ID, room membership, and pending delivery queue tied to a pre-v2 identity is orphaned on upgrade — there is no migration path, since existing peers can no longer address an upgraded one under its old ID. A v2 bridge cannot interoperate with a v1 one at all: they no longer agree on wire framing, transport, or peer identity.

### Data directory

Set `AGENT_COMMS_DATA_DIR` before starting a bridge or an `account` command to keep its persistent mesh data in a separate directory. Unset or blank keeps `~/.agent-comms`. The directory holds device, account and machine keys, identity locks, room and group tokens, gateway trust, connection codes, names, room-notice logs and the account grant ledger.

Environment and explicit directories must be absolute paths. Relative paths, literal `~` paths and empty explicit directories are rejected with an error naming `AGENT_COMMS_DATA_DIR`; they are never resolved against the working directory.

Host-plugin library callers can set `dataDir` on `start(...)` via [`createHostPluginSession`](../rust/bindings/agent-comms-napi/src/lib.rs) (or `data_dir` on `agent_comms_core::IdentitySlot` in Rust):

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
