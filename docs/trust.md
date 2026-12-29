# Trust

## Gateway trust and connection codes

Every store holds its own session on the relay hub (`wss://mesh.exadev.io/` by default; set `AGENT_COMMS_HUB_URL` to a `ws://` or `wss://` URL to use a self-hosted one instead, such as a node started with `npx wire-mesh`), each Claude Code session the default cc-peer front handles included, and dials it again with a growing delay whenever the hub drops it. Being reachable from another machine therefore does not depend on which store holds the local coordinator role, and a store whose session ran over the departing coordinator's relay moves to the new holder's, dialling the configured hub only if the new holder offers none in time. A store holds a session only while it has an agent that is not a ghost and its machine trusts at least one remote device, principal or machine, so before that nothing of it reaches the hub, not even its device id. A visible agent advertises itself, its presence and its hosted rooms; a hidden agent advertises only its device id, which is what lets it be reached by that id.

The hub is a set rather than one address. A store holds its one hub session over the relay it ranks highest: a relay served on its own machine, then a relay on the local network offered by a trusted device, then any trusted device offering relay service, then the configured hub as the fallback. A store that knows of no relay on its own machine yet waits for the machine to have a coordinator, though no longer than electing one takes (or, once it has been told of a coordinator, than replacing that one takes), and then no longer than an election takes to hear of its relay, before it dials any other, since a machine's coordinator starts its relay only once it holds the role. A direct connection to a device always beats every relay, since a request to a directly connected device never touches the hub session at all. A relay whose dial fails, or which drops the session, is passed over for about a minute before it is tried again, except the one on the store's own machine, which it goes on dialling with a growing delay for as long as the coordinator offers it. When the coordinator loses the configured hub its relay stays up, offered to its own machine only until the hub is back: the other stores there wait behind it, and only the coordinator dials the hub again. Each time it is back the relay's address changes, so that the stores behind it open new sessions instead of using routes the hub has forgotten.

The store holding its machine's elected coordinator role serves the relay role for as long as it wants a hub session of its own, which it always holds to the configured hub: it runs the same relay logic the public hub runs behind a WebSocket listener on every interface, and offers it in the advert it gossips to its direct peers (the `wire-mesh/relay-offer` extension). The advert it sends to a hub leaves the offer out, since the hosted hub refuses an advert that carries one and the offer names addresses on the local network. A relay admits only its own machine's mesh members and devices this machine trusts, by device or by principal, and it forwards between its own directly connected clients. Relay payloads are end-to-end encrypted between the two devices using the relay, so trusting a relay is a decision about availability and metadata (who talks to whom, and the relay's own addresses), never content.

The relay takes the connection of its own hub session as its uplink and fronts its clients over it, so a store behind its machine's relay stays reachable by devices that reach it only through the configured hub, and can reach them, each end seen under its own device-id rather than the relay's. An advert for one of the relay's own clients that comes back round through the hub never displaces the client's registration, and a device that has only just moved onto the relay is routable once its first advert has been accepted, which can take until its next gossip.

A device known only through the hub, not directly connected to this mesh, is reported at whatever presence its last gossiped advert carried. Its working directory, rooms and tags list as not shared, since the hub session carries only the summary; a bridge this machine has chosen to trust is asked for them directly, over the end-to-end session the two already have, and `list_agents` shows what came back from the next listing on. The ask is refused unless the answering bridge also trusts the asker, so the details never travel to a device the operator has not pinned. Nothing tells the rest of the mesh when such a device disconnects, so `list_agents` stops trusting a stale advert and reports the device offline once it has gone unrefreshed for longer than two hub heartbeats, rather than showing it active indefinitely. A store announces a changed advert to the hub at its next gossip tick and an unchanged one only once a heartbeat, because a hub sends every announcement on to all its clients.

Two devices on different machines can only relay traffic through each other's hub once each side explicitly trusts the other's device-id — a deny-by-default, pin-the-key model with no directory lookup, deliberately mirroring how an ordinary peer connection is already pinned.

A request that arrives through a hub is therefore answered only for a device this machine trusts, by its id or through a principal or machine, or for one that presents a grant this device issued itself: a DM grant from `dm_admit`, or its membership of a room this device owns. Redeeming an account invite is the exception, since the machine joining is one nobody trusts yet. A hidden agent gossips no proof, so a machine that trusts only its principal or machine cannot tell whose it is and does not answer it through a hub: trust its device-id, or give it a grant. Removing a member from a room ends every token this device ever gave it for that room, also after a restart. Being invited is enough to speak in the room and to ask who is in it. A message for a room, sent as one, is delivered only when this device has joined that room, which an invitation it has not answered does not make it, also after a restart. Only the owner of a room can invite to it, and a member that was removed and is invited again has to join again. A peer connected directly and approved shares its whole state with this device, and what it hands over that way is not held to the rules for rooms. A notification may report only what happened in a room, never carry a message. Only the agent concerned can report its own read receipt or change of name, only it or the room's owner that it joined, left or changed its status, and only the owner who the members are.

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

Three limits are worth knowing. A proof says the principal or machine vouches for a device id, not that whoever gossips it is that device: anyone connected to the hub can read and repeat one, so a repeated one gains nothing: it names the device it vouches for, and every request, relayed ones included, is authenticated end to end as coming from the device that sent it. Proofs can't be revoked, only left to expire, so removing a device from an account doesn't stop it while it still holds the account's key, and a host keeps vouching for its own devices while it holds its machine key. And a proof names its principal or machine in the clear, so anyone on the hub can see which devices belong to the same person and which run on the same host; making an agent hidden is how to keep that to yourself.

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

`account join --label <name>` also tells the issuing machine what you call the new one: it keeps the label as its own petname for that machine (see [Names](messaging.md#names)), so the machine you just admitted is listed by that name from then on. The label follows the ordinary name rules and is refused before anything is redeemed when it breaks them; it never leaves the issuing machine's petnames file.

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
