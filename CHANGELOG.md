# Changelog
All notable changes to this project will be documented in this file. See [conventional commits](https://www.conventionalcommits.org/) for commit guidelines.

- - -
## v12.0.0 - 2026-12-29
#### Features
- <span style="background-color: #d73a49; color: white; padding: 2px 6px; border-radius: 3px; font-weight: bold; font-size: 0.85em;">BREAKING</span>(**mesh**) upgrade the wire-mesh transport - (a82d267) - *Mearman*
#### Bug Fixes
- (**build**) allow native clock and log wrappers for rustix - (5dd511f) - *Mearman*
- (**build**) allow the pinned Fabric dependency source - (72030a0) - *Mearman*
- (**deps**) pick up the wire-mesh Rust floor fix - (c872fb6) - *Mearman*
- (**mesh**) preserve session behaviour on the new wire-mesh pin - (ccdaf51) - *Mearman*

- - -

## v11.4.12 - 2026-12-29
#### Bug Fixes
- (**mesh**) give a busy coordinator time to announce its relay - (9844c85) - *Mearman*
- (**mesh**) wait longer for a coordinator the node has been told of - (d0b2e75) - *Mearman*

- - -

## v11.4.11 - 2026-12-28
#### Bug Fixes
- (**mesh**) never let an older advert arrive after a newer one - (88934f9) - *Mearman*
- (**mesh**) let a shutdown end in spite of a peer that has stopped reading - (1cfe780) - *Mearman*
- (**mesh**) send to every peer at the same time - (cad7849) - *Mearman*
- (**mesh**) do not claim the role over an introduction that failed - (b8029f6) - *Mearman*
- (**mesh**) hear of the machine's relay in spite of a failed or stuck session - (bfb57fa) - *Mearman*
- (**mesh**) wait for a coordinator before counting the wait for its relay - (a6d6dc5) - *Mearman*

- - -

## v11.4.10 - 2026-12-27
#### Bug Fixes
- (**mesh**) try a machine's other relay before one that has failed - (a7c162d) - *Mearman*
- (**mesh**) go on dialling the machine's relay after a failed dial - (3fb5861) - *Mearman*

- - -

## v11.4.9 - 2026-12-27
#### Bug Fixes
- (**mesh**) wait for the next relay when the machine's relay has just failed - (4274084) - *Mearman*

- - -

## v11.4.8 - 2026-12-27
#### Bug Fixes
- (**mesh**) announce the machine's relay on every session that opens - (8c5de79) - *Mearman*
- (**mesh**) wait for the machine's relay no longer than it takes to start - (058fbaa) - *Mearman*
- (**mesh**) wait for the machine's relay before dialling the public hub - (7e33a66) - *Mearman*
- (**mesh**) close the hub session of a node that shuts down while it hears gossip - (c5fb9be) - *Mearman*

- - -

## v11.4.7 - 2026-12-27
#### Bug Fixes
- (**cc-peer**) give each fronted session in one folder its own identity - (3b53f16) - *Mearman*

- - -

## v11.4.6 - 2026-12-27
#### Bug Fixes
- (**rooms**) let the owner say whether an invited device is a member - (e077e58) - *Mearman*
- (**rooms**) count no new invitation as an old membership - (1a25f02) - *Mearman*
- (**rooms**) take reports of members only from the owner or the agent - (5f36b11) - *Mearman*
- (**rooms**) keep an unanswered invitation apart from a membership - (8e9d929) - *Mearman*
- (**wasm**) say in an invitation whether the invitee is a member - (7c3f567) - *Mearman*
- keep a device invited until it joins, whatever the invitation says - (1a4f7b9) - *Mearman*
- list a room as joined only when the device is in it - (c3cba45) - *Mearman*

- - -

## v11.4.5 - 2026-12-27
#### Bug Fixes
- (**mesh**) leave a pair one session when dials cross in a handover - (ce6b598) - *Mearman*

- - -

## v11.4.4 - 2026-12-27
#### Bug Fixes
- (**mesh**) introduce a survivor to the new listener over their shared session - (f6ee373) - *Mearman*
- (**mesh**) renew the sessions behind a relay when its uplink is replaced - (6f78c0a) - *Mearman*
- (**mesh**) keep a machine's relay up while its coordinator redials the hub - (5f9f160) - *Mearman*

- - -

## v11.4.3 - 2026-12-27
#### Bug Fixes
- (**mesh**) use the session a pair already has when its peer takes the port - (adc62a6) - *Mearman*
- (**mesh**) keep the port a handover won while a rejoin was binding it - (99b9a86) - *Mearman*
- (**mesh**) keep dialling the coordinator until a node belongs to one - (384120c) - *Mearman*
- (**mesh**) share state over approval-gated links and retry state dials - (142bf4e) - *Mearman*
- (**mesh**) still dial peers that share state only when dialled - (2911b03) - *Mearman*
- (**mesh**) keep approved sessions open through shutdown - (9e946eb) - *Mearman*
- (**mesh**) hold one connection per pair of bridges - (1aec043) - *Mearman*

- - -

## v11.4.2 - 2026-12-27
#### Bug Fixes
- (**hub**) keep waiting for a hub that just failed when woken - (895afa2) - *Mearman*
- (**mesh**) end a room grant before its revocation and those of invitations with the room - (2d3777e) - *Mearman*
- (**mesh**) keep a session routable and its local advert whole between heartbeats - (da23172) - *Mearman*
- (**mesh**) mint account and machine proofs in every bridge - (e5d3f55) - Battlelamb
#### Performance Improvements
- (**mesh**) announce an unchanged advert to the hub once a heartbeat - (1a4b435) - *Mearman*
- (**mesh**) read the hub directory once per gossip frame - (c9e132b) - Battlelamb

- - -

## v11.4.1 - 2026-12-26
#### Bug Fixes
- (**mesh**) dial listed peers on this machine only - (6ec3484) - *Mearman*
- (**mesh**) discover peers by first contact on this machine only - (54e676e) - *Mearman*
- (**mesh**) end every token of a removed member and hold strangers on open listeners - (747400c) - *Mearman*
- (**mesh**) require trust or a grant for relayed requests and membership for room messages - (07a6f7d) - *Mearman*

- - -

## v11.4.0 - 2026-12-22
#### Features
- (**bridges**) deliver mesh events into Codex, and in every tool result - (b395866) - *Mearman*
#### Bug Fixes
- (**claude-code**) restore undelivered pending lines in order, with their wake marker - (8d9bf4a) - *Mearman*
- (**codex**) queue when CODEX_HOME is too long for a socket path - (de77fe3) - *Mearman*
- (**codex**) never write around a live daemon, or hold back unsent events - (8fd54ee) - *Mearman*
- (**codex**) push over the app-server protocol, never on a command line - (55877aa) - *Mearman*
- (**delivery**) offer a repeated request again, and drop stale copies first - (201024e) - *Mearman*
- (**delivery**) remember what was handed over, and evict informational events first - (591d603) - *Mearman*
- (**delivery**) indent a message's later lines so it cannot forge a sender - (c5cf79b) - *Mearman*
- (**delivery**) do not offer a listener's event again from the queue - (f55fb83) - *Mearman*
- (**delivery**) keep events unread until the agent's harness has them - (19d464d) - *Mearman*
- (**setup**) add the server inside an inline mcp_servers value - (9e384fa) - *Mearman*
- (**setup**) edit the Codex config with a TOML parser - (c7c6449) - *Mearman*
- (**setup**) remove only the agent-comms server from the Codex config - (a648268) - *Mearman*
- (**setup**) follow CODEX_HOME, update older entries and keep others' lines - (6ff46ac) - *Mearman*
- (**setup**) forward CODEX_HOME and remove the whole Codex table - (c02c74b) - *Mearman*

- - -

## v11.3.1 - 2026-12-21
#### Bug Fixes
- (**cc-peer**) the default front yields to a session's generic mcp bridge - (7ea2451) - *Mearman*

- - -

## v11.3.0 - 2026-12-18
#### Features
- (**bridge**) add napi-rs host plugins, isomorphic protocol wasm, and pure-rust workspace - (8e23213) - *Mearman*
- (**cli**) implement Phase 1 native bridges, account join, gateway, drain, and session archive - (bb756b5) - *Mearman*
- (**core**) port mesh runtime, MCP, web server, CLI, and cc-peer bridge to Rust - (7c3a2c7) - *Mearman*
#### Bug Fixes
- (**ci**) fix cross-platform tests and prepare Cocogitto release workflow - (8dce81f) - *Mearman*

- - -


## [11.2.0](https://github.com/ExaDev/agent-comms/compare/v11.1.1...v11.2.0) (2026-12-16)

### Features

* **core:** add x-agent-comms extension manifest, protocol crate, and redaction bundle ([#643](https://github.com/ExaDev/agent-comms/issues/643)) ([bb6c5a8](https://github.com/ExaDev/agent-comms/commit/bb6c5a80c188ea0af624b6b60c2038dedfa2830d))

### Build

* **deps:** bump @earendil-works/pi-coding-agent to 1.8.0 and eslint to 10.16.0 ([cdaaf39](https://github.com/ExaDev/agent-comms/commit/cdaaf39734de1b6ef215e64765426ae62f76553c)), references [#557](https://github.com/ExaDev/agent-comms/issues/557) [#559](https://github.com/ExaDev/agent-comms/issues/559)
* **deps:** update serde_json/serde_core lockfile and bump cargo-deny to 0.22.2 ([ae10d20](https://github.com/ExaDev/agent-comms/commit/ae10d2040f6e15453e6d92cca21dad4585d321b9))

## [11.1.1](https://github.com/ExaDev/agent-comms/compare/v11.1.0...v11.1.1) (2026-12-09)

### Build

* **deps:** apply pending npm dependency updates ([e79493d](https://github.com/ExaDev/agent-comms/commit/e79493db7a3903686827db632f099127d2f7c8a0)), references [#465](https://github.com/ExaDev/agent-comms/issues/465) [#465](https://github.com/ExaDev/agent-comms/issues/465) [#457](https://github.com/ExaDev/agent-comms/issues/457) [#461](https://github.com/ExaDev/agent-comms/issues/461) [#557](https://github.com/ExaDev/agent-comms/issues/557) [#558](https://github.com/ExaDev/agent-comms/issues/558) [#559](https://github.com/ExaDev/agent-comms/issues/559) [#457](https://github.com/ExaDev/agent-comms/issues/457) [#461](https://github.com/ExaDev/agent-comms/issues/461) [#465](https://github.com/ExaDev/agent-comms/issues/465) [#557](https://github.com/ExaDev/agent-comms/issues/557) [#558](https://github.com/ExaDev/agent-comms/issues/558)

## [11.1.0](https://github.com/ExaDev/agent-comms/compare/v11.0.0...v11.1.0) (2026-12-09)

### Features

* **bridge:** derive pi tool schema from MCP_TOOL_PARAMS and drop typebox ([1c343a8](https://github.com/ExaDev/agent-comms/commit/1c343a88ecf4f130da1b0658a721407d418cef44)), closes [#455](https://github.com/ExaDev/agent-comms/issues/455) [#619](https://github.com/ExaDev/agent-comms/issues/619)

### Build

* **deps:** bump ExaDev/mcp-registry-publish from 1.0.4 to 1.0.8 ([0f3e03f](https://github.com/ExaDev/agent-comms/commit/0f3e03f9dd55a7118497855313c509b46a631c17)), references [#483](https://github.com/ExaDev/agent-comms/issues/483)

## [11.0.0](https://github.com/ExaDev/agent-comms/compare/v10.1.0...v11.0.0) (2026-12-09)

### ⚠ BREAKING CHANGES

* **tool:** gateway_redeem_connection_code no longer redeems an unsigned code, or a signed
  code with neither publicKey nor fingerprint.
  A caller must pass the signer's publicKey or fingerprint with a signed code, and an unsigned code
  must be redeemed by a person running `agent-comms gateway redeem` in a terminal.

### Features

* **tool:** redeem an unsigned connection code only through a command a person runs ([37388f4](https://github.com/ExaDev/agent-comms/commit/37388f4da4782cfd30353c923082200f5e8fc327))

### Bug Fixes

* **core:** deprioritize off-subnet private relay addresses and exclude failed URLs ([dc5ccd4](https://github.com/ExaDev/agent-comms/commit/dc5ccd4def8fe6d9dbf943e637c6ee28f504043f)), references [#609](https://github.com/ExaDev/agent-comms/issues/609)

## [10.1.0](https://github.com/ExaDev/agent-comms/compare/v10.0.21...v10.1.0) (2026-12-09)

### Features

* **bridge:** mark Claude Code pending events that should wake the session ([cbc3932](https://github.com/ExaDev/agent-comms/commit/cbc39328313ab1209c49ec2ed3e8b11cf87d6720))

### Bug Fixes

* **bridge:** wake an idle Claude Code session for actionable events ([b399b38](https://github.com/ExaDev/agent-comms/commit/b399b385f6a183dfdc268a7180926689f7636806))

### Documentation

* **bridge:** describe how the Claude Code hooks wake an idle session ([0d33ab0](https://github.com/ExaDev/agent-comms/commit/0d33ab06d00ace3358cbd7b5113dc7755432504b))

### Chores

* **deps:** bump rust-toolchain from 1.100.0 to 1.100.1 in /rust ([bc29e8a](https://github.com/ExaDev/agent-comms/commit/bc29e8a79f89ab266b0e599553254c9942fd3f34))
* **deps:** bump taiki-e/install-action from 2.90.2 to 2.90.13 ([2fa3b63](https://github.com/ExaDev/agent-comms/commit/2fa3b637bbf7fa03c9e47279eee643d4c7a2fc5b))

## [10.0.21](https://github.com/ExaDev/agent-comms/compare/v10.0.20...v10.0.21) (2026-12-09)

### Build

* **deps:** bump wire-mesh-core to 4.4.2 ([745abe1](https://github.com/ExaDev/agent-comms/commit/745abe1bc72e83e9f0d47ac7465b00a2922625be))

## [10.0.20](https://github.com/ExaDev/agent-comms/compare/v10.0.19...v10.0.20) (2026-12-09)

### Build

* **deps:** bump wire-mesh-core to 4.4.1 ([2b49931](https://github.com/ExaDev/agent-comms/commit/2b499312b345a56532eeb5398977889006fc484d))

## [10.0.19](https://github.com/ExaDev/agent-comms/compare/v10.0.18...v10.0.19) (2026-12-04)

### Build

* **deps:** bump wire-mesh-core to 4.3.0 ([fc9d4f8](https://github.com/ExaDev/agent-comms/commit/fc9d4f86ed3d26c46b4f85dd44d2726d19c48c44))

## [10.0.18](https://github.com/ExaDev/agent-comms/compare/v10.0.17...v10.0.18) (2026-12-02)

### Bug Fixes

* **bridge:** register the front and bridge peers as non-interactive ([22100a1](https://github.com/ExaDev/agent-comms/commit/22100a18fa6a6115d97fb6945e83992e733d9dc7))

## [10.0.17](https://github.com/ExaDev/agent-comms/compare/v10.0.16...v10.0.17) (2026-12-02)

### Build

* **deps:** bump cc-peer to 1.7.0 ([eb92f44](https://github.com/ExaDev/agent-comms/commit/eb92f44b70ce3d29cc05eaedb3047fcdef0a07bf))

## [10.0.16](https://github.com/ExaDev/agent-comms/compare/v10.0.15...v10.0.16) (2026-11-16)

### Build

* **deps:** bump wire-mesh-core to 4.2.13 ([f35cc8f](https://github.com/ExaDev/agent-comms/commit/f35cc8f26a1229e236b3cf92d5542dcddc6ac77f))

## [10.0.15](https://github.com/ExaDev/agent-comms/compare/v10.0.14...v10.0.15) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.12 ([ba1a0cc](https://github.com/ExaDev/agent-comms/commit/ba1a0cc84dc1f6bef9cba18463c6525527f96ad0))

## [10.0.14](https://github.com/ExaDev/agent-comms/compare/v10.0.13...v10.0.14) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.11 ([d731366](https://github.com/ExaDev/agent-comms/commit/d731366e3f52e920f7259ed519bbe6c6aeed046b))

## [10.0.13](https://github.com/ExaDev/agent-comms/compare/v10.0.12...v10.0.13) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.10 ([c20d79f](https://github.com/ExaDev/agent-comms/commit/c20d79f7cd7389595bdbae36cbfff1d41c698aa0))

## [10.0.12](https://github.com/ExaDev/agent-comms/compare/v10.0.11...v10.0.12) (2026-11-15)

### Tests

* **core:** hold the release of a removed agent's connection bookkeeping by its behaviour ([4fe836f](https://github.com/ExaDev/agent-comms/commit/4fe836f73edd83d71dd69052ee6d1366ddaa9129))

## [10.0.11](https://github.com/ExaDev/agent-comms/compare/v10.0.10...v10.0.11) (2026-11-15)

### Bug Fixes

* **core:** hold a coordinator's state until its claim is accepted, and evict by time offline ([6a6dce2](https://github.com/ExaDev/agent-comms/commit/6a6dce2d8d250cf5e88700ec4c554ff860f78403))
* **core:** keep the offline order true to presence, and count new agents per connection ([94a4995](https://github.com/ExaDev/agent-comms/commit/94a49954fe67b6a8a80ec8a032dc9739f71de689))

## [10.0.10](https://github.com/ExaDev/agent-comms/compare/v10.0.9...v10.0.10) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.9 ([8b97c11](https://github.com/ExaDev/agent-comms/commit/8b97c11b498cb7fba212ead8e0dd98e663beea9b))

## [10.0.9](https://github.com/ExaDev/agent-comms/compare/v10.0.8...v10.0.9) (2026-11-15)

### Bug Fixes

* **core:** keep the intake rules quiet on a healthy mesh and from locking a store out ([810eb2a](https://github.com/ExaDev/agent-comms/commit/810eb2a20e2eaca77d68340b6ca686807f531cc3))
* **core:** take an agent's record only from its own store or the coordinator, and bound intake ([e75f7db](https://github.com/ExaDev/agent-comms/commit/e75f7dbd6d1424d3a03af764e29156d56a46cfa2))

## [10.0.8](https://github.com/ExaDev/agent-comms/compare/v10.0.7...v10.0.8) (2026-11-15)

### Bug Fixes

* **core:** release what a transport keeps per peer when the peer's session ends ([4ccad34](https://github.com/ExaDev/agent-comms/commit/4ccad349043df4022b6fc83407bfd79a7a6a3eae))

## [10.0.7](https://github.com/ExaDev/agent-comms/compare/v10.0.6...v10.0.7) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.8 ([2a927e6](https://github.com/ExaDev/agent-comms/commit/2a927e6069eef6bdeec9151d708a660b3225f783))

## [10.0.6](https://github.com/ExaDev/agent-comms/compare/v10.0.5...v10.0.6) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.7 ([508e8aa](https://github.com/ExaDev/agent-comms/commit/508e8aa9663bc0dae528c7deb2afa89c6c05e9cb))

## [10.0.5](https://github.com/ExaDev/agent-comms/compare/v10.0.4...v10.0.5) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.6 ([217a2a2](https://github.com/ExaDev/agent-comms/commit/217a2a2e6e42973e01ffa521a16def73b1721d59))

## [10.0.4](https://github.com/ExaDev/agent-comms/compare/v10.0.3...v10.0.4) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.5 ([0e3d728](https://github.com/ExaDev/agent-comms/commit/0e3d7287db3aee90307f7095888a2b243fc631bf))

## [10.0.3](https://github.com/ExaDev/agent-comms/compare/v10.0.2...v10.0.3) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.4 ([2b3dc64](https://github.com/ExaDev/agent-comms/commit/2b3dc64a8c1308da0f284fa3eebd462385348c80))

## [10.0.2](https://github.com/ExaDev/agent-comms/compare/v10.0.1...v10.0.2) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.3 ([2e398cb](https://github.com/ExaDev/agent-comms/commit/2e398cb2752ee6feb9938aa330b9224ce77aa274))

## [10.0.1](https://github.com/ExaDev/agent-comms/compare/v10.0.0...v10.0.1) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.2 ([9803358](https://github.com/ExaDev/agent-comms/commit/98033580d0fa105f077a6c33ec5f373a1e406506))

## [10.0.0](https://github.com/ExaDev/agent-comms/compare/v9.1.3...v10.0.0) (2026-11-15)

### ⚠ BREAKING CHANGES

* **bridge:** a browser that used the hosted dashboard with a bridge must pair once, by opening
  the address the bridge prints with /pair on the end and pressing Pair this browser.
  A dashboard released before this change cannot connect to a bridge that has it.
* **bridge:** a hosted dashboard from before this change cannot connect to a bridge with it,
  and a bridge from before it cannot be reached by the hosted dashboard with it. Update both.

### Features

* **bridge:** admit the hosted dashboard only with a per-install pairing secret ([97c55b1](https://github.com/ExaDev/agent-comms/commit/97c55b19dc70172337bf27d0f4bf43709f4c5aca))
* **bridge:** let the hosted dashboard keep and offer a pairing secret ([5a230d8](https://github.com/ExaDev/agent-comms/commit/5a230d883fdf76ebcf54a67208d4ac9257d33059))
* **bridge:** prove the bridge and the dashboard to each other, and end sockets on rotation ([8cc281e](https://github.com/ExaDev/agent-comms/commit/8cc281e1c298ff4499130e0bc38021ab48160b66))

### Bug Fixes

* **bridge:** create the pairing secret before watching its directory ([9bcf2ad](https://github.com/ExaDev/agent-comms/commit/9bcf2ad235ca242642de9b319dd5b4318e26d49a))
* **bridge:** end hosted sockets the moment the pairing secret is replaced ([a266744](https://github.com/ExaDev/agent-comms/commit/a26674401f7825cfe8d948bc691fff2f946cb6c9))
* **bridge:** import the hosted dashboard origin the pairing page check compares against ([9567166](https://github.com/ExaDev/agent-comms/commit/95671668d3c02625d09d5262d2126b9cd8ed359a))
* **bridge:** keep a secret another bridge created while this one was reading ([0a9ad9a](https://github.com/ExaDev/agent-comms/commit/0a9ad9a981e3bb677f33110d25b73a154eacf0cf))
* **bridge:** take the hosted dashboard address from its one definition and test the exchange socket ([bef131b](https://github.com/ExaDev/agent-comms/commit/bef131b1050a6fc50858c79a24ddebb53e7184f1))
* **bridge:** tell a person whose bridge predates pairing to update it ([f6529a0](https://github.com/ExaDev/agent-comms/commit/f6529a0f66cb1185c373aa4fb6985283584d29c4))
* **cli:** restore the executable bit of the command entry point ([288bebf](https://github.com/ExaDev/agent-comms/commit/288bebf50dad9fb40a3436573772b4bd49bc04f6))

### Refactoring

* **bridge:** move the listening-socket binding of the web server to its own module ([5f0b899](https://github.com/ExaDev/agent-comms/commit/5f0b8990ea0e3a8f6b007baba736ab053871d487))

### Documentation

* **bridge:** state that rotation ends hosted sockets when the file is reported replaced ([5c4ba6a](https://github.com/ExaDev/agent-comms/commit/5c4ba6ab32ac336354653f1a40c11ab70018019e))

## [9.1.3](https://github.com/ExaDev/agent-comms/compare/v9.1.2...v9.1.3) (2026-11-15)

### Build

* **deps:** bump wire-mesh-core to 4.2.1 ([4d265d6](https://github.com/ExaDev/agent-comms/commit/4d265d694202409c26850b9180d3e4fea31c779c))

## [9.1.2](https://github.com/ExaDev/agent-comms/compare/v9.1.1...v9.1.2) (2026-11-15)

### Bug Fixes

* **bridge:** answer a malformed, failing or oversized web request instead of ending the process ([02a09ce](https://github.com/ExaDev/agent-comms/commit/02a09ce8e95e7d470a2a8ada8b8dde1472b26bd4))
* **bridge:** answer a web request with fixed text, in bounded time, without reaching object members ([1afea21](https://github.com/ExaDev/agent-comms/commit/1afea21a1741d6efcfc4ad3e4f786ff1f7a96e2a))
* **bridge:** report work a peer started and nothing awaits instead of leaving it unhandled ([3822a64](https://github.com/ExaDev/agent-comms/commit/3822a6445c515823dc010f223c32106b9b84f70d))
* **bridge:** serve a web-console file only when it resolves inside the served directory ([d1b08bf](https://github.com/ExaDev/agent-comms/commit/d1b08bfacf4352ff5e2ecdfc0d17c784edccdb09))
* **core:** bound one WebSocket message to the relay ([f405577](https://github.com/ExaDev/agent-comms/commit/f40557792e629798f18ce6a85a2c435bf611f5c3))
* **core:** give every unauthenticated connection to the relay a deadline ([bb803c9](https://github.com/ExaDev/agent-comms/commit/bb803c9ab0bdd917b664a8bf42928cc75e283baf))
* **core:** keep serving a peer's stream past one item that cannot be handled ([ce43494](https://github.com/ExaDev/agent-comms/commit/ce43494d29cdcfafd469a02c232d9e799ef5bc67))
* **core:** keep the relay's admission deadline until an advert of the connection verifies ([b302680](https://github.com/ExaDev/agent-comms/commit/b302680194b301d3be2657be3ada26a95507ba4c))
* **core:** read every stream a peer feeds with one loop that reports a failing item and goes on ([2046f77](https://github.com/ExaDev/agent-comms/commit/2046f77b62f2dca87bf7e986105a98aa3793c516))
* **tool:** refuse message content over the shared size before sending ([24e3499](https://github.com/ExaDev/agent-comms/commit/24e3499f7d44b72c2ce278fa68b17afc3d565e9d))

### Documentation

* state the web bridge's request limits and the relay's message limit ([11f3061](https://github.com/ExaDev/agent-comms/commit/11f3061c99374d67275ac380e2b27d2032317f98))

### Tests

* **bridge:** exercise the request timeout and a failing mesh graph through the real server ([2055288](https://github.com/ExaDev/agent-comms/commit/20552887c7ad0423226adfe0a56a3e8594df4bc7))
* **bridge:** hold the refusal of a request target that names no URL in the conformance corpus ([ea61063](https://github.com/ExaDev/agent-comms/commit/ea61063e29718cb89cfafb89300e083d24de090a))
* **bridge:** pin the web-console route through the real server ([377fa87](https://github.com/ExaDev/agent-comms/commit/377fa87b6e1415513e7105158c10560dd79a1ce8))
* **core:** drive each consumeEach site with fake sessions and hold the frame limit to its cause ([fce0ea0](https://github.com/ExaDev/agent-comms/commit/fce0ea01e87cc5c9c3ab79b96aa9022760bad872))
* **core:** drive the hub session event loop with a fake session ([c9e1554](https://github.com/ExaDev/agent-comms/commit/c9e15542d55d271c9b229fca5847e668a2f2204e))
* **core:** hold that a verified advert lifts the relay admission deadline ([fe096fa](https://github.com/ExaDev/agent-comms/commit/fe096fa13ba64a6735bc66ff95380d7f1e8bc453))
* **core:** type the relay frame limit test's error collector as mutable ([485e001](https://github.com/ExaDev/agent-comms/commit/485e001ce764b241e741ad02ec32451258876eac))

## [9.1.1](https://github.com/ExaDev/agent-comms/compare/v9.1.0...v9.1.1) (2026-11-15)

### Bug Fixes

* **core:** evaluate a claim held for an absent holder only while its sender is still here ([e81d3d7](https://github.com/ExaDev/agent-comms/commit/e81d3d7ed9302a602c0347e56ca5dc764f8e208f))
* **core:** evaluate a coordinator claim only when its holder is here ([8abcf2c](https://github.com/ExaDev/agent-comms/commit/8abcf2c70f709247ddae387cb10cbe8a450f5c9b))
* **core:** hold the claims waiting for a holder per sender, in the election's order ([520d4e4](https://github.com/ExaDev/agent-comms/commit/520d4e4fbce8f9fe8febc528b911831f8aec27fa))
* **core:** rank waiting coordinator claims as the election does and end them with their sender ([b9703a5](https://github.com/ExaDev/agent-comms/commit/b9703a55b5b76c19b0a07e2eb5bacc1b35b8a5dd))

### Tests

* **core:** observe the evaluation of a held claim whose sender has gone ([2ea8679](https://github.com/ExaDev/agent-comms/commit/2ea8679ded62ee46dcdd4c980944472a1a1c0190))

## [9.1.0](https://github.com/ExaDev/agent-comms/compare/v9.0.15...v9.1.0) (2026-11-14)

### Features

* **core:** report an account ledger log that stays behind an announced head ([e858989](https://github.com/ExaDev/agent-comms/commit/e85898919a47c68ac4da0ad69bc55580e65d2e8b))

### Bug Fixes

* **core:** bound what the ledger gap tracker keeps and prints, and keep running when a round fails ([ec9912b](https://github.com/ExaDev/agent-comms/commit/ec9912b8004372b5a71b2d03a56d320f4163f2f6))
* **core:** count every round this machine reached the account in, and keep what is reported once ([6fac021](https://github.com/ExaDev/agent-comms/commit/6fac021e0f634fb4e9d839fac4a48c6f0990a958))
* **core:** keep counting a round when one device's membership or the hub listing cannot be read ([c429cfc](https://github.com/ExaDev/agent-comms/commit/c429cfc10b82ede96f90998cce6bbdb19aad6a39))

### Build

* **deps:** bump wire-mesh-core to 4.2.0 ([c2399e2](https://github.com/ExaDev/agent-comms/commit/c2399e22b291d33ca8e43aa187c637ab3ee0e740))

## [9.0.15](https://github.com/ExaDev/agent-comms/compare/v9.0.14...v9.0.15) (2026-11-14)

### Bug Fixes

* **scripts:** give the packed install the repository's release-age exclusions ([23e0a7e](https://github.com/ExaDev/agent-comms/commit/23e0a7e2b33cce13ab5609a74698376c7471a19e))

## [9.0.14](https://github.com/ExaDev/agent-comms/compare/v9.0.13...v9.0.14) (2026-11-14)

### Build

* **deps:** bump wire-mesh-core to 4.1.5 ([7b6035e](https://github.com/ExaDev/agent-comms/commit/7b6035e60adcf838e4997311b4b5ea510a766c78))

## [9.0.13](https://github.com/ExaDev/agent-comms/compare/v9.0.12...v9.0.13) (2026-11-14)

### Bug Fixes

* **web:** answer page navigations from the network and give the dashboard page a content security policy ([6fb0425](https://github.com/ExaDev/agent-comms/commit/6fb04258fe201ff014d327a1a297e8694816959d))
* **web:** keep the service worker to its own caches and its own page ([e96f4ab](https://github.com/ExaDev/agent-comms/commit/e96f4ab53c7704430549f54ee7c108ff2c6e2c09))

## [9.0.12](https://github.com/ExaDev/agent-comms/compare/v9.0.11...v9.0.12) (2026-11-14)

### Bug Fixes

* **core:** accept only the key-derivation parameters this build writes in an account bundle ([079c339](https://github.com/ExaDev/agent-comms/commit/079c339ca88e0a0dc1400daa46e2654c1db1feb5))
* **core:** drop a capability request from the pending set when its window has passed ([c8e6c01](https://github.com/ExaDev/agent-comms/commit/c8e6c012c71771b759059a4be3d8ea64c9d8f154))
* **core:** fail a certificate renewal when the file has gone ([bb3a5a6](https://github.com/ExaDev/agent-comms/commit/bb3a5a6143ab8f779ddc05e924bb8abde219959c))
* **core:** keep reading a delivery queue past a file that cannot be parsed ([a16ae3d](https://github.com/ExaDev/agent-comms/commit/a16ae3d276e863a699e9d79c0dda7799c329c8ef))
* **core:** keep the file text out of the error for an unusable identity file ([4f57e64](https://github.com/ExaDev/agent-comms/commit/4f57e64a0ed5bf1398d4bff47d4f4b364b661ddc))
* **core:** load trusted identifiers in lower case so any case finds them ([1fbfff4](https://github.com/ExaDev/agent-comms/commit/1fbfff4dc7c8edd28b979f110403c81da5e1d001))
* **core:** name the write lock uniquely, wait on timers and fail with a typed error ([83a2913](https://github.com/ExaDev/agent-comms/commit/83a2913d2f2ad0a19055f551eda940be9742eac4))
* **core:** refuse a connection code whose expiry does not parse ([737ef2f](https://github.com/ExaDev/agent-comms/commit/737ef2fc1dfc5e4486023eac8377fcfb87b8e3dc))
* **core:** refuse a room.send timestamp outside the range of dates ([ae47501](https://github.com/ExaDev/agent-comms/commit/ae47501c5d6ed520e2cc88dd75dfe088884a077b))
* **core:** refuse a slot identity file that cannot be used instead of replacing it ([ea04894](https://github.com/ExaDev/agent-comms/commit/ea04894bdf61df51a524ec34876db85d15b90ef5))
* **core:** report a delivery file that stays in place once ([ea07a46](https://github.com/ExaDev/agent-comms/commit/ea07a46b55d610c4f215fa6a3e942e942333e859))
* **core:** report a skipped ledger entry as possibly holding a revocation ([dbb5561](https://github.com/ExaDev/agent-comms/commit/dbb55614abcde1500824c7f4573c7fc63450339b))
* **core:** report an undecodable ledger entry with fixed text ([5340f2b](https://github.com/ExaDev/agent-comms/commit/5340f2b4ac8a2215552d18b5a560d1d3c92bb0ef))
* **core:** report an unusable identity file once per store ([01d9420](https://github.com/ExaDev/agent-comms/commit/01d942025e8d468f8308843a84c354976fa88820))
* **core:** require a signature when the redeemer supplies a key or fingerprint ([9bc6185](https://github.com/ExaDev/agent-comms/commit/9bc61857166016516049619ea3af3ecd29d321f1))
* **core:** require full-length authentication tags and ivs in sealed account envelopes ([f33f73d](https://github.com/ExaDev/agent-comms/commit/f33f73d503c437d9402e22f9b701d4a086bac042))
* **core:** serialise read-modify-write of the account and machine identity files ([5610005](https://github.com/ExaDev/agent-comms/commit/5610005b21b78b8a2a2c24e08af9ef85fa349060))
* **core:** serialise writes to a slot file and keep an ephemeral bridge's tokens in memory ([d6d983b](https://github.com/ExaDev/agent-comms/commit/d6d983bf876435ecf3141fd2122f307237b2b656))
* **core:** skip and report an unreadable entry instead of failing the whole ledger ([0c1f837](https://github.com/ExaDev/agent-comms/commit/0c1f83746adfd1d5877e93896dcb80d65ce6451d))
* **core:** take a lock over only when its holder is shown dead ([e08601d](https://github.com/ExaDev/agent-comms/commit/e08601dd3080b26a78cf98215900c8aba1109540))
* **core:** treat a start time that does not parse as the latest, and as old when purging ([58ed1db](https://github.com/ExaDev/agent-comms/commit/58ed1db3e245d9c43a7336b759fa3da6a130858d))
* **core:** validate the key-derivation parameters of an account bundle before use ([7a9045c](https://github.com/ExaDev/agent-comms/commit/7a9045c10ee9f5bcb6afe8bb8a9498aeef3f8dc2))
* **core:** wait for an identity file's write lock on timers wherever the caller is async ([c1a9182](https://github.com/ExaDev/agent-comms/commit/c1a91821c67678e9483df504c81c4f89950c1b9b))

### Documentation

* **tool:** remove spaced double hyphens from comments the earlier changes touched ([faeed90](https://github.com/ExaDev/agent-comms/commit/faeed90a4cc9b639ece8aa8410bc8142d019c032))
* **tool:** state that an unsigned code is a bearer hint, not authentication ([417e8f3](https://github.com/ExaDev/agent-comms/commit/417e8f3ab2a10fc8866e2617cf3a574a44418834))

### Tests

* **core:** pin that asynchronous identity writes wait for a held lock on timers ([cb910f4](https://github.com/ExaDev/agent-comms/commit/cb910f4c2802cf92c34993d469e79afefae7b21a))
* **core:** pin that untrusting an issuer ends admission of a cached verdict ([525e55c](https://github.com/ExaDev/agent-comms/commit/525e55c232dc58cd1b6e16d7645cf0f0f7d7e4a7))
* **core:** pin the fixed report of an undecodable entry received from a peer ([83e9f2a](https://github.com/ExaDev/agent-comms/commit/83e9f2a6e6059e26996b374dffa9788566a4de2c))
* **core:** pin the write lock of every rewrite of an account or machine identity file ([9ca4514](https://github.com/ExaDev/agent-comms/commit/9ca451475b6b4d9682e7c085be654853684fb39d))

## [9.0.11](https://github.com/ExaDev/agent-comms/compare/v9.0.10...v9.0.11) (2026-11-14)

### Bug Fixes

* **build:** leave the dashboard's compiled sources and the vite config out of the package ([ec6e499](https://github.com/ExaDev/agent-comms/commit/ec6e4997ce725b35d53af68609f3b8e4ff5eebf0)), closes [#572](https://github.com/ExaDev/agent-comms/issues/572)
* **build:** publish no compiled tests, and check the packed package ([2dd06b5](https://github.com/ExaDev/agent-comms/commit/2dd06b56a0554b12528036423168433735f1e832)), closes [#567](https://github.com/ExaDev/agent-comms/issues/567)

### Build

* **deps:** bump wire-mesh-core to 4.1.4 ([1327721](https://github.com/ExaDev/agent-comms/commit/132772159055fb824acbe8ec0c49024a0ef5e97b))

## [9.0.10](https://github.com/ExaDev/agent-comms/compare/v9.0.9...v9.0.10) (2026-11-14)

### Bug Fixes

* **web:** bound the event buffer and ids, and back off on a handler that keeps failing ([348a2de](https://github.com/ExaDev/agent-comms/commit/348a2de4a71e1c6799fbcdaa7682dbc9770e5bb9))
* **web:** resume the event stream from a snapshot when the client's id cannot be trusted ([b9fe01e](https://github.com/ExaDev/agent-comms/commit/b9fe01ea34f860a2bcaab68825bac2a5656b1f1c))

### Build

* **deps:** bump wire-mesh-core to 4.1.3 ([f0e1df1](https://github.com/ExaDev/agent-comms/commit/f0e1df196ad6ce06237dc95897f17fe0d5866073))

## [9.0.9](https://github.com/ExaDev/agent-comms/compare/v9.0.8...v9.0.9) (2026-11-14)

### Bug Fixes

* **core:** order names, device ids and timestamps without a locale ([fb94005](https://github.com/ExaDev/agent-comms/commit/fb94005a67039c40d78d7082420344128b92a2b3))

### Build

* **lint:** ban localeCompare in favour of the shared comparators ([f07f8c8](https://github.com/ExaDev/agent-comms/commit/f07f8c8f2d97021270a7429770d1fb335cbdfca4))

## [9.0.8](https://github.com/ExaDev/agent-comms/compare/v9.0.7...v9.0.8) (2026-11-14)

### Build

* **deps:** bump wire-mesh-core to 4.1.2 ([d25df42](https://github.com/ExaDev/agent-comms/commit/d25df4250340ed46050f0a61d9d4f256b510e95c))

## [9.0.7](https://github.com/ExaDev/agent-comms/compare/v9.0.6...v9.0.7) (2026-11-14)

### Build

* **deps:** bump wire-mesh-core to 4.1.1 ([48cb87d](https://github.com/ExaDev/agent-comms/commit/48cb87da8754b786fa6d09223f8e118ab130788b))

## [9.0.6](https://github.com/ExaDev/agent-comms/compare/v9.0.5...v9.0.6) (2026-11-14)

### Tests

* check the key order the corpus README states, in both loaders ([fa5ec1d](https://github.com/ExaDev/agent-comms/commit/fa5ec1d0914fa4bd32e2aeed622af70e7b291c20))
* list the tests kept in TypeScript and hold the list to the test files ([07c81fe](https://github.com/ExaDev/agent-comms/commit/07c81fe2178591392dff0d0c4228aaeb10d1b863))
* scope the kept tests guard by imports, bound corpus nesting and make rust.sh host-independent ([7b86542](https://github.com/ExaDev/agent-comms/commit/7b86542faccbb87c4297c3f00c8f9cd6d7bd3bdb))

## [9.0.5](https://github.com/ExaDev/agent-comms/compare/v9.0.4...v9.0.5) (2026-11-14)

### Bug Fixes

* **web:** end the event pump's wait on disconnect and keep handler failures out of retries ([c1b0ac4](https://github.com/ExaDev/agent-comms/commit/c1b0ac484cb2d021a3a32d97dcfd9ad61d4230f8))
* **web:** wait between retries of the dashboard's event subscription ([bc4684f](https://github.com/ExaDev/agent-comms/commit/bc4684fc0421a51cebff34b30eb955711bc70ec4))

## [9.0.4](https://github.com/ExaDev/agent-comms/compare/v9.0.3...v9.0.4) (2026-11-14)

### Bug Fixes

* **tool:** refuse tool parameters that fail validation instead of running whoami ([23ba2cd](https://github.com/ExaDev/agent-comms/commit/23ba2cd5afffaa6613f5ee317aacceeda205a941))

### Documentation

* state the corpus runners without time-bound wording ([10817c8](https://github.com/ExaDev/agent-comms/commit/10817c84d66286d645add887aa1d5cd9de8b9abd))

### Tests

* count what the corpus runner ran, and hold the aggregate to jobs that always run ([2ff80c2](https://github.com/ExaDev/agent-comms/commit/2ff80c2652f944daf0a041fea16fad0ce774d31f))
* let a validate case assert an issue's code and add the call table for the extension helpers ([4516a15](https://github.com/ExaDev/agent-comms/commit/4516a154236d4521f95693ad4cb45ab40a425d73))
* make both corpus loaders refuse a byte order mark and a line terminator in from ([21ef1d9](https://github.com/ExaDev/agent-comms/commit/21ef1d9c654f30f9f6c74dc6cb76c96e4a61af9d))
* pin UTF-16, non-finite number and extension-helper behaviour in the corpus ([665d974](https://github.com/ExaDev/agent-comms/commit/665d9741a2b5bdf26c213c071074f0b1e2d0ed2a))
* read floats as JSON.parse does, run the pinned toolchain and hold each case to an assertion ([625ca89](https://github.com/ExaDev/agent-comms/commit/625ca8944fda5497bea42e19fc20f7eb15877083))
* run the moved unit tests from the conformance corpus ([1a6c750](https://github.com/ExaDev/agent-comms/commit/1a6c750e2d9ffdd91404d222094f941f5875e3d6))

### Build

* add the Rust workspace, cargo-deny and the conformance corpus with its runners ([4b8a76f](https://github.com/ExaDev/agent-comms/commit/4b8a76f6be68eb060d68221d8b0b7fe6d9c97537))
* deny default features, hold every allowed crate to a reason and deny clippy's defaults ([c094a72](https://github.com/ExaDev/agent-comms/commit/c094a727b7ccc4c86f38958f9c21841f446632ee))
* name the case field skip and write non-finite numbers as $number ([ad47c82](https://github.com/ExaDev/agent-comms/commit/ad47c823c649dba73d20a2c997275dfbe3b03390))

### CI

* aggregate the pull request checks into a Required Checks job ([8f1f039](https://github.com/ExaDev/agent-comms/commit/8f1f039227d9ba022cf11d6f5fd131bd60cb963e))

## [9.0.3](https://github.com/ExaDev/agent-comms/compare/v9.0.2...v9.0.3) (2026-11-14)

### Bug Fixes

* **web:** bind a bridge's web server from the port range the dashboard probes ([b4b8487](https://github.com/ExaDev/agent-comms/commit/b4b8487cb3d53bc5bfa4943eed31a7152a0105eb))
* **web:** refuse a bridge port base that leaves the unprivileged range ([af7d837](https://github.com/ExaDev/agent-comms/commit/af7d837fb56be76b2b9c8b9021674c95276acec1))

## [9.0.2](https://github.com/ExaDev/agent-comms/compare/v9.0.1...v9.0.2) (2026-11-14)

### Tests

* hold the plugin manifest to the one component it means to declare ([030e546](https://github.com/ExaDev/agent-comms/commit/030e5463d3aa1effa63228a64d73fc61503a3c75))

## [9.0.1](https://github.com/ExaDev/agent-comms/compare/v9.0.0...v9.0.1) (2026-11-14)

### Bug Fixes

* **build:** load the plugin hooks once and quote the plugin root ([5995925](https://github.com/ExaDev/agent-comms/commit/59959252143fc28957a23f5077974b67f3f9153e)), references [#470](https://github.com/ExaDev/agent-comms/issues/470)
* **build:** start the project MCP server from the checkout with no absolute path ([c3fbcca](https://github.com/ExaDev/agent-comms/commit/c3fbcca1ca271c5085daaab5421c9344ecf3e8f7)), closes [#534](https://github.com/ExaDev/agent-comms/issues/534)
* **build:** wrap the plugin hooks in the top-level hooks key Claude Code requires ([70c2940](https://github.com/ExaDev/agent-comms/commit/70c2940c9b102865719a323148d2972e20568689)), closes [#470](https://github.com/ExaDev/agent-comms/issues/470)
* **tool:** list lan_web_uis in the MCP tool's action enum ([e6af058](https://github.com/ExaDev/agent-comms/commit/e6af058a8a460215e159f3dd3e1976393d2ed8e6)), closes [#533](https://github.com/ExaDev/agent-comms/issues/533)

### Refactoring

* **bridge:** use a neutral home directory in the project tree example and tests ([d4cfbee](https://github.com/ExaDev/agent-comms/commit/d4cfbee69c21e75aafd62eaaaf1635b2c42d14a7))

## [9.0.0](https://github.com/ExaDev/agent-comms/compare/v8.15.26...v9.0.0) (2026-11-14)

### ⚠ BREAKING CHANGES

* the library entry point no longer exports generateVapidKeys, VapidKeys,
  PushManager, PushSubscription or PushPayload, the web server no longer serves
  GET /api/push/vapid-key, and the web contract no longer has the pushSubscribe and pushUnsubscribe
  procedures.

### Refactoring

* remove the web push path ([06805a2](https://github.com/ExaDev/agent-comms/commit/06805a2aa7bcc7f31632115f914b5c04e12ac328))

## [8.15.26](https://github.com/ExaDev/agent-comms/compare/v8.15.25...v8.15.26) (2026-11-14)

### Build

* **deps:** bump wire-mesh-core to 4.1.0 ([3bca1b7](https://github.com/ExaDev/agent-comms/commit/3bca1b775dbc7f8400b0d9fdbd34d3dec16925a7))

## [8.15.25](https://github.com/ExaDev/agent-comms/compare/v8.15.24...v8.15.25) (2026-11-11)

### Bug Fixes

* find the Claude Code PID when the CLI is the native versioned binary ([51246ff](https://github.com/ExaDev/agent-comms/commit/51246ffd0b235f559217970c01000d388cd73279))

## [8.15.24](https://github.com/ExaDev/agent-comms/compare/v8.15.23...v8.15.24) (2026-11-04)

### Build

* **deps:** bump wire-mesh-core to 4.0.8 ([c9ac8cb](https://github.com/ExaDev/agent-comms/commit/c9ac8cb54e767a016e17064b20a48e04e690fd5a))

## [8.15.23](https://github.com/ExaDev/agent-comms/compare/v8.15.22...v8.15.23) (2026-11-03)

### Bug Fixes

* **bridge:** attach each fronted session once, and detach a late attach ([280d4dc](https://github.com/ExaDev/agent-comms/commit/280d4dc79f644533df4b0ad2941cf951ad37fd3e)), references [#476](https://github.com/ExaDev/agent-comms/issues/476)
* **bridge:** build fronted session stores without a first-contact presence ([e6768fb](https://github.com/ExaDev/agent-comms/commit/e6768fb1988875335b4f983e759af02218b64260)), closes [#476](https://github.com/ExaDev/agent-comms/issues/476)
* **bridge:** shut down a fronted store whose attach or detach fails ([e970426](https://github.com/ExaDev/agent-comms/commit/e970426a7ec7ab36d0861b772a22726716186daf)), references [#476](https://github.com/ExaDev/agent-comms/issues/476)
* **core:** hold at most one beacon socket in the mDNS backend ([173dad2](https://github.com/ExaDev/agent-comms/commit/173dad2aab7b2088cdf1b217b32cb9a97f678810)), references [#476](https://github.com/ExaDev/agent-comms/issues/476)
* **core:** stop discovery backends when a mesh store shuts down ([ff7d171](https://github.com/ExaDev/agent-comms/commit/ff7d17128e578c457ebf213f1fe077e373c1308e)), references [#476](https://github.com/ExaDev/agent-comms/issues/476)

## [8.15.22](https://github.com/ExaDev/agent-comms/compare/v8.15.21...v8.15.22) (2026-10-29)

### Build

* **deps:** bump web-ui-primitives to 1.1.4 ([c8c53f8](https://github.com/ExaDev/agent-comms/commit/c8c53f8594752ed2fb2fbdb422349b27813ca161))

## [8.15.21](https://github.com/ExaDev/agent-comms/compare/v8.15.20...v8.15.21) (2026-10-27)

### Tests

* remove the temporary directories tests create ([c1eb377](https://github.com/ExaDev/agent-comms/commit/c1eb37781e0e274ccb39acfd34628c70bd6482b6)), closes [#462](https://github.com/ExaDev/agent-comms/issues/462)

## [8.15.20](https://github.com/ExaDev/agent-comms/compare/v8.15.19...v8.15.20) (2026-10-27)

### Tests

* count only packet-handling errors in the malformed-packet test ([44478a8](https://github.com/ExaDev/agent-comms/commit/44478a8384062eb8de20ced7fb75ad700b46dff6)), closes [#466](https://github.com/ExaDev/agent-comms/issues/466)

## [8.15.19](https://github.com/ExaDev/agent-comms/compare/v8.15.18...v8.15.19) (2026-10-27)

### Build

* **deps:** bump @orpc/client from 2.0.0-beta.40 to 2.0.0-beta.44 ([1a0e61a](https://github.com/ExaDev/agent-comms/commit/1a0e61a9ae5eb80c4cd55eb010e9fa77051e47d8))

### Chores

* **build:** run only the tests related to a push in the pre-push hook ([0bd23c5](https://github.com/ExaDev/agent-comms/commit/0bd23c5991922b3f04a0b035cba0c17a228b629e)), closes [#463](https://github.com/ExaDev/agent-comms/issues/463)

## [8.15.18](https://github.com/ExaDev/agent-comms/compare/v8.15.17...v8.15.18) (2026-10-22)

### Build

* **deps:** bump @tanstack/react-query from 5.103.2 to 5.104.5 ([eeb1217](https://github.com/ExaDev/agent-comms/commit/eeb1217558b15eec11f408cc6a25fd467f0f0bcb))

## [8.15.17](https://github.com/ExaDev/agent-comms/compare/v8.15.16...v8.15.17) (2026-10-22)

### Build

* **deps:** bump @modelcontextprotocol/sdk ([ce2005a](https://github.com/ExaDev/agent-comms/commit/ce2005aa1a1a60368227078f73687b4a531dd8f2))
* **deps:** bump @orpc/tanstack-query ([951ab23](https://github.com/ExaDev/agent-comms/commit/951ab235d7ebb6407479b80b7f532de3289ae3df))

## [8.15.16](https://github.com/ExaDev/agent-comms/compare/v8.15.15...v8.15.16) (2026-10-22)

### Build

* **deps-dev:** bump vite from 8.3.0 to 8.3.2 ([8bb68be](https://github.com/ExaDev/agent-comms/commit/8bb68be1f737d83cbfe90ee2748cfcb0ff8b7edf))

## [8.15.15](https://github.com/ExaDev/agent-comms/compare/v8.15.14...v8.15.15) (2026-10-22)

### CI

* pin the registry action to the release that retries the version check ([e559deb](https://github.com/ExaDev/agent-comms/commit/e559deb910370ba8e26b602a8d2aa1f6130f7c74))

## [8.15.14](https://github.com/ExaDev/agent-comms/compare/v8.15.13...v8.15.14) (2026-10-22)

### CI

* give the registry job least privilege and pin its action to a commit ([abc6745](https://github.com/ExaDev/agent-comms/commit/abc67457aae0e692586573b6fc25e5230f785a91))
* pin the registry action to the release that logs each retry's cause ([0953d70](https://github.com/ExaDev/agent-comms/commit/0953d7091d3d28238f9e4be383b7054bc2973aac))

## [8.15.13](https://github.com/ExaDev/agent-comms/compare/v8.15.12...v8.15.13) (2026-10-22)

### CI

* publish to the MCP registry with the shared action ([d931157](https://github.com/ExaDev/agent-comms/commit/d93115711e613127aeb18fb50f75ce126ad03633))

## [8.15.12](https://github.com/ExaDev/agent-comms/compare/v8.15.11...v8.15.12) (2026-10-22)

### Documentation

* explain how one pi manifest entry serves both install routes ([561edb0](https://github.com/ExaDev/agent-comms/commit/561edb0fbadf4b048796c47b6242e477573da8ab))

## [8.15.11](https://github.com/ExaDev/agent-comms/compare/v8.15.10...v8.15.11) (2026-10-22)

### Documentation

* explain how one pi manifest entry serves both install routes ([c553bb5](https://github.com/ExaDev/agent-comms/commit/c553bb5e016cd8380df6f659b0ccb5d4fccc0710))

### Tests

* **build:** every extension the pi manifest names ships in the published package ([4ed9a88](https://github.com/ExaDev/agent-comms/commit/4ed9a8848b418c91657cb48fdad648517e8c867f))

## [8.15.10](https://github.com/ExaDev/agent-comms/compare/v8.15.9...v8.15.10) (2026-10-22)

### Bug Fixes

* **bridge:** read the web frontend build on first request instead of at import ([e1af446](https://github.com/ExaDev/agent-comms/commit/e1af4465f720abb6c1c17d4382303e9e7548b63b)), references [#440](https://github.com/ExaDev/agent-comms/issues/440)
* **build:** let the prepare script pass where husky is not installed ([d827457](https://github.com/ExaDev/agent-comms/commit/d827457d2e41bddd61498f5d932e9589d11fa9e5)), references [#440](https://github.com/ExaDev/agent-comms/issues/440)
* **build:** publish the source the pi extension loads ([6963916](https://github.com/ExaDev/agent-comms/commit/6963916d7d6d006ec7d3cc87ad3def0a1a7fe43b)), references [#440](https://github.com/ExaDev/agent-comms/issues/440) [#412](https://github.com/ExaDev/agent-comms/issues/412)

### Documentation

* **build:** describe why the test task depends on the frontend build ([bd6d094](https://github.com/ExaDev/agent-comms/commit/bd6d094610bcc87e743ef1ef14e55c83dd0b4ea5)), references [#440](https://github.com/ExaDev/agent-comms/issues/440)

## [8.15.9](https://github.com/ExaDev/agent-comms/compare/v8.15.8...v8.15.9) (2026-10-22)

### Bug Fixes

* **ci:** run the registry job's own code when backfilling a version ([c9cefd3](https://github.com/ExaDev/agent-comms/commit/c9cefd3b71632d8ab8212b4a08b48ced79d0a5d2))

## [8.15.8](https://github.com/ExaDev/agent-comms/compare/v8.15.7...v8.15.8) (2026-10-22)

### CI

* skip mutation testing on a dispatch that only publishes to the registry ([3c3bc0f](https://github.com/ExaDev/agent-comms/commit/3c3bc0f33706411691b9e5187b799e3e942143b0))

## [8.15.7](https://github.com/ExaDev/agent-comms/compare/v8.15.6...v8.15.7) (2026-10-22)

### Bug Fixes

* **ci:** let the registry job publish a named version's server.json ([e906454](https://github.com/ExaDev/agent-comms/commit/e906454f18278125bc4a87ec5f588e0eb71b4d01))

## [8.15.6](https://github.com/ExaDev/agent-comms/compare/v8.15.5...v8.15.6) (2026-10-22)

### Bug Fixes

* **release:** publish to the MCP registry from its own job ([55a803c](https://github.com/ExaDev/agent-comms/commit/55a803c4ad303bd36ffd043ed4e16fd44778d952))
* **release:** retry the registry publish when its database is out of resources ([78939a4](https://github.com/ExaDev/agent-comms/commit/78939a4236755ab7c669056fa7236003bff54d91))
* **release:** skip a version the MCP registry already lists ([694d80f](https://github.com/ExaDev/agent-comms/commit/694d80f9f134e2f6b3cb93d11699c1633b7fb4cc))

### CI

* skip the npm audit when pnpm/action-setup bootstraps pnpm ([4521f3a](https://github.com/ExaDev/agent-comms/commit/4521f3a40b31e9dab2727ef3b64db46da2903adb))

## [8.15.5](https://github.com/ExaDev/agent-comms/compare/v8.15.4...v8.15.5) (2026-10-21)

### Bug Fixes

* **core:** back off consecutive coordinator takeovers ([712fab3](https://github.com/ExaDev/agent-comms/commit/712fab322d661e0790ab1bf9c0fbcb5317d2ab7f)), references [#438](https://github.com/ExaDev/agent-comms/issues/438)

## [8.15.4](https://github.com/ExaDev/agent-comms/compare/v8.15.3...v8.15.4) (2026-10-21)

### Bug Fixes

* **core:** close a session that opens after the transport began shutting down ([223b63a](https://github.com/ExaDev/agent-comms/commit/223b63ad53d701191b5dd00be6ab5f74b82a4acc)), references [#372](https://github.com/ExaDev/agent-comms/issues/372)
* **core:** release a coordinator port bound after the transport began shutting down ([2ac7d7b](https://github.com/ExaDev/agent-comms/commit/2ac7d7b244f12ee7e454949f73092f0cb0416e5a))

### Tests

* **core:** record the hub failover stores' errors after the helper wires its own logger ([4e7d2a6](https://github.com/ExaDev/agent-comms/commit/4e7d2a6556f86d219bbc5118b1ef76ddcd225304))

## [8.15.3](https://github.com/ExaDev/agent-comms/compare/v8.15.2...v8.15.3) (2026-10-21)

### Bug Fixes

* **build:** commit the files eslint --fix changed, fixed ([3ee9f4c](https://github.com/ExaDev/agent-comms/commit/3ee9f4c2d675e4328356b717cde4e6211048476f))

## [8.15.2](https://github.com/ExaDev/agent-comms/compare/v8.15.1...v8.15.2) (2026-10-21)

### Bug Fixes

* **core:** answer a lagging peer's stale claim once per incumbent ([c074881](https://github.com/ExaDev/agent-comms/commit/c074881cb76590809e73cc49dc22772b971908fa)), references [#434](https://github.com/ExaDev/agent-comms/issues/434)
* **core:** keep at most one coordinator claim queued per session ([01de04b](https://github.com/ExaDev/agent-comms/commit/01de04b27c56c0e93a8e5c593d294b3a136adeb6)), references [#434](https://github.com/ExaDev/agent-comms/issues/434)

### Build

* **deps:** bump wire-mesh-core to 4.0.6 ([69db2a5](https://github.com/ExaDev/agent-comms/commit/69db2a5db2ada0917ede57be0147ad69adae7b98))

## [8.15.1](https://github.com/ExaDev/agent-comms/compare/v8.15.0...v8.15.1) (2026-10-21)

### Performance

* **core:** recheck the shared trust file once per interval, not per read ([0d21103](https://github.com/ExaDev/agent-comms/commit/0d21103041f33fdebb201d190206013cc0fbf53b))

## [8.15.0](https://github.com/ExaDev/agent-comms/compare/v8.14.2...v8.15.0) (2026-10-19)

### Features

* **core:** expose durable room-send options ([2f83f48](https://github.com/ExaDev/agent-comms/commit/2f83f4817cb8fd5c5c3ef09c2834d9faf9851be1))

## [8.14.2](https://github.com/ExaDev/agent-comms/compare/v8.14.1...v8.14.2) (2026-10-19)

### Bug Fixes

* **core:** explain stale-peer and no-network errors instead of raw socket codes ([49c8d73](https://github.com/ExaDev/agent-comms/commit/49c8d73b9dbd7ca2d3c602399256e714362da5a6)), references [#427](https://github.com/ExaDev/agent-comms/issues/427)

## [8.14.1](https://github.com/ExaDev/agent-comms/compare/v8.14.0...v8.14.1) (2026-10-19)

### Build

* **deps:** bump wire-mesh-core to 4.0.5 ([e32e9eb](https://github.com/ExaDev/agent-comms/commit/e32e9ebc5b28e478b1d459ad6a54a2af3c796141))

## [8.14.0](https://github.com/ExaDev/agent-comms/compare/v8.13.21...v8.14.0) (2026-10-19)

### Features

* **core:** support isolated mesh data directories ([dbeccec](https://github.com/ExaDev/agent-comms/commit/dbeccecdc91cedd0899212193511f7e95a862c8a))

### Bug Fixes

* **core:** reject relative mesh data directories ([5109522](https://github.com/ExaDev/agent-comms/commit/510952219e556da1112beac68e170e9d1f7f5ea7))

## [8.13.21](https://github.com/ExaDev/agent-comms/compare/v8.13.20...v8.13.21) (2026-10-19)

### Bug Fixes

* **admission:** remember hub proof verdicts per proof, not per device ([095cd8a](https://github.com/ExaDev/agent-comms/commit/095cd8af96738ec7313aa4b1e3af275c4dd09d62))

## [8.13.20](https://github.com/ExaDev/agent-comms/compare/v8.13.19...v8.13.20) (2026-10-10)

### Build

* **deps:** bump cc-peer to 1.6.8 ([773bcdc](https://github.com/ExaDev/agent-comms/commit/773bcdce402f0255366c44ce4e01a1d340493178))

## [8.13.19](https://github.com/ExaDev/agent-comms/compare/v8.13.18...v8.13.19) (2026-10-10)

### Build

* **deps:** bump cc-peer to 1.6.7 ([671a58a](https://github.com/ExaDev/agent-comms/commit/671a58abe0c0454ef2f0b350b73ecc0c5520f05d))

## [8.13.18](https://github.com/ExaDev/agent-comms/compare/v8.13.17...v8.13.18) (2026-10-10)

### Build

* **deps:** bump wire-mesh-core to 4.0.4 ([9bbf90a](https://github.com/ExaDev/agent-comms/commit/9bbf90a2a5cdcf9eac11d50e18b42d0d80dee5b1))

## [8.13.17](https://github.com/ExaDev/agent-comms/compare/v8.13.16...v8.13.17) (2026-10-10)

### Build

* **deps:** bump cc-peer to 1.6.6 ([03bb741](https://github.com/ExaDev/agent-comms/commit/03bb741707ce66ec0b73f340643bfc4b18f084de))

## [8.13.16](https://github.com/ExaDev/agent-comms/compare/v8.13.15...v8.13.16) (2026-10-06)

### Build

* **deps:** bump cc-peer to 1.6.5 ([f3c6b0d](https://github.com/ExaDev/agent-comms/commit/f3c6b0d647ecbac6d70922625c50bc82a6f374bc))

## [8.13.15](https://github.com/ExaDev/agent-comms/compare/v8.13.14...v8.13.15) (2026-10-06)

### Chores

* upgrade turbo to 2.11.5 and disable agentGuidance ([b1769a8](https://github.com/ExaDev/agent-comms/commit/b1769a8541eb2783344f1c4214bdb22cd8808dab))

## [8.13.14](https://github.com/ExaDev/agent-comms/compare/v8.13.13...v8.13.14) (2026-10-05)

### Build

* **deps:** bump cc-peer to 1.6.4 ([7f81cc3](https://github.com/ExaDev/agent-comms/commit/7f81cc3a970f10b37acc2303f693f2c0a7e566c5))

## [8.13.13](https://github.com/ExaDev/agent-comms/compare/v8.13.12...v8.13.13) (2026-10-04)

### Build

* **deps:** bump web-ui-primitives to 1.1.3 ([e4f742b](https://github.com/ExaDev/agent-comms/commit/e4f742baa0e75f09f743aa36bef8b741b7a2b49d))

## [8.13.12](https://github.com/ExaDev/agent-comms/compare/v8.13.11...v8.13.12) (2026-10-04)

### Build

* **deps:** bump wire-mesh-core to 4.0.3 ([15d0360](https://github.com/ExaDev/agent-comms/commit/15d0360fe8a84d080edc8000fc2755e88cf86125))

## [8.13.11](https://github.com/ExaDev/agent-comms/compare/v8.13.10...v8.13.11) (2026-10-02)

### Build

* **deps:** bump cc-peer to 1.6.3 ([1c954c2](https://github.com/ExaDev/agent-comms/commit/1c954c25d37628f07c636defc2add4a4f71619d5))

## [8.13.10](https://github.com/ExaDev/agent-comms/compare/v8.13.9...v8.13.10) (2026-10-02)

### Documentation

* use the shared badge set and stop rewriting the readme on release ([7a32acf](https://github.com/ExaDev/agent-comms/commit/7a32acf796b21d65d02a7eb102b95f3ef63aa34c))

## [8.13.9](https://github.com/ExaDev/agent-comms/compare/v8.13.8...v8.13.9) (2026-10-02)

### Build

* **deps:** bump cc-peer to 1.6.2 ([e77d776](https://github.com/ExaDev/agent-comms/commit/e77d7768295a6ab82e884ffcd34be31f377efa93))

## [8.13.8](https://github.com/ExaDev/agent-comms/compare/v8.13.7...v8.13.8) (2026-10-02)

### Build

* **deps:** bump web-ui-primitives to 1.1.2 ([ccdbef6](https://github.com/ExaDev/agent-comms/commit/ccdbef6fc4a51de1912df49f348c010e723242ce))

## [8.13.7](https://github.com/ExaDev/agent-comms/compare/v8.13.6...v8.13.7) (2026-10-02)

### Documentation

* drop the blank lines left above the tagline ([6ab1cc1](https://github.com/ExaDev/agent-comms/commit/6ab1cc1ce47e4a1c7c6fa04106be89486098231b))
* place the readme charts after the tagline ([6c37930](https://github.com/ExaDev/agent-comms/commit/6c37930f3f2d3ae0d9dcb33d115efead7e5012ae))

## [8.13.6](https://github.com/ExaDev/agent-comms/compare/v8.13.5...v8.13.6) (2026-10-02)

### Bug Fixes

* **core:** send the agent details request under a capability verb the secure channel can decode ([90b3b44](https://github.com/ExaDev/agent-comms/commit/90b3b44af9e552a6f3eaf80faa8a943102ba4d08))

## [8.13.5](https://github.com/ExaDev/agent-comms/compare/v8.13.4...v8.13.5) (2026-10-02)

### Documentation

* use a transparent background and no logo on the readme charts ([c2f0697](https://github.com/ExaDev/agent-comms/commit/c2f0697b8a9dbf65ddcbcd550e09ff75fd56296c))

## [8.13.4](https://github.com/ExaDev/agent-comms/compare/v8.13.3...v8.13.4) (2026-10-02)

### Documentation

* plot the readme charts on a log scale at a width that sits side by side ([93f6b2a](https://github.com/ExaDev/agent-comms/commit/93f6b2a2f6b96bba6e204324fe3a2ba405c4bfca))

## [8.13.3](https://github.com/ExaDev/agent-comms/compare/v8.13.2...v8.13.3) (2026-10-02)

### Documentation

* add live npm downloads and GitHub stars charts to the readme ([2fe3f6a](https://github.com/ExaDev/agent-comms/commit/2fe3f6a094a6524d3c75ce522af1031778f011d8))
* size the readme charts side by side in light mode ([55deeea](https://github.com/ExaDev/agent-comms/commit/55deeeab81a05309e74004c4540acb670ac309c8))

## [8.13.2](https://github.com/ExaDev/agent-comms/compare/v8.13.1...v8.13.2) (2026-10-02)

### Build

* **deps:** bump wire-mesh-core to 4.0.2 ([7101e68](https://github.com/ExaDev/agent-comms/commit/7101e68e2713f3ca29be8d726b5b1f85288e2092))

## [8.13.1](https://github.com/ExaDev/agent-comms/compare/v8.13.0...v8.13.1) (2026-10-02)

### Build

* **deps:** bump @orpc/client from 2.0.0-beta.35 to 2.0.0-beta.40 ([1f17c75](https://github.com/ExaDev/agent-comms/commit/1f17c75e6f4eb6144bb60695c280fb68aeda9334))

## [8.13.0](https://github.com/ExaDev/agent-comms/compare/v8.12.0...v8.13.0) (2026-10-02)

### Features

* **core:** let AGENT_COMMS_HUB_URL point bridges at a self-hosted hub ([369e7bb](https://github.com/ExaDev/agent-comms/commit/369e7bb8de02853043c43f0d97c2a09b630e092b)), references [#335](https://github.com/ExaDev/agent-comms/issues/335)

### Build

* **deps-dev:** bump @earendil-works/pi-ai from 0.85.1 to 0.87.1 ([37e6a6c](https://github.com/ExaDev/agent-comms/commit/37e6a6c2258a711efd355877ed04c59ab0044398))
* **deps-dev:** bump @types/node from 26.6.1 to 26.6.2 ([cb7b62f](https://github.com/ExaDev/agent-comms/commit/cb7b62f053bef4eb75d14799f38f4833c3783cac))
* **deps:** bump @tanstack/react-query from 5.102.8 to 5.103.2 ([0736753](https://github.com/ExaDev/agent-comms/commit/0736753dc9c0983bebea587a6d865bb19779d092))
* **deps:** bump openpgp from 6.3.1 to 6.3.2 ([5d18288](https://github.com/ExaDev/agent-comms/commit/5d18288dce0aa5972d266bb6566aa6f73800d335))

## [8.12.0](https://github.com/ExaDev/agent-comms/compare/v8.11.0...v8.12.0) (2026-10-02)

### Features

* **core:** answer a trusted peer's ask for a hub-withheld agent's details ([be72111](https://github.com/ExaDev/agent-comms/commit/be7211188e2bafc697e85592c1cc8471db616068))

### Documentation

* add the MIT licence file package.json already declares ([5ad39d7](https://github.com/ExaDev/agent-comms/commit/5ad39d7cf604d49a624957cd6e2454b2ecf8dc8d))

## [8.11.0](https://github.com/ExaDev/agent-comms/compare/v8.10.2...v8.11.0) (2026-10-02)

### Features

* **core:** surface LAN peers' web UI beacons in a lan_web_uis listing ([1c62de2](https://github.com/ExaDev/agent-comms/commit/1c62de2412373ae1526c2c45952a51d60981e296))

## [8.10.2](https://github.com/ExaDev/agent-comms/compare/v8.10.1...v8.10.2) (2026-10-02)

### Build

* **deps:** bump wire-mesh-core to 4.0.1 ([67024c0](https://github.com/ExaDev/agent-comms/commit/67024c014263bfa0808e36986ac6731d359de563))

## [8.10.1](https://github.com/ExaDev/agent-comms/compare/v8.10.0...v8.10.1) (2026-10-02)

### Refactoring

* **bridge:** let a test start the bare command and the claude-code bridge in isolation ([12d0bd4](https://github.com/ExaDev/agent-comms/commit/12d0bd476d243a80034e859e0e9f0b01d5fa6bbd))

### Tests

* **bridge:** cover the bare command and the claude-code bridge in the stdout channel test ([f0d4a45](https://github.com/ExaDev/agent-comms/commit/f0d4a45cf44aac82b01c1443d5ca8d2f20f393cc))

## [8.10.0](https://github.com/ExaDev/agent-comms/compare/v8.9.4...v8.10.0) (2026-10-02)

### Features

* **core:** replicate the account grant ledger through the relay hub ([15222c9](https://github.com/ExaDev/agent-comms/commit/15222c93214d6a74d13a994b96bca301b512acc5))

## [8.9.4](https://github.com/ExaDev/agent-comms/compare/v8.9.3...v8.9.4) (2026-10-02)

### Bug Fixes

* **core:** keep contesting the vacated coordinator port until a successor holds it ([cb290ed](https://github.com/ExaDev/agent-comms/commit/cb290eda99be0bc0754b9b9a3747fb4677df3103))

### Tests

* **core:** report the survivor's own errors when the port rebind wait times out ([90fcf57](https://github.com/ExaDev/agent-comms/commit/90fcf57027d83e487179c34c113a272d7a8366b7))

## [8.9.3](https://github.com/ExaDev/agent-comms/compare/v8.9.2...v8.9.3) (2026-10-02)

### Bug Fixes

* **core:** drop coordinator claims whose term cannot be superseded ([5766555](https://github.com/ExaDev/agent-comms/commit/5766555802a1f883fdd76670b41aed4e338d3cfd))

### Tests

* **bridge:** give every dashboard test its own first-contact port ([d3acc17](https://github.com/ExaDev/agent-comms/commit/d3acc177f539f78054ae2b06bc5ec36e6267198d))
* **core:** give the bridge-mesh init test its own coordinator port ([415861e](https://github.com/ExaDev/agent-comms/commit/415861eddbfb6b9ecc4481b3c3a97574e7984e15))
* **core:** wait for the relayed store's hub session instead of asserting it at once ([a1b46a0](https://github.com/ExaDev/agent-comms/commit/a1b46a0bb9458374a08958cb27aeea7ed56e9d47))

## [8.9.2](https://github.com/ExaDev/agent-comms/compare/v8.9.1...v8.9.2) (2026-10-02)

### Build

* **deps:** bump wire-mesh-core to 3.11.0 ([97d8a8b](https://github.com/ExaDev/agent-comms/commit/97d8a8b6888d36cfa370d30eb233f5676010814c))

## [8.9.1](https://github.com/ExaDev/agent-comms/compare/v8.9.0...v8.9.1) (2026-10-02)

### Tests

* take coordinator ports from freeLocalPort in integration tests ([33dac2a](https://github.com/ExaDev/agent-comms/commit/33dac2add3e7f388dab638d177e00bcd7ff1918a))

## [8.9.0](https://github.com/ExaDev/agent-comms/compare/v8.8.1...v8.9.0) (2026-10-02)

### Features

* **core:** choose the hub session's relay from a ranked set ([53f5573](https://github.com/ExaDev/agent-comms/commit/53f5573b505f21234d783281e9f3334dbfe9ac57))
* **core:** front the served relay's clients over the hub session's uplink ([0d6a824](https://github.com/ExaDev/agent-comms/commit/0d6a8241f30e96c122e37712c76e5cdf4ddd2f75))
* **core:** serve the relay role from the elected coordinator ([a68e725](https://github.com/ExaDev/agent-comms/commit/a68e725d7c294b157734207cd9c078b170b32e41))

### Refactoring

* **core:** build the hosted-room adverts outside the store ([dfea2e0](https://github.com/ExaDev/agent-comms/commit/dfea2e03c85803e9d1cc0231afd7d3b160ee29f3))

### Documentation

* describe the relay fronting its clients over its uplink ([1ee6d5c](https://github.com/ExaDev/agent-comms/commit/1ee6d5c40964c215ef491a18c192424db406ad6e))
* describe the relay set and the relay the coordinator serves ([353cae2](https://github.com/ExaDev/agent-comms/commit/353cae2c0ba652d61f98fa4580afd53bca40e3a8))

### Tests

* **core:** reach a store behind the relay from a device on the public hub ([e60733a](https://github.com/ExaDev/agent-comms/commit/e60733a414dbb6997da64606b405f54e15909b6b))

## [8.8.1](https://github.com/ExaDev/agent-comms/compare/v8.8.0...v8.8.1) (2026-10-02)

### Build

* **deps:** bump wire-mesh-core to 3.10.0 ([1e04188](https://github.com/ExaDev/agent-comms/commit/1e041884aa81b004bedeb8095a46a6dbfab01639))

## [8.8.0](https://github.com/ExaDev/agent-comms/compare/v8.7.0...v8.8.0) (2026-10-02)

### Features

* **core:** seed a petname from the label given when a machine joins ([956d28c](https://github.com/ExaDev/agent-comms/commit/956d28cbd6ba6c0df383d864f3803b8f91f5229b)), closes [#360](https://github.com/ExaDev/agent-comms/issues/360)
* **core:** sign a self display name for the user principal ([5660c4f](https://github.com/ExaDev/agent-comms/commit/5660c4f409090517ec68e8f0e2a78428761bd086)), closes [#359](https://github.com/ExaDev/agent-comms/issues/359)

## [8.7.0](https://github.com/ExaDev/agent-comms/compare/v8.6.2...v8.7.0) (2026-10-02)

### Features

* **core:** replicate the account's grant ledger across machines so a principal spans hosts ([a1608ef](https://github.com/ExaDev/agent-comms/commit/a1608ef9e8c05eb04a62636b49f5c046e812e5c3))

### Refactoring

* **bridge:** drop the unused MCP stdin seam, use the SDK protocol version in tests ([023f0b0](https://github.com/ExaDev/agent-comms/commit/023f0b0121a7c93a862fc4a431e9e8086749f045))

## [8.6.2](https://github.com/ExaDev/agent-comms/compare/v8.6.1...v8.6.2) (2026-10-01)

### Build

* **deps:** bump wire-mesh-core to 3.9.0 ([adf254e](https://github.com/ExaDev/agent-comms/commit/adf254e9b6d3811375a4ae3aca58c11d1a119861))

## [8.6.1](https://github.com/ExaDev/agent-comms/compare/v8.6.0...v8.6.1) (2026-10-01)

### Build

* **deps:** bump wire-mesh-core to 3.7.1 ([967fc76](https://github.com/ExaDev/agent-comms/commit/967fc76df7577b0b78af20aee027133899c929c2))

## [8.6.0](https://github.com/ExaDev/agent-comms/compare/v8.5.0...v8.6.0) (2026-10-01)

### Features

* **bridge:** label the dashboard's mesh graph and trace targets by display name ([524f032](https://github.com/ExaDev/agent-comms/commit/524f032b3b1e915cdb3bafc950effa4415a1d2bc))
* **core:** one display convention for anything named by a device-id ([8d1acdc](https://github.com/ExaDev/agent-comms/commit/8d1acdcc0f5147fbc4e2c8073b5c6c45e78f0e2e))
* **core:** signed machine display names and per-viewer petnames ([a51739e](https://github.com/ExaDev/agent-comms/commit/a51739eb7fa5cbf12696417a09adf428ab906c58)), closes [#345](https://github.com/ExaDev/agent-comms/issues/345)

### Bug Fixes

* **bridge:** refresh the dashboard's display names whenever the mesh graph is refreshed ([5eeaf15](https://github.com/ExaDev/agent-comms/commit/5eeaf15c0edf6253632cb5800bd96a80baf5bf4a))
* **core:** fail loudly on an unreadable petnames file and label only full device-ids ([4299426](https://github.com/ExaDev/agent-comms/commit/429942668d8324e7cfd24f935c9d0f6fa4a586bb))
* **core:** keep control sequences and forged labels out of every displayed name ([578c63d](https://github.com/ExaDev/agent-comms/commit/578c63d54873f08a017a82c0f71b3bcdadbc459d))
* **core:** print names alone beside a full id and align list_agents columns to their content ([3b60039](https://github.com/ExaDev/agent-comms/commit/3b60039ed6e9e7511e887f09fa3c10c4b7dce09a))

### Documentation

* describe how names are refused, escaped and listed beside a full id ([f3941af](https://github.com/ExaDev/agent-comms/commit/f3941afcecf953c456264122b0a030a08bbfc892))

## [8.5.0](https://github.com/ExaDev/agent-comms/compare/v8.4.1...v8.5.0) (2026-10-01)

### Features

* **core:** vouch for every device on a host with a machine identity ([19c2dec](https://github.com/ExaDev/agent-comms/commit/19c2dec1acee659c65463e932087ce070d42fc40)), closes [#343](https://github.com/ExaDev/agent-comms/issues/343)

### Bug Fixes

* **core:** drop a hub-only device from the directory once the trust that admitted it is withdrawn ([618aebb](https://github.com/ExaDev/agent-comms/commit/618aebb8e9da7badebba171cbee80c4a7ca96718))
* **core:** judge every membership proof an advert carries so a device keeps each voucher's record ([8ccc142](https://github.com/ExaDev/agent-comms/commit/8ccc14291010f16b6c07d3b5286ded3acca917ad))
* **core:** load an issuer identity with its owning module's full record guard ([7903eac](https://github.com/ExaDev/agent-comms/commit/7903eac89213c7a5b303c3afced06c6ef72eb9a6))
* **core:** refuse a gateway_trust id that is not a full device-id ([bf7a9d0](https://github.com/ExaDev/agent-comms/commit/bf7a9d03efedc946e3036486170adbe88bfd69ba))
* **core:** report an unidentifiable machine proof instead of failing list_agents ([2576f06](https://github.com/ExaDev/agent-comms/commit/2576f06006bad3edc51169d21c5dba2efed6f83d))
* **core:** write issuer identity files atomically and refuse an unusable one ([f5efa5e](https://github.com/ExaDev/agent-comms/commit/f5efa5edc00088d4dc44565e30081539d489d90d))

### Refactoring

* **core:** share issuer identity persistence between the principal and a new machine identity ([fed059b](https://github.com/ExaDev/agent-comms/commit/fed059b5e8b1655ee2e51eff47aa670784113e88))

### Documentation

* **core:** count trusted machines in the hub session gate ([8cf2576](https://github.com/ExaDev/agent-comms/commit/8cf2576ad5e285fae2bc94c09995a876cae8013c))
* **core:** state that the machine key is per OS account on a host ([ea52fc0](https://github.com/ExaDev/agent-comms/commit/ea52fc02783d20fbf3734fafc717f32bf0761b57))

### Styles

* **core:** keep a single blank line between the transport's election and device fields ([4c843a5](https://github.com/ExaDev/agent-comms/commit/4c843a5ce04fffe974bb8392b25a0430250207ac))
* **core:** punctuate the admitDevice doc comment and a trust test title without dashes ([45dad83](https://github.com/ExaDev/agent-comms/commit/45dad83a203c0a2c332fb592f344816f881578f3))

## [8.4.1](https://github.com/ExaDev/agent-comms/compare/v8.4.0...v8.4.1) (2026-10-01)

### Build

* **deps:** bump wire-mesh-core to 3.6.0 ([babdc4d](https://github.com/ExaDev/agent-comms/commit/babdc4d4e435340278a19433f74028afc2736f1d))

## [8.4.0](https://github.com/ExaDev/agent-comms/compare/v8.3.1...v8.4.0) (2026-10-01)

### Features

* **core:** elect the coordinator role by gossiped claim instead of the port bind ([f87387a](https://github.com/ExaDev/agent-comms/commit/f87387a198860456bc13588fa740e8768299a0e2))

### Bug Fixes

* **bridge:** check Origin for every web client and stop sending wildcard CORS ([35d190b](https://github.com/ExaDev/agent-comms/commit/35d190b6a0b40577f2f82f39a5c48f3894ee4b61))
* **core:** enrol a dialled session in the election only when the address dialled was a loopback one ([adbb8b1](https://github.com/ExaDev/agent-comms/commit/adbb8b18d310550c7249d025bf9c4ba493dddb3b))
* **core:** enrol an accepted session in the election before announcing over it ([c449ffb](https://github.com/ExaDev/agent-comms/commit/c449ffbff2cfec05ea7868162a55d04833ebdaa2))
* **core:** raise an agent's revision wherever it is set offline ([f2ef52b](https://github.com/ExaDev/agent-comms/commit/f2ef52bba810bb8b4d0836fac5cf09c0fc5efbb3))
* **core:** read coordinator claims only while their session is trusted, and announce from both ends ([d1e216e](https://github.com/ExaDev/agent-comms/commit/d1e216e036b3f9121d31d54b8d235f1ef6862535))
* **core:** report a session's presence advert only when it changes ([e2f5e11](https://github.com/ExaDev/agent-comms/commit/e2f5e11a389aed51b0d9446a5d8a3e150418353f))
* **core:** wait for an incumbent before claiming alone, and serialise role transitions ([d142c12](https://github.com/ExaDev/agent-comms/commit/d142c12e6129c95074e5796d6dffb249120e6963))

### Documentation

* **bridge:** replace an em-dash in the web server discovery comment ([6e1f15d](https://github.com/ExaDev/agent-comms/commit/6e1f15d41dc18b30d11e492512db2599df88444f))
* describe the claim wait and which sessions carry coordinator claims ([e6c7e4f](https://github.com/ExaDev/agent-comms/commit/e6c7e4f6667b2f1f75ce7804ae9950d61e783fca))
* separate the elected coordinator role from the well-known port ([99511a8](https://github.com/ExaDev/agent-comms/commit/99511a864ce7160e071a5dcc2c8ff2d1adef86e6))

### Tests

* **bridge:** isolate the oRPC router tests' persisted identity under a per-test home directory ([8b4f1ca](https://github.com/ExaDev/agent-comms/commit/8b4f1ca1b3dc38f7ecddbf2f3f416ab77669413d))
* **core:** cover the elected coordinator role over real sockets ([ff7dd5a](https://github.com/ExaDev/agent-comms/commit/ff7dd5aa65457be47353c49a75f2d467f4323390))

## [8.3.1](https://github.com/ExaDev/agent-comms/compare/v8.3.0...v8.3.1) (2026-10-01)

### Build

* **deps:** bump wire-mesh-core to 3.5.1 ([ded1586](https://github.com/ExaDev/agent-comms/commit/ded15862b2683ff2a37428d0ba6d7aec1777f60c))

## [8.3.0](https://github.com/ExaDev/agent-comms/compare/v8.2.1...v8.3.0) (2026-10-01)

### Features

* **bridge:** advertise the web UI port over the first-contact beacon port without the token ([eca6c95](https://github.com/ExaDev/agent-comms/commit/eca6c95de710998552d09948ce7c871a38b02ac4))
* **bridge:** bind the web server beyond loopback on AGENT_COMMS_WEB_HOST with token-gated access ([8f05dd9](https://github.com/ExaDev/agent-comms/commit/8f05dd9863b72a4ed8d2374475994e2d5752eef9))
* **bridge:** gate non-loopback web requests behind a per-process token with Host and Origin checks ([d9e35ca](https://github.com/ExaDev/agent-comms/commit/d9e35ca41af185f21cc00fb1c4ad67d411dbe318))

### Bug Fixes

* **bridge:** connect at once when a bridge serves the page over the LAN ([3fb8bf7](https://github.com/ExaDev/agent-comms/commit/3fb8bf70f99c7667376f082a922a9df6c49864cf))
* **bridge:** tighten the web access gate for several bridges and every bind spelling ([8a996fa](https://github.com/ExaDev/agent-comms/commit/8a996fa96f136d6d0b18a931bef17b2c7facc74d))
* **bridge:** use the page's own origin for the mesh socket when served over plain http ([1b0ae26](https://github.com/ExaDev/agent-comms/commit/1b0ae26b94f4ba8ac33b207a9974bd626cfc5653))

### Documentation

* state the cleartext and local-proxy limits of LAN exposure ([8469e7b](https://github.com/ExaDev/agent-comms/commit/8469e7b4cb2c5744ed184a91faf6f20da0ddb5f6))

## [8.2.1](https://github.com/ExaDev/agent-comms/compare/v8.2.0...v8.2.1) (2026-10-01)

### Bug Fixes

* **bridge:** write the web UI banner to stderr so MCP stdout carries only JSON-RPC ([550a728](https://github.com/ExaDev/agent-comms/commit/550a728d8d11ec78f26b0500b5453f04bd8a6a3e))

### Refactoring

* **bridge:** print the web UI URL once, from createWebServer ([0b070ec](https://github.com/ExaDev/agent-comms/commit/0b070ec6dafd7fba202402a87a824633eddc42ca))
* **core:** export BridgeMeshOptions from the core index ([4812a41](https://github.com/ExaDev/agent-comms/commit/4812a417e31cd6ab2695f3fe9af7abff42cf4b9a))

### Tests

* **bridge:** give each e2e dashboard its own first-contact port ([77777da](https://github.com/ExaDev/agent-comms/commit/77777da5cd26db454e70d9a2375215e04a0435d9)), closes [#362](https://github.com/ExaDev/agent-comms/issues/362)
* **bridge:** wait for the stderr banner before asserting it in the stdout channel test ([746fe2e](https://github.com/ExaDev/agent-comms/commit/746fe2ebdd9c00d5532ef1ac9af6bc374747ad0c))

## [8.2.0](https://github.com/ExaDev/agent-comms/compare/v8.1.1...v8.2.0) (2026-09-30)

### Features

* **core:** form the mesh without a coordinator through default-on first contact ([11c82d5](https://github.com/ExaDev/agent-comms/commit/11c82d52a41c55772ef9ccef1b07dfabdfdf3a20)), references [#341](https://github.com/ExaDev/agent-comms/issues/341)

### Documentation

* describe first contact without a coordinator ([af1e0c7](https://github.com/ExaDev/agent-comms/commit/af1e0c74e85c5d9074db48d3065ea19b17665463))

## [8.1.1](https://github.com/ExaDev/agent-comms/compare/v8.1.0...v8.1.1) (2026-09-30)

### Build

* **deps:** bump wire-mesh-core to 3.5.0 ([edeef9d](https://github.com/ExaDev/agent-comms/commit/edeef9d87f7667fca5fdd5424fcf1d18169e0e66))

## [8.1.0](https://github.com/ExaDev/agent-comms/compare/v8.0.15...v8.1.0) (2026-09-30)

### Features

* **cli:** serve MCP from a bare agent-comms when stdin is not a terminal ([c6bbc67](https://github.com/ExaDev/agent-comms/commit/c6bbc67db391f8f25451b2d02a85ee933d7b916a))

### Build

* **deps:** bump wire-mesh-core to 3.3.1 ([87c4529](https://github.com/ExaDev/agent-comms/commit/87c452977cb692202a4c11e02db917402497072e))

## [8.0.15](https://github.com/ExaDev/agent-comms/compare/v8.0.14...v8.0.15) (2026-09-29)

### Build

* **deps:** bump wire-mesh-core to 3.3.0 ([dab608e](https://github.com/ExaDev/agent-comms/commit/dab608e3ef777b3a019e084fba2b299d4e2678fb))

## [8.0.14](https://github.com/ExaDev/agent-comms/compare/v8.0.13...v8.0.14) (2026-09-29)

### Build

* **deps:** bump wire-mesh-core to 3.2.0 ([994faba](https://github.com/ExaDev/agent-comms/commit/994faba1bf35b5f4f1bd457cd7d5f93f4ba787bf))

## [8.0.13](https://github.com/ExaDev/agent-comms/compare/v8.0.12...v8.0.13) (2026-09-29)

### Bug Fixes

* **core:** do not wait on a peer's answer to the farewell when shutting down ([60316ce](https://github.com/ExaDev/agent-comms/commit/60316ceb04c4a1d0b8a4020060d8f32c6bf157a7))

### Build

* **deps:** bump wire-mesh-core to 3.0.1 ([1cc03f4](https://github.com/ExaDev/agent-comms/commit/1cc03f45548b570fb1ea89ff557eb671f6f16b0a))
* **deps:** bump wire-mesh-core to 3.1.0 ([26c602c](https://github.com/ExaDev/agent-comms/commit/26c602ca794a281702576ad944635638114c72b6))

## [8.0.12](https://github.com/ExaDev/agent-comms/compare/v8.0.11...v8.0.12) (2026-09-29)

### Build

* **deps:** bump wire-mesh-core to 3.0.0 ([b147f62](https://github.com/ExaDev/agent-comms/commit/b147f625e43087e2ec3c0c6e2d9ca32c6c5c02ef))

## [8.0.11](https://github.com/ExaDev/agent-comms/compare/v8.0.10...v8.0.11) (2026-09-29)

### Tests

* **core:** assert a real hub's clients see no directory, tag or private room ([dd084d7](https://github.com/ExaDev/agent-comms/commit/dd084d7c9fb2e91e8e233b99434c6e78718bc216))

### Build

* **deps:** bump wire-mesh-core to 2.1.0 ([19b3329](https://github.com/ExaDev/agent-comms/commit/19b3329f6f09f6cac2366d9c0b2ea41ac89ff1b5))

## [8.0.10](https://github.com/ExaDev/agent-comms/compare/v8.0.9...v8.0.10) (2026-09-29)

### Bug Fixes

* **core:** publish only what is safe for strangers through a hub ([b8e09b1](https://github.com/ExaDev/agent-comms/commit/b8e09b16ac3978511fc08c2b08c8ef555abbe192))

## [8.0.9](https://github.com/ExaDev/agent-comms/compare/v8.0.8...v8.0.9) (2026-09-29)

### Build

* **deps:** bump wire-mesh-core to 2.0.2 ([e61c261](https://github.com/ExaDev/agent-comms/commit/e61c261fc857b796f36813b7825ac707ee0e6265))

## [8.0.8](https://github.com/ExaDev/agent-comms/compare/v8.0.7...v8.0.8) (2026-09-22)

### Bug Fixes

* **core:** drain in-flight sends before closing a hub dial socket ([8a27ac8](https://github.com/ExaDev/agent-comms/commit/8a27ac893970ffdc5a259af491b2483d91d764ad))

## [8.0.7](https://github.com/ExaDev/agent-comms/compare/v8.0.6...v8.0.7) (2026-09-22)

### Bug Fixes

* **bridge:** route a fronted session's room-message reply back into its room, not a DM to the sender ([8f1bc5d](https://github.com/ExaDev/agent-comms/commit/8f1bc5dbdd03bfdf2a56ac91ecf8af8824fa601a))

## [8.0.6](https://github.com/ExaDev/agent-comms/compare/v8.0.5...v8.0.6) (2026-09-22)

### Build

* **deps-dev:** bump eslint from 10.7.0 to 10.11.0 ([7f0eaed](https://github.com/ExaDev/agent-comms/commit/7f0eaedd5a27650530f829fa486dec47de2654bf))

## [8.0.5](https://github.com/ExaDev/agent-comms/compare/v8.0.4...v8.0.5) (2026-09-22)

### Build

* **deps-dev:** bump typescript-eslint from 8.69.0 to 8.70.0 ([afc8c11](https://github.com/ExaDev/agent-comms/commit/afc8c11170cdc02e59f56aa07868b857ea7582a3))

## [8.0.4](https://github.com/ExaDev/agent-comms/compare/v8.0.3...v8.0.4) (2026-09-22)

### Build

* **deps-dev:** bump conventional-changelog-conventionalcommits ([6827d2e](https://github.com/ExaDev/agent-comms/commit/6827d2e4f14e41555714d4efc3f1da12412bd81e))
* **deps-dev:** bump tsx from 4.23.1 to 4.23.13 ([02be4f0](https://github.com/ExaDev/agent-comms/commit/02be4f07e3350c54ef5ad9e915f2333b816ba5e7))
* **deps:** bump @orpc/tanstack-query ([19c9d49](https://github.com/ExaDev/agent-comms/commit/19c9d4951d532273573cab9b8b10410752b89b3d))

## [8.0.3](https://github.com/ExaDev/agent-comms/compare/v8.0.2...v8.0.3) (2026-09-21)

### Tests

* reproduce a front and its real bridge sharing one identity slot ([8e23c6c](https://github.com/ExaDev/agent-comms/commit/8e23c6cd01793073fc059ce9868039abf04445b9)), references [agent-comms#299](https://github.com/agent-comms/issues/299)

## [8.0.2](https://github.com/ExaDev/agent-comms/compare/v8.0.1...v8.0.2) (2026-09-21)

### Bug Fixes

* **core:** report a gossip-discovered agent offline once its advert has gone stale ([1f25b91](https://github.com/ExaDev/agent-comms/commit/1f25b913a829ba2cc68f6a07a2386b7b7f6e1aa8))

### Refactoring

* **core:** split MeshStoreOptions into its own file ([565f792](https://github.com/ExaDev/agent-comms/commit/565f7925f7dc21831b1182ea54dfe8a4c1e4c010))

### Documentation

* document that a gossip-discovered agent's status goes stale ([a38d67a](https://github.com/ExaDev/agent-comms/commit/a38d67aabb86b128329b3fe4af1288cdad512aa8))

## [8.0.1](https://github.com/ExaDev/agent-comms/compare/v8.0.0...v8.0.1) (2026-09-21)

### Bug Fixes

* **core:** free the coordinator listener before waiting on open sessions to close ([0da6c58](https://github.com/ExaDev/agent-comms/commit/0da6c582f73da7ecd1cbf838f050565004c03f1c))

## [8.0.0](https://github.com/ExaDev/agent-comms/compare/v7.0.0...v8.0.0) (2026-09-21)

### ⚠ BREAKING CHANGES

* **bridge:** tryStartWebServer is removed in favour of tryStartBridgeWebServer(store, harness).

### Features

* **bridge:** serve each bridge's web UI from the bridge's own store ([a60793a](https://github.com/ExaDev/agent-comms/commit/a60793a630a5cfa19167b2f00857c8f969946de3))
* **mesh-store:** let several parties observe delivery events on one store ([3576007](https://github.com/ExaDev/agent-comms/commit/3576007bf1ba945b564d8c3a271b6d40a3917af3))
* **mesh-store:** let several parties observe state patches on one store ([1433754](https://github.com/ExaDev/agent-comms/commit/14337546e92262bfc595844de638954c75189f98))

### Tests

* **mesh-store:** cover patch listeners and bind a free port in the new tests ([7d7ea32](https://github.com/ExaDev/agent-comms/commit/7d7ea32289ff2acadc0ef2182d290db3c5cba18d))

## [7.0.0](https://github.com/ExaDev/agent-comms/compare/v6.0.0...v7.0.0) (2026-09-21)

### ⚠ BREAKING CHANGES

* **core:** MeshTransport.connectHub and disconnectHub are replaced by joinHub, and
  MeshStore contacts no hub unless given a hubUrl.

### Features

* **core:** connect every store to the relay hub itself ([8802722](https://github.com/ExaDev/agent-comms/commit/88027220abaef90527ca9c48e964d195f875b97a))

### Bug Fixes

* **core:** hold a hub session only while the store has something to say ([6cf2fa7](https://github.com/ExaDev/agent-comms/commit/6cf2fa77c1ae7a859a99147fc06e16cd5865a467))

### Documentation

* **core:** describe the hub connection as per store, not per coordinator ([ba41852](https://github.com/ExaDev/agent-comms/commit/ba41852597aa65851ec97e1ffdbf746be3c7e58a))

## [6.0.0](https://github.com/ExaDev/agent-comms/compare/v5.2.5...v6.0.0) (2026-09-21)

### ⚠ BREAKING CHANGES

* **core:** trust recorded in the old per-slot gateway-trust-<harness>--<cwd>.json files is
  not read. Trust each remote device or principal again with gateway_trust.

### Features

* **core:** share one gateway trust list across every store on the machine ([b7663a2](https://github.com/ExaDev/agent-comms/commit/b7663a28ba53630cb64f984577cbb8500c67acb9))

## [5.2.5](https://github.com/ExaDev/agent-comms/compare/v5.2.4...v5.2.5) (2026-09-20)

### Bug Fixes

* **core:** keep a running agent online when a state snapshot carries it as offline ([49e9a93](https://github.com/ExaDev/agent-comms/commit/49e9a9327e6e89482d31f6c50c2b8207bda8636a))

## [5.2.4](https://github.com/ExaDev/agent-comms/compare/v5.2.3...v5.2.4) (2026-09-20)

### Bug Fixes

* **core:** contradict a stale offline report about this store's own running agent ([b6e300f](https://github.com/ExaDev/agent-comms/commit/b6e300f6b3c34b8c728e7c08c314ff1fbdb9bfe5))

## [5.2.3](https://github.com/ExaDev/agent-comms/compare/v5.2.2...v5.2.3) (2026-09-20)

### Build

* **deps:** bump cc-peer to 1.6.1 ([7673976](https://github.com/ExaDev/agent-comms/commit/7673976a23fed38f5571b7540c2df8ace2bd7349))

## [5.2.2](https://github.com/ExaDev/agent-comms/compare/v5.2.1...v5.2.2) (2026-09-20)

### Build

* **deps:** bump wire-mesh-core to 2.0.1 ([a45532b](https://github.com/ExaDev/agent-comms/commit/a45532b9b020091f8e6d130e07172c8bee5e1ac0))

## [5.2.1](https://github.com/ExaDev/agent-comms/compare/v5.2.0...v5.2.1) (2026-09-20)

### Bug Fixes

* **bridge:** deliver a fronted session's DM from the correspondent's alias ([3de7364](https://github.com/ExaDev/agent-comms/commit/3de73645c4315c519090203471211eb6a19ce660))

### Documentation

* describe alias-sender delivery and how to accept inbound messages ([d3f609b](https://github.com/ExaDev/agent-comms/commit/d3f609b7c03273c29ba22c2dcc1c8cc9595c1722))

## [5.2.0](https://github.com/ExaDev/agent-comms/compare/v5.1.0...v5.2.0) (2026-09-20)

### Features

* **core:** report whether a sent message was delivered or only queued ([3de4c88](https://github.com/ExaDev/agent-comms/commit/3de4c8868d3d551f107c0701f5b13cf71ffc0e28))

### Bug Fixes

* **core:** answer no_route when this side has nowhere to send a request ([44ea176](https://github.com/ExaDev/agent-comms/commit/44ea1767c8b7cde66e49d6f68c02ace83cf9459d))
* **core:** only ask for an identity once something is actually queued ([57bab37](https://github.com/ExaDev/agent-comms/commit/57bab3723b1b9f64843c88e7363e56f2f1b8d049))
* **mesh-store:** retry a queued room request when any route to the member appears ([1d5d82d](https://github.com/ExaDev/agent-comms/commit/1d5d82dbc633e8d7c35a310f93bdd516910a40f9))

### Styles

* **core:** wrap two long test assertions ([7196ec8](https://github.com/ExaDev/agent-comms/commit/7196ec8d3dfd6fa2c0c90a504aa31f628edd494c))

### Tests

* **bridge:** assert the web UI names who a delivery status is about ([0db1177](https://github.com/ExaDev/agent-comms/commit/0db1177cd56581b69293adc6a1281bf5e6bd989b))
* **core:** cover the queued-then-delivered DM path end to end ([1459a48](https://github.com/ExaDev/agent-comms/commit/1459a487ec29795ae33bac904f33db2a1375ca06))
* **core:** expect no_route from an untrusted target with no session ([54f0340](https://github.com/ExaDev/agent-comms/commit/54f034070053b87ee28f249d10a105d19330e979))
* **core:** expect the nested delivery union on delivery_status events ([bc8f071](https://github.com/ExaDev/agent-comms/commit/bc8f071014058eb28795f07903a81093e427ca18))

## [5.1.0](https://github.com/ExaDev/agent-comms/compare/v5.0.6...v5.1.0) (2026-09-20)

### Features

* **bridge:** answer termination signals in every bridge, not just two of them ([7772cca](https://github.com/ExaDev/agent-comms/commit/7772cca8e8510818238e28dd3b00200db57a3880))

### Bug Fixes

* **core:** read a hub session's events from one consumer so a close is never missed ([36a746a](https://github.com/ExaDev/agent-comms/commit/36a746ae6881d8a80354143a8ab4eb510f8be78b))
* **mesh-store:** bound the deadline on mesh-state frames and settle a lost coordinator ([0f99514](https://github.com/ExaDev/agent-comms/commit/0f995145c4b1f03498c88fa08d2a2797d85378d2))
* **mesh-store:** race to rebind the coordinator port when the coordinator crashes ([939d058](https://github.com/ExaDev/agent-comms/commit/939d05853360d8554ba661734de51f83cf1f0f86))

### Documentation

* describe what actually happens when the coordinator goes away ([6a706bf](https://github.com/ExaDev/agent-comms/commit/6a706bf43a168b093728dbc778cd2f1f31909216))

## [5.0.6](https://github.com/ExaDev/agent-comms/compare/v5.0.5...v5.0.6) (2026-09-20)

### Build

* **deps:** bump cc-peer to 1.6.0 ([1c71fb4](https://github.com/ExaDev/agent-comms/commit/1c71fb4586ffe0306f7d64a67de360421efde0bb))

## [5.0.5](https://github.com/ExaDev/agent-comms/compare/v5.0.4...v5.0.5) (2026-09-20)

### Build

* **deps:** bump web-ui-primitives to 1.1.1 ([24b9b32](https://github.com/ExaDev/agent-comms/commit/24b9b329ce4dd29d1e3f7b1f9a599b95eee6905d))

## [5.0.4](https://github.com/ExaDev/agent-comms/compare/v5.0.3...v5.0.4) (2026-09-20)

### Build

* **deps-dev:** bump @semantic-release/git from 10.0.1 to 11.0.1 ([2cf35f2](https://github.com/ExaDev/agent-comms/commit/2cf35f284cd1ebf068f6a2da94e23dbcaa7748a1))

## [5.0.3](https://github.com/ExaDev/agent-comms/compare/v5.0.2...v5.0.3) (2026-09-20)

### Tests

* **core:** tear hub tests down in reverse order so the hub outlives its clients ([26a052f](https://github.com/ExaDev/agent-comms/commit/26a052fcc8169bb89cc371787772da13168beba2))

## [5.0.2](https://github.com/ExaDev/agent-comms/compare/v5.0.1...v5.0.2) (2026-09-20)

### Build

* **deps-dev:** bump @commitlint/config-conventional ([7c4917b](https://github.com/ExaDev/agent-comms/commit/7c4917bda9574727e9dde972b5123e84275e4c6f))
* **deps-dev:** bump @playwright/test from 1.61.1 to 1.63.0 ([88d2c65](https://github.com/ExaDev/agent-comms/commit/88d2c656e60339b25ccc051ecd1bb3430c190528))
* **deps-dev:** bump @types/node from 26.1.1 to 26.6.1 ([dd141c7](https://github.com/ExaDev/agent-comms/commit/dd141c7fe9aa6751a4566067bc2e06caddc049af))
* **deps-dev:** bump prettier from 3.9.5 to 3.9.7 ([1309722](https://github.com/ExaDev/agent-comms/commit/130972253d28c5bdb3661ddf66a1efcb66ed90a1))
* **deps:** bump cc-peer to 1.5.3 ([a60067e](https://github.com/ExaDev/agent-comms/commit/a60067ec38e5775eceb1e9be42b6e62a5090f41f))
* **deps:** bump web-ui-primitives to 1.1.0 ([76844f7](https://github.com/ExaDev/agent-comms/commit/76844f749908224240b0b4304478d5446a60b577))

## [5.0.1](https://github.com/ExaDev/agent-comms/compare/v5.0.0...v5.0.1) (2026-09-20)

### Build

* **deps:** bump cc-peer to 1.5.2 ([48d9b15](https://github.com/ExaDev/agent-comms/commit/48d9b150a224c52fec2117aa2c1106972186b801))

### CI

* **deps:** bump sibling packages as soon as they publish ([d26d8e4](https://github.com/ExaDev/agent-comms/commit/d26d8e438cd46649814ccbdff17ce1ea63459b4a))

## [5.0.0](https://github.com/ExaDev/agent-comms/compare/v4.5.2...v5.0.0) (2026-09-20)

### ⚠ BREAKING CHANGES

* **deps:** peers and hubs running wire-mesh-core 1 no longer interoperate with this version.

### Features

* **deps:** require wire-mesh-core 2 and its signed peer adverts ([4370a98](https://github.com/ExaDev/agent-comms/commit/4370a98131c16ce355ce36a8b91c292a0a31d39d))

### Bug Fixes

* **core:** catch a hub up with only the devices this side fronts ([180247d](https://github.com/ExaDev/agent-comms/commit/180247db9f626a17e69d30fdf84a2f95407b8339))

### Documentation

* **core:** describe signed adverts and why a merge and the hub differ on ties ([92ddaf1](https://github.com/ExaDev/agent-comms/commit/92ddaf1244d723c8424eb33d2c2d48b9e8c9e2f4))

### Tests

* **core:** wait for the hub to register a peer before relaying to it ([d568ed4](https://github.com/ExaDev/agent-comms/commit/d568ed46c06867a1a82ff3f8f10ad313d5761526))

## [4.5.2](https://github.com/ExaDev/agent-comms/compare/v4.5.1...v4.5.2) (2026-09-20)

### Refactoring

* **core:** give the room router separate local and relayed entry points ([8c2d9ca](https://github.com/ExaDev/agent-comms/commit/8c2d9caed02ba261b3216d4c81793ba01a952dee))

### Tests

* **core:** send raw legacy frames through a real hub to a trusting peer ([0b0c64e](https://github.com/ExaDev/agent-comms/commit/0b0c64ecabbb3a448a1880b423a6276ec5d48645))

## [4.5.1](https://github.com/ExaDev/agent-comms/compare/v4.5.0...v4.5.1) (2026-09-20)

### Bug Fixes

* **build:** smoke-check the hub with a relayed path.trace ([bfb879a](https://github.com/ExaDev/agent-comms/commit/bfb879a672381e14f874ff383d2d4aa42b692de8))
* **core:** refuse legacy frame requests relayed through a hub ([c8f94f6](https://github.com/ExaDev/agent-comms/commit/c8f94f639d8de80cd34dd8cdac55778547cde4a8))

## [4.5.0](https://github.com/ExaDev/agent-comms/compare/v4.4.0...v4.5.0) (2026-09-20)

### Features

* **core:** trust a principal to cover every device it vouches for ([9ace9d2](https://github.com/ExaDev/agent-comms/commit/9ace9d225d77faf9743dbc7d120c0e283180db9c))

### Bug Fixes

* **core:** bound and harden membership proof admission ([6cdf560](https://github.com/ExaDev/agent-comms/commit/6cdf560bac878cb886c357fc29e05dc7a9d23c99))

### Tests

* **tool:** accept either rejection path for a revoked DM grant ([1fe8057](https://github.com/ExaDev/agent-comms/commit/1fe805717ea610c24e24792e497d912bd97bd3d9))

## [4.4.0](https://github.com/ExaDev/agent-comms/compare/v4.3.0...v4.4.0) (2026-09-19)

### Features

* **tool:** admit a whole user for DMs, and show a user their own principal in whoami ([cf6cd84](https://github.com/ExaDev/agent-comms/commit/cf6cd840c8ae95b6a471555349b8cbd5a6530b7b))

## [4.3.0](https://github.com/ExaDev/agent-comms/compare/v4.2.0...v4.3.0) (2026-09-19)

### Features

* **tool:** add dm_admit, dm_use_grant and dm_revoke for pre-authorised DMs ([f0fe369](https://github.com/ExaDev/agent-comms/commit/f0fe369c63db527e615bd4948d954c4affda3475)), references [agent-comms#162](https://github.com/agent-comms/issues/162)

## [4.2.0](https://github.com/ExaDev/agent-comms/compare/v4.1.10...v4.2.0) (2026-09-19)

### Features

* **bridge:** let a cc-peer session answer a join or DM request ([d496198](https://github.com/ExaDev/agent-comms/commit/d496198b218e4cfed4fbc82751ba4b8e3380b264))

## [4.1.10](https://github.com/ExaDev/agent-comms/compare/v4.1.9...v4.1.10) (2026-09-19)

### Bug Fixes

* **core:** resolve bare room names against gossip-discovered rooms ([406b2ec](https://github.com/ExaDev/agent-comms/commit/406b2ec64cbc2546f0514c58296f7545edfa2c9f))

## [4.1.9](https://github.com/ExaDev/agent-comms/compare/v4.1.8...v4.1.9) (2026-09-19)

### Bug Fixes

* **core:** bound how long a room.join may await a human decision ([f3a246f](https://github.com/ExaDev/agent-comms/commit/f3a246ffd41c6b112f3b383300616a55cd14d2d1))

### Tests

* **core:** find the drained DM by type instead of by position ([ec1f0bc](https://github.com/ExaDev/agent-comms/commit/ec1f0bc2d0ccb901d4bca8418a2fb8ca593c40f4))

### CI

* run the delivery receipt tests ([336e51a](https://github.com/ExaDev/agent-comms/commit/336e51a66424af7ccb3fb4e5f99cecdd3d6960ae))

## [4.1.8](https://github.com/ExaDev/agent-comms/compare/v4.1.7...v4.1.8) (2026-09-19)

### Documentation

* **bridge:** note that Claude Code holds cross-session messages until approved ([73c2ec1](https://github.com/ExaDev/agent-comms/commit/73c2ec1aba08d4c0b420fbcd20cea125a3678af2))

## [4.1.7](https://github.com/ExaDev/agent-comms/compare/v4.1.6...v4.1.7) (2026-09-19)

### Bug Fixes

* **core:** resolve ws-dial send once the frame is flushed and reject on failure ([c1d3ce5](https://github.com/ExaDev/agent-comms/commit/c1d3ce5a3c2dbd6ea312e585afe33b5848b13bc3))

### Refactoring

* **bridge:** drop async from handlers that never await or return a promise ([7505bd3](https://github.com/ExaDev/agent-comms/commit/7505bd39bce962dbdb30e3d723a85c23ebd3a021))

### Tests

* make the ws test connection's send and close reflect real socket completion ([e68a75a](https://github.com/ExaDev/agent-comms/commit/e68a75a14909831e0c5cf0652829f1387c6ef1e5))

## [4.1.6](https://github.com/ExaDev/agent-comms/compare/v4.1.5...v4.1.6) (2026-09-19)

### Build

* **bridge:** build the service worker as an iife to avoid a deprecated Rolldown option ([4e4eaff](https://github.com/ExaDev/agent-comms/commit/4e4eaffce2fb26c1bac81fa1b29aeccd39fc8ecb))

## [4.1.5](https://github.com/ExaDev/agent-comms/compare/v4.1.4...v4.1.5) (2026-09-19)

### CI

* move actions/cache to v6, which runs on Node 24 ([91c9dd8](https://github.com/ExaDev/agent-comms/commit/91c9dd836dece3dd923d8ff75c36fc5cd1631628))

## [4.1.4](https://github.com/ExaDev/agent-comms/compare/v4.1.3...v4.1.4) (2026-09-19)

### Bug Fixes

* **bridge:** report mesh store errors instead of dropping them ([2c42fca](https://github.com/ExaDev/agent-comms/commit/2c42fca39e11c5148c7860ffe4b572912f6c9977))
* **bridge:** share one cc-peer peer between the bridge command and the default front ([1262f5d](https://github.com/ExaDev/agent-comms/commit/1262f5d72791e929807f8451bc0ec54f7435cc16))

## [4.1.3](https://github.com/ExaDev/agent-comms/compare/v4.1.2...v4.1.3) (2026-09-19)

### Bug Fixes

* **core:** re-read the identity file before concluding a concurrent create never happened ([bc6e83b](https://github.com/ExaDev/agent-comms/commit/bc6e83b67cd945387b7c0b803ffad202daecaacc))

## [4.1.2](https://github.com/ExaDev/agent-comms/compare/v4.1.1...v4.1.2) (2026-09-19)

### CI

* pass the exadev GitHub App's client id instead of the deprecated app-id input ([52a4f56](https://github.com/ExaDev/agent-comms/commit/52a4f5629a8423470b012d5d7c209904eba43413))

## [4.1.1](https://github.com/ExaDev/agent-comms/compare/v4.1.0...v4.1.1) (2026-09-19)

### CI

* push the release commit as the exadev GitHub App and gate release on e2e ([40b7817](https://github.com/ExaDev/agent-comms/commit/40b7817b7884aa6461e6ad5ee0f5ebba28fa647e))

## [4.1.0](https://github.com/ExaDev/agent-comms/compare/v4.0.1...v4.1.0) (2026-09-19)

### Features

* **core:** tell an agent when a room join is waiting on its decision ([c68a5e4](https://github.com/ExaDev/agent-comms/commit/c68a5e43e6c9ed0f9cde0780bda395b8a52be80b))

### Bug Fixes

* **core:** request DM access from sendDm when no room:member token is held yet ([05dd97d](https://github.com/ExaDev/agent-comms/commit/05dd97d6d8b0f330ace1b452b07ee04d7b7f0b8b))

### CI

* run the Playwright e2e suite on pull requests and pushes to main ([db38111](https://github.com/ExaDev/agent-comms/commit/db38111d0d1018d18579ab375495e8606c3344f9))

## [4.0.1](https://github.com/ExaDev/agent-comms/compare/v4.0.0...v4.0.1) (2026-09-19)

### Bug Fixes

* **deps:** bump wire-mesh-core to 1.58.4 so a fresh npm install resolves ([812c830](https://github.com/ExaDev/agent-comms/commit/812c8301f53673a483d827401c57730a4bbc0454))

## [4.0.0](https://github.com/ExaDev/agent-comms/compare/v3.34.1...v4.0.0) (2026-09-19)

### ⚠ BREAKING CHANGES

* **deps:** the pi extension and its peerDependencies now name the
  @earendil-works pi packages, so a pi host on the deprecated @mariozechner scope no
  longer satisfies the peer range.

### Documentation

* describe the pi host scope and version the extension requires ([5290da3](https://github.com/ExaDev/agent-comms/commit/5290da3c7ebefec47e99b316497a44d84528e7f7))

### Build

* **deps:** import pi types and helpers from the [@earendil-works](https://github.com/earendil-works) scope ([822e8c5](https://github.com/ExaDev/agent-comms/commit/822e8c532ced3fd1b3eec47638f1cf75f250399e))

## [3.34.1](https://github.com/ExaDev/agent-comms/compare/v3.34.0...v3.34.1) (2026-09-19)

### Tests

* terminate web socket clients before closing the server fixture ([ed94832](https://github.com/ExaDev/agent-comms/commit/ed94832297073eab11f44df6370796bedf1fc2b0))

## [3.34.0](https://github.com/ExaDev/agent-comms/compare/v3.33.3...v3.34.0) (2026-09-19)

### Features

* **build:** recognise a component test kind for React component tests ([65b3683](https://github.com/ExaDev/agent-comms/commit/65b3683cbf1d4239e2bbceae9db68823e7402626))

### Bug Fixes

* **build:** stop this repo's own json/json override from reverting tsconfig.json back off jsonc ([4a3e1ee](https://github.com/ExaDev/agent-comms/commit/4a3e1eed3bc24c8ec70b528c6ebd04d07d09c00b))

### Refactoring

* **cli:** replace remaining trailing optional parameters with options objects ([2ac77ed](https://github.com/ExaDev/agent-comms/commit/2ac77ed87704dd3c7302ecb75cc7a085e9040d93))
* **core:** pass dispatchHubRequest its inputs as an options object ([af17605](https://github.com/ExaDev/agent-comms/commit/af17605367f23fbc9532fdcf7b39036938487b23))
* **core:** pass sendRoomMessage reply, timing and durability hints as an options object ([2ef1963](https://github.com/ExaDev/agent-comms/commit/2ef1963c6369bff42d19376db940f2c5e34df400))
* **core:** take WireMeshTransport and its helpers' optional inputs as options objects ([0712569](https://github.com/ExaDev/agent-comms/commit/0712569c59ccb7da613a2f34a648b991c7ca85ed))
* **mesh-store:** construct MeshStore and the bridge mesh from options objects ([0fe48aa](https://github.com/ExaDev/agent-comms/commit/0fe48aa84af0190074e0755e6e0c695f99be38a2))
* **tool:** construct CommsTool from an options object ([ce03325](https://github.com/ExaDev/agent-comms/commit/ce03325186b54f380d93e7827cf58b378f197cd0))

### Tests

* **core:** assert connectToRemote is called with its options object ([3c4e2df](https://github.com/ExaDev/agent-comms/commit/3c4e2dfbf746ab3a9461f66283e84b5411224a1a))

### Chores

* **build:** apply RFC 8785 canonical JSON formatting ([b559047](https://github.com/ExaDev/agent-comms/commit/b5590476fea3684fa0337d11b0fb8170fa191d46))
* **build:** declare a test kind for every test file exadev/test-file-kind flags ([e80cc0f](https://github.com/ExaDev/agent-comms/commit/e80cc0f9e9820b09029ba07fb19b9a1530476ccc))
* **deps:** bump @exadev/eslint-config to 2.20.1 ([3849a34](https://github.com/ExaDev/agent-comms/commit/3849a34702f54f16b5a589f6f11b795cbc2591af))

## [3.33.3](https://github.com/ExaDev/agent-comms/compare/v3.33.2...v3.33.3) (2026-09-19)

### Bug Fixes

* **bridge:** await close callbacks and export disconnect() from mesh-worker ([625c8fc](https://github.com/ExaDev/agent-comms/commit/625c8fcfeec26315529fe8e6590f1ab72c96e371))
* **build:** configure mutual gateway trust in the production hub smoke check ([d657950](https://github.com/ExaDev/agent-comms/commit/d65795031f0e0de08d414e5b2fb4f6cc7011feed))
* **build:** route pre-push through a single turbo prepush task ([f5a7407](https://github.com/ExaDev/agent-comms/commit/f5a7407eb8523969e22e87093589401cc4bd0aeb))

## [3.33.2](https://github.com/ExaDev/agent-comms/compare/v3.33.1...v3.33.2) (2026-09-19)

### Chores

* exclude wire-mesh-core from the npm minimum-release-age gate ([7c19faa](https://github.com/ExaDev/agent-comms/commit/7c19faaf22926aea5fdf570f32357bb33632aaa8))

## [3.33.1](https://github.com/ExaDev/agent-comms/compare/v3.33.0...v3.33.1) (2026-09-19)

### Bug Fixes

* **bridge:** let a test-constructed controller override its own hub dial ([9f44d1b](https://github.com/ExaDev/agent-comms/commit/9f44d1bbc242a3c4f9eb7aa26ef759673cae7e6a))

### Tests

* **bridge:** stop web bridge integration tests dialling the real production hub ([2ffdb63](https://github.com/ExaDev/agent-comms/commit/2ffdb633d2df9120bf2782525211279c9aa745c8)), references [agent-comms#154](https://github.com/agent-comms/issues/154)

## [3.33.0](https://github.com/ExaDev/agent-comms/compare/v3.32.1...v3.33.0) (2026-09-18)

### Features

* **bridge:** replace duplicated compose rows with web-ui-primitives ([82edda4](https://github.com/ExaDev/agent-comms/commit/82edda4f5af4405400204a1586e0c6620c59cb21))

## [3.32.1](https://github.com/ExaDev/agent-comms/compare/v3.32.0...v3.32.1) (2026-09-18)

### Documentation

* **bridge:** document the web UI's TanStack Query layer ([a91bbc2](https://github.com/ExaDev/agent-comms/commit/a91bbc20dca901a4f7827cd214c6c43f53e73b5e))

## [3.32.0](https://github.com/ExaDev/agent-comms/compare/v3.31.0...v3.32.0) (2026-09-18)

### Features

* **bridge:** cut the web UI's one-shot reads over to TanStack Query ([46f4fa6](https://github.com/ExaDev/agent-comms/commit/46f4fa6035eb5464b61016cbfcb0a3cfcb106260))

## [3.31.0](https://github.com/ExaDev/agent-comms/compare/v3.30.0...v3.31.0) (2026-09-18)

### Features

* **bridge:** proxy the structured one-shot reads through the worker's tab-facing leg ([a33beb6](https://github.com/ExaDev/agent-comms/commit/a33beb61cfdb655ebded055fc1298a7b776c5ba6))

## [3.30.0](https://github.com/ExaDev/agent-comms/compare/v3.29.3...v3.30.0) (2026-09-18)

### Features

* **bridge:** add structured one-shot read procedures to the mesh contract ([8ea1c66](https://github.com/ExaDev/agent-comms/commit/8ea1c66e0ba58820c18690ce749945387062a058))

## [3.29.3](https://github.com/ExaDev/agent-comms/compare/v3.29.2...v3.29.3) (2026-09-18)

### Documentation

* **bridge:** document the web UI's oRPC-based tab/worker/server transport ([5ff8f17](https://github.com/ExaDev/agent-comms/commit/5ff8f172f6732cd17034d830a868a7f84ce26b04))

## [3.29.2](https://github.com/ExaDev/agent-comms/compare/v3.29.1...v3.29.2) (2026-09-18)

### Documentation

* **bridge:** confirm the test suite's own wire-facing parts are current ([f1c5d5f](https://github.com/ExaDev/agent-comms/commit/f1c5d5fe1195076bafcee892b56e4edd10f69e40))

## [3.29.1](https://github.com/ExaDev/agent-comms/compare/v3.29.0...v3.29.1) (2026-09-18)

### Bug Fixes

* **core:** make identity-slot lock acquisition and file writes atomic ([5985ede](https://github.com/ExaDev/agent-comms/commit/5985ede63557cd5559c86852f47c5ddf47c7f38f))

### Tests

* **core:** reproduce two processes racing loadOrCreateIdentity against a fresh identity slot ([8c14dc7](https://github.com/ExaDev/agent-comms/commit/8c14dc7eb9691fd61870924cbe0ae092665cbd24))

## [3.29.0](https://github.com/ExaDev/agent-comms/compare/v3.28.0...v3.29.0) (2026-09-18)

### Features

* **bridge:** retire the legacy chat/mesh sockets, oRPC now owns /ws/mesh ([d80c92a](https://github.com/ExaDev/agent-comms/commit/d80c92aaf5bd30efc71826f40c975fd200d60016))
* **core:** carry this side's own dialled hub address into hub-relayed dispatch ([f788958](https://github.com/ExaDev/agent-comms/commit/f788958159547418afc2980552c98332dc9dbb12))
* **core:** thread a request's own transport origin through RoomVerbHandler dispatch ([c1b3496](https://github.com/ExaDev/agent-comms/commit/c1b34960c8cb530364d9e1c220e5401d984df9b2))

### Bug Fixes

* **bridge:** wire push_subscribe/push_unsubscribe through dispatchAction ([1366efc](https://github.com/ExaDev/agent-comms/commit/1366efc205cf16cbf0bd98b195a1bd00e30520c4))
* **core:** report hubAddress on an incoming hub-relayed path.trace ([07fee03](https://github.com/ExaDev/agent-comms/commit/07fee0367ebdef1f330d9b7e91d43ea68ad71ca3))

## [3.28.0](https://github.com/ExaDev/agent-comms/compare/v3.27.0...v3.28.0) (2026-09-18)

### Features

* **bridge:** cut main.tsx over to meshClient, delete CommsWs entirely ([01c0a0d](https://github.com/ExaDev/agent-comms/commit/01c0a0d87fc1a6b5e8e46640dd65b218c398ede8))

## [3.27.0](https://github.com/ExaDev/agent-comms/compare/v3.26.0...v3.27.0) (2026-09-18)

### Features

* **bridge:** cut mesh-client.ts over to the real oRPC message-port client ([116ee65](https://github.com/ExaDev/agent-comms/commit/116ee65b10629dfb43c51516ffe7d1a8ddd28bd4))

## [3.26.0](https://github.com/ExaDev/agent-comms/compare/v3.25.0...v3.26.0) (2026-09-18)

### Features

* **bridge:** make mesh-worker serve tabs over oRPC too, still dark ([35529cc](https://github.com/ExaDev/agent-comms/commit/35529cc2a9d0eb0818af310f06be2f3b49fd1ea7))

## [3.25.0](https://github.com/ExaDev/agent-comms/compare/v3.24.0...v3.25.0) (2026-09-18)

### Features

* **bridge:** add mesh graph/trace types and REST client to the frontend ([2a03b1b](https://github.com/ExaDev/agent-comms/commit/2a03b1bfc3f4af0ce131ca931018cb907436a6b4))
* **bridge:** render a live mesh connection graph and path-trace view ([3b3a5e0](https://github.com/ExaDev/agent-comms/commit/3b3a5e0d592f43b2f017ace9d1481345f8b8260d))
* **bridge:** serve the mesh's connection graph and path trace over REST ([b7e5915](https://github.com/ExaDev/agent-comms/commit/b7e591533bbb9ff381f8573775932f5ecbd7ef84))

### Bug Fixes

* **core:** include every mesh graph edge endpoint in its own node list ([5bc68f8](https://github.com/ExaDev/agent-comms/commit/5bc68f8ca3e2745e08c8d85d4a8b5302518d2fef))

### Chores

* **deps:** add d3-force for the mesh graph view's layout ([3cd2369](https://github.com/ExaDev/agent-comms/commit/3cd236920f010d34de504a86421c8e6f3e098782))

## [3.24.0](https://github.com/ExaDev/agent-comms/compare/v3.23.0...v3.24.0) (2026-09-18)

### Features

* **bridge:** serve wire-mesh web-console as an opt-in alternate UI ([feb7971](https://github.com/ExaDev/agent-comms/commit/feb797197f117a94010312584913637234b14859))

### Documentation

* **bridge:** document AGENT_COMMS_WEB_CONSOLE_DIST ([2ad972f](https://github.com/ExaDev/agent-comms/commit/2ad972f99a356db7ca0c06f3350c315686014502))

## [3.23.0](https://github.com/ExaDev/agent-comms/compare/v3.22.0...v3.23.0) (2026-09-18)

### Features

* **bridge:** move mesh-worker's upstream connection onto oRPC ([30f2cba](https://github.com/ExaDev/agent-comms/commit/30f2cba3f6a8869663bfbab023a81062de76eb66))

## [3.22.0](https://github.com/ExaDev/agent-comms/compare/v3.21.0...v3.22.0) (2026-09-18)

### Features

* **core:** add mesh graph and trace result types to MeshTransport ([d116642](https://github.com/ExaDev/agent-comms/commit/d1166421b0f69d44bb31da4382debae659035f20))
* **core:** implement mesh_graph/mesh_trace over WireMeshTransport ([c713f3a](https://github.com/ExaDev/agent-comms/commit/c713f3adcd30de0d1f2c89622acc6cc785eb182a)), references [agent-comms#216](https://github.com/agent-comms/issues/216)
* **mesh-store:** delegate meshGraph/meshTrace to the underlying transport ([a643fc2](https://github.com/ExaDev/agent-comms/commit/a643fc290f62848a42ebfc5f322903ce159cae81))
* **tool:** add mesh_graph/mesh_trace CommsTool actions ([984efd9](https://github.com/ExaDev/agent-comms/commit/984efd90cdb545f415ced0b62492ab635a3b423c))
* **web:** implement oRPC router dark-launched on /ws/mesh-orpc ([54c4d01](https://github.com/ExaDev/agent-comms/commit/54c4d0170be36d11626b65b5bd8e9530bbb63dfd))

### Refactoring

* **core:** extract listKnownDevices' array conversion to gossip-directory ([5caba8a](https://github.com/ExaDev/agent-comms/commit/5caba8a036584b68a69961d329efa8bdb3d89ba6))
* **tool:** extract mesh discovery/advertise/listener actions to their own module ([1a253e8](https://github.com/ExaDev/agent-comms/commit/1a253e81c72e0b62fe88fb4a3c3f0afcb748c34a))

### Tests

* cover mesh_graph/mesh_trace end-to-end and at the tool layer ([7ec7bd2](https://github.com/ExaDev/agent-comms/commit/7ec7bd22f4eec7c5680904518e1d21c7629c7ed7))

### Build

* bump wire-mesh-core to 1.58.0 ([21bcafe](https://github.com/ExaDev/agent-comms/commit/21bcafe7d0452660ef7c02ae45f65bc99b76547f)), references [wire-mesh#180](https://github.com/wire-mesh/issues/180) [wire-mesh#181](https://github.com/wire-mesh/issues/181)

## [3.21.0](https://github.com/ExaDev/agent-comms/compare/v3.20.0...v3.21.0) (2026-09-18)

### Features

* **core:** gossip and read back mesh-wide package versions ([042e1fd](https://github.com/ExaDev/agent-comms/commit/042e1fdffb49487f090c63a98bc760ee82a5802b))
* **core:** read this process's own installed wire-mesh-core version ([d4d27c0](https://github.com/ExaDev/agent-comms/commit/d4d27c0444e0723e91bab173e1b8be158ac51cf5))
* **core:** surface package versions in whoami, update, and list_agents ([bfad1e1](https://github.com/ExaDev/agent-comms/commit/bfad1e187f4799bce41910dbaccf26712b86e1fa))
* **web:** add oRPC contract for the browser mesh protocol ([783d6b1](https://github.com/ExaDev/agent-comms/commit/783d6b1befc114297e70f30acfa0e2a43385f2df))

### Bug Fixes

* **bridge:** show a room's plain name instead of its owner-qualified id in the web UI ([b770724](https://github.com/ExaDev/agent-comms/commit/b770724901254caaeb02f867f797e2a5559d72c9))
* **core:** resolve a room's plain local name to its real id before every local room lookup ([79c7f3c](https://github.com/ExaDev/agent-comms/commit/79c7f3c39f3e7208a95a113653f36ff3aa83349b))

### Tests

* **bridge:** account for the owner-qualified room id in ChatArea and deep-link fixtures ([73c7056](https://github.com/ExaDev/agent-comms/commit/73c70563bf735592d7b72d71bc0fcce6e61b4006))
* **core:** cover version gossip, query_version, and formatting ([dda70ae](https://github.com/ExaDev/agent-comms/commit/dda70aef6ccfc796a2427bf971c3a2067e121234))
* **core:** reproduce ROOM_NOT_FOUND when addressing a room by its plain local name ([a601d25](https://github.com/ExaDev/agent-comms/commit/a601d25522ed830ed8a225c471648c6ad0211d4f))

### Chores

* **deps:** bump wire-mesh-core and cc-peer ([2d570cc](https://github.com/ExaDev/agent-comms/commit/2d570cc247f3c6f18a3e531fe5d9b8e8085f36f2))

## [3.20.0](https://github.com/ExaDev/agent-comms/compare/v3.19.0...v3.20.0) (2026-09-18)

### Features

* **bridge:** replace the esbuild frontend build with Vite and vite-plugin-pwa ([24358b8](https://github.com/ExaDev/agent-comms/commit/24358b8c3cf3b7f880d762218d43398ddbde9781))
* **bridge:** rewrite the web frontend UI in React and Mantine ([11c143b](https://github.com/ExaDev/agent-comms/commit/11c143b85a57d4df4d315d4ad5e12fb3773fa3d8))

### Bug Fixes

* **bridge:** destructure the server e2e fixture's first parameter ([2253fcb](https://github.com/ExaDev/agent-comms/commit/2253fcbcb4714bb030396e8a224e4b4689d61e48))
* **bridge:** pin the eslint-plugin-react React version ([b306cef](https://github.com/ExaDev/agent-comms/commit/b306cefbf0a05fcc0544929948d05cda9d3d40d4))
* **bridge:** serve index.html at its own literal path ([3ad7744](https://github.com/ExaDev/agent-comms/commit/3ad774465d2b5a25aa818aaffa3740e1954b01f9))
* **build:** update turbo's build:frontend:run inputs for the Vite config ([0a6e6c8](https://github.com/ExaDev/agent-comms/commit/0a6e6c81e6ba60548bade2292683408d7493f250))

### Refactoring

* **bridge:** give ChatArea a header landmark and disambiguate ARIA labels ([838b1dc](https://github.com/ExaDev/agent-comms/commit/838b1dccfa8ca58a9770fc3c6820eb877fabcaba))
* **bridge:** retire dom.ts, styles.css, and css.d.ts ([6465177](https://github.com/ExaDev/agent-comms/commit/6465177b412d05f777f40caa824ad5d9aa3a0518))

### Tests

* **bridge:** rewrite e2e specs for React and Mantine's rendered markup ([87c2549](https://github.com/ExaDev/agent-comms/commit/87c254938f06f1d41caa7bca10682e15f6a40a98)), references [#sidebar](https://github.com/ExaDev/agent-comms/issues/sidebar) [#header](https://github.com/ExaDev/agent-comms/issues/header) [#input](https://github.com/ExaDev/agent-comms/issues/input)
* **bridge:** rewrite frontend component tests for React and Testing Library ([1991e23](https://github.com/ExaDev/agent-comms/commit/1991e23e214ab3eded37d8c7f9eca58186862cc6))

### Chores

* **bridge:** remove dead escapeHtml, generated-html.ts and unused relay CSS ([0dcfb12](https://github.com/ExaDev/agent-comms/commit/0dcfb12b1d76d867d38f82c3399ef47479519867))
* **bridge:** swap Preact for React 19 and Mantine ([6bdbc4b](https://github.com/ExaDev/agent-comms/commit/6bdbc4b31b364f129e329a8b01919877e053b577))

## [3.19.0](https://github.com/ExaDev/agent-comms/compare/v3.18.0...v3.19.0) (2026-09-18)

### Features

* **build:** wire build/test/typecheck/lint through turbo for content-hash caching ([2d9603d](https://github.com/ExaDev/agent-comms/commit/2d9603d9c3c7d2cc936e22e8724cf843d284f4ba))

### Bug Fixes

* **lint:** lint turbo.json as JSONC instead of strict JSON ([3ce8528](https://github.com/ExaDev/agent-comms/commit/3ce8528a37a3ad41b930134ab17dcc68ae62a476))

### CI

* persist turbo's cache directory across CI runs ([4878bb9](https://github.com/ExaDev/agent-comms/commit/4878bb938f3c9490dda3318cf53e82fa65d66fe5))

## [3.18.0](https://github.com/ExaDev/agent-comms/compare/v3.17.1...v3.18.0) (2026-09-18)

### Features

* **core:** add web_url action reporting a bridge's own web UI address ([a374032](https://github.com/ExaDev/agent-comms/commit/a374032fada5514b184f438d89887153facf8f94))

### Refactoring

* **bridge:** route pi's web_url action through CommsTool ([d022b11](https://github.com/ExaDev/agent-comms/commit/d022b11bd020621767bb2212c401f6684b7ad8fa))

## [3.17.1](https://github.com/ExaDev/agent-comms/compare/v3.17.0...v3.17.1) (2026-09-18)

### Bug Fixes

* **core:** stop gating hub-relayed room-domain verbs behind bare-device trust ([e06c1c1](https://github.com/ExaDev/agent-comms/commit/e06c1c15c6056e59d82d39a643c8eadd518e1d3d)), references [#187](https://github.com/ExaDev/agent-comms/issues/187)

### Tests

* **bridge:** move port-discovery fixture ports out of the OS ephemeral port range ([ef7ee17](https://github.com/ExaDev/agent-comms/commit/ef7ee17d0952f07eead0f0c67bf0465cb9fc8191)), closes [#196](https://github.com/ExaDev/agent-comms/issues/196)
* **core:** prove a hub-relayed room.join reaches human approval untrusted ([ccc8616](https://github.com/ExaDev/agent-comms/commit/ccc86160e79a31263f3f9b60574930b03ab87c64))
* **core:** prove gossip directory-merge accepts a principal-only trust ([bbbdaf6](https://github.com/ExaDev/agent-comms/commit/bbbdaf6a6ac60226b99e036df32db4d3bf82ae0b))

## [3.17.0](https://github.com/ExaDev/agent-comms/compare/v3.16.0...v3.17.0) (2026-09-18)

### Features

* **core:** accept a principal flag on gateway_trust/gateway_untrust ([95f3b91](https://github.com/ExaDev/agent-comms/commit/95f3b9113020e1e1fdf5d3466a8372ae4ef71dd9)), references [agent-comms#187](https://github.com/agent-comms/issues/187)
* **core:** route gateway_trust/gateway_untrust to principal trust ([4fe7469](https://github.com/ExaDev/agent-comms/commit/4fe746953e2c8528933c1f4ed8a6a26756b2e0b6)), closes [#193](https://github.com/ExaDev/agent-comms/issues/193), references [agent-comms#187](https://github.com/agent-comms/issues/187)

### Refactoring

* **core:** split gateway-trust action handlers out of tool.ts ([8e1d3c6](https://github.com/ExaDev/agent-comms/commit/8e1d3c6e988cd671efdd4f5786fba45ecde635c1))

## [3.16.0](https://github.com/ExaDev/agent-comms/compare/v3.15.0...v3.16.0) (2026-09-18)

### Features

* **core:** add ConnectionCodeLedger for connection-code generation and redemption ([a47358f](https://github.com/ExaDev/agent-comms/commit/a47358f376b0574adc40226c9fa0e55ac1d7330b)), references [agent-comms#188](https://github.com/agent-comms/issues/188)
* **core:** add keyserver lookup for a connection code's signing key ([81142ad](https://github.com/ExaDev/agent-comms/commit/81142ad14b89bd39d52435bbccf46d0351350a58)), references [agent-comms#188](https://github.com/agent-comms/issues/188)
* **core:** let a principal delegate a received dm:send grant to its own device ([36456ae](https://github.com/ExaDev/agent-comms/commit/36456aeff2c36e75fb86d0090baa0459f984a2b3))
* **core:** let admitAgentForDm admit a delegable user principal ([3384982](https://github.com/ExaDev/agent-comms/commit/3384982f718f205efbd0d6d92298f90a245ebecf)), references [agent-comms#187](https://github.com/agent-comms/issues/187)
* **core:** let GatewayTrust admit a user principal, not just a bare device ([6025362](https://github.com/ExaDev/agent-comms/commit/60253626782a23ec1d5b1689e202e31a43c0321d))
* **core:** persist a per-slot connection-code ledger ([1320900](https://github.com/ExaDev/agent-comms/commit/13209006a55a2483d6f7b6919d33c1275710a8eb)), references [agent-comms#188](https://github.com/agent-comms/issues/188)
* **core:** wire gateway_generate_connection_code and gateway_redeem_connection_code ([2815ac4](https://github.com/ExaDev/agent-comms/commit/2815ac49f7dd200f2e4da50274dcb7b965cd3cfd))

### Documentation

* document gateway trust and connection codes ([60b8669](https://github.com/ExaDev/agent-comms/commit/60b866922a631d92920f308645ddccdba11c9d1f))

### Styles

* **core:** match prettier's multiline formatting for the gateway-trust object literals ([f45fca8](https://github.com/ExaDev/agent-comms/commit/f45fca8749de884ff21442b5b90fdbc7d712bf9b))

### Tests

* **core:** cover gateway_generate_connection_code and gateway_redeem_connection_code end to end ([c5ba830](https://github.com/ExaDev/agent-comms/commit/c5ba8301ce5ccd1b24b2ff677eebecdca26d4d46))
* **core:** prove a principal's own device auto-admits via a delegated dm:send token ([f1c4da9](https://github.com/ExaDev/agent-comms/commit/f1c4da9dc5492b2f15ac8ac9cb60a5a2f8dee427)), references [agent-comms#187](https://github.com/agent-comms/issues/187)

## [3.15.0](https://github.com/ExaDev/agent-comms/compare/v3.14.0...v3.15.0) (2026-09-18)

### Features

* **core:** let GatewayTrust load and persist its allowlist per bridge slot ([edc40d7](https://github.com/ExaDev/agent-comms/commit/edc40d71950aacbbef782bcc660e5e3619a97df2))
* **core:** persist a slot's trusted-gateway device-id set ([a338522](https://github.com/ExaDev/agent-comms/commit/a338522f6e969708691cecc29ff5b43c21bd66e8))
* **core:** thread the identity slot through to MeshStore's gatewayTrust ([c41ef73](https://github.com/ExaDev/agent-comms/commit/c41ef73efb2e96b81e1c8f66a22b81f7dd8a1baa))

## [3.14.0](https://github.com/ExaDev/agent-comms/compare/v3.13.0...v3.14.0) (2026-09-17)

### Features

* **core:** route hub-relayed requests to the correct local peer via toDevice ([4d64d05](https://github.com/ExaDev/agent-comms/commit/4d64d05433e739b4c3a65fbcfaa54a11fc0859f9))

### Chores

* **deps:** bump wire-mesh-core to 1.48.2 ([0d23e12](https://github.com/ExaDev/agent-comms/commit/0d23e12e05d9f2a1f3448517e1bee92e988d3a11)), references [wire-mesh#175](https://github.com/wire-mesh/issues/175)

## [3.13.0](https://github.com/ExaDev/agent-comms/compare/v3.12.0...v3.13.0) (2026-09-17)

### Features

* **core:** add GatewayTrust, the cross-machine gateway allowlist ([4060f76](https://github.com/ExaDev/agent-comms/commit/4060f7670e98b7f31c87421ccc5d752d98ccaa08))
* **core:** expose gateway trust as gateway_trust/gateway_untrust/gateway_list_trusted tool actions ([703ae00](https://github.com/ExaDev/agent-comms/commit/703ae00da078c4436a617a3859d9c86ae2aa2355))
* **core:** gate hub gossip forwarding on gateway trust ([3f2b7c7](https://github.com/ExaDev/agent-comms/commit/3f2b7c7cdfeea81007e3ef483792db5a84bcc733))
* **core:** gate hub session dispatch and directory merge on gateway trust ([f11f82e](https://github.com/ExaDev/agent-comms/commit/f11f82e25d69e13e91cd02416c89b6d02a0bc801))
* **core:** wire GatewayTrust through MeshStore and WireMeshTransport ([3e63783](https://github.com/ExaDev/agent-comms/commit/3e63783f355e656d1395b2a12f72f3e605614911))

### Bug Fixes

* **core:** gate readvertiseGossip's own hub-directed self-advert on gateway trust ([e75ef0b](https://github.com/ExaDev/agent-comms/commit/e75ef0b64a4b31765d2624f72e4764acdecbd91d))

### Documentation

* **core:** escape angle-bracket type refs in GatewayTrust doc comments ([ae74011](https://github.com/ExaDev/agent-comms/commit/ae74011ed1e036acc19d623db005cfe617895342))

### Styles

* **core:** apply eslint/prettier autofix to hub-forwarding.test.ts ([48a0fd5](https://github.com/ExaDev/agent-comms/commit/48a0fd5f3556f0f7d8fa39c02c743c72838edd21))

### Tests

* **core:** cover sendRoomRequest's gateway-trust gate in its own file ([c5a377a](https://github.com/ExaDev/agent-comms/commit/c5a377a87f6b79277c40e9e76ede6f6fc78c2347))
* **core:** establish mutual gateway trust in hub-session integration tests ([fb2f5d1](https://github.com/ExaDev/agent-comms/commit/fb2f5d18de7e16732cb1eea03dcacb4588e6ad0d)), references [agent-comms#156](https://github.com/agent-comms/issues/156) [#169](https://github.com/ExaDev/agent-comms/issues/169)
* **core:** prove gateway trust's deny-by-default posture end to end ([7559c21](https://github.com/ExaDev/agent-comms/commit/7559c212cca909b1e3ec43d799340fa9370f70a1))
* **core:** trust remote devices explicitly in gateway forwarding tests ([685b754](https://github.com/ExaDev/agent-comms/commit/685b75481dc7e0d862c86c51ff60060cb18479ab)), references [agent-comms#156](https://github.com/agent-comms/issues/156)

## [3.12.0](https://github.com/ExaDev/agent-comms/compare/v3.11.0...v3.12.0) (2026-09-17)

### Features

* **bridge:** add reply-alias name derivation and directory ([832e5c0](https://github.com/ExaDev/agent-comms/commit/832e5c05080c8d5b44be5e137e836f0b6d6459fa))
* **bridge:** construct the shared AliasPool for the default front ([ca208f5](https://github.com/ExaDev/agent-comms/commit/ca208f5758b8524297ab1ca6c33d0b8a96232997))
* **bridge:** route alias replies through the front controller ([cb4c956](https://github.com/ExaDev/agent-comms/commit/cb4c9565bf9484e429b9811b1e124c80c2b2c2a4))
* **bridge:** wire reply aliases into the fronted-session relay ([bee76d5](https://github.com/ExaDev/agent-comms/commit/bee76d5798676d96abab7d97311d119cb51d2fff))

### Documentation

* document the reply half of the default cc-peer front ([55e5add](https://github.com/ExaDev/agent-comms/commit/55e5adde54a9fff725514ca209f193c38e2e4451))

### Chores

* **deps:** bump cc-peer to 1.4.1 for the alias-pool subpath ([738e7d5](https://github.com/ExaDev/agent-comms/commit/738e7d58856e78c9e1d4c2cc4ead1aa3b8be223a)), references [agent-comms#158](https://github.com/agent-comms/issues/158) [agent-comms#40](https://github.com/agent-comms/issues/40)

## [3.11.0](https://github.com/ExaDev/agent-comms/compare/v3.10.0...v3.11.0) (2026-09-17)

### Features

* **core:** add CapabilityAskAdmission for the ask tier's held-open capability requests ([cfb1a6b](https://github.com/ExaDev/agent-comms/commit/cfb1a6b6d5b690d0942fdc355912cd72b7885df5))
* **core:** surface capability_request events and the accept/reject/pending actions ([84b5d7c](https://github.com/ExaDev/agent-comms/commit/84b5d7c7cc19bcfcbd1361d1af1bea6bb99f1d2b))
* **release:** retry connection-level and expired-JWT MCP publish failures ([9629703](https://github.com/ExaDev/agent-comms/commit/9629703d7d7cc8d95bf51385057d9578ae9b3cc0))

### Bug Fixes

* **release:** re-login before each MCP registry publish retry ([9f77176](https://github.com/ExaDev/agent-comms/commit/9f7717619a54fe9aad65b106a31f6ded3bad1776))

## [3.10.0](https://github.com/ExaDev/agent-comms/compare/v3.9.0...v3.10.0) (2026-09-17)

### Features

* **core:** add PeerLifecycle.sendCoordinatorHandover ([47824d8](https://github.com/ExaDev/agent-comms/commit/47824d8a6119985a45aa30df16c6fbbad73cd373))
* **core:** forward gossip and room-domain requests between the local mesh and the hub ([5f0dfba](https://github.com/ExaDev/agent-comms/commit/5f0dfbaa787e868571b96657c199d05e50de5be2)), references [agent-comms#154](https://github.com/agent-comms/issues/154)
* **core:** gate DM admission on a user-issued dm:send capability ([b61348c](https://github.com/ExaDev/agent-comms/commit/b61348c13869cde621497e4c85a770f0a7a7210b))
* **core:** persist issued dm:send grants on the user principal ([2df7a33](https://github.com/ExaDev/agent-comms/commit/2df7a3301537a3b33c04255c45bc22425ce47da5))
* **core:** resolve gossip-discovered agents in getAgent and sendDm ([50af385](https://github.com/ExaDev/agent-comms/commit/50af385d0c9115379ba4e849a1eb6370190d746c)), references [agent-comms#155](https://github.com/agent-comms/issues/155)
* **core:** thread the user principal identity through MeshStoreIdentity ([1a32c68](https://github.com/ExaDev/agent-comms/commit/1a32c68d32b00bed2dde1345dd8450e9f351614c)), references [agent-comms#160](https://github.com/agent-comms/issues/160) [agent-comms#162](https://github.com/agent-comms/issues/162)
* **core:** verify dm:send capability tokens against the user principal ([62ceb84](https://github.com/ExaDev/agent-comms/commit/62ceb8484b44bdab48b45dfb7614caaf2e34811a))
* **core:** wire graceful coordinator handover into MeshStore.shutdown ([afd98f6](https://github.com/ExaDev/agent-comms/commit/afd98f662696d8ab8b3ed1d41f9e662bf7d74d34))

### Bug Fixes

* **core:** retry becomeCoordinator's bind after EADDRINUSE ([0d6cd6f](https://github.com/ExaDev/agent-comms/commit/0d6cd6f6642ae1d02c8af5b940d06bb34490a66c)), references [agent-comms#170](https://github.com/agent-comms/issues/170)

### Refactoring

* **core:** avoid a redundant array copy in sendCoordinatorHandover ([a332021](https://github.com/ExaDev/agent-comms/commit/a33202199da8267dd825546aded5eccba13e846f))

### Styles

* **core:** reformat isStoredUserIdentity's issuedDeviceGrants check ([1896ff4](https://github.com/ExaDev/agent-comms/commit/1896ff4b3e6d226533d499f21b13dce573979c0e))

### Tests

* **core:** cover gateway forwarding end to end over a real relay hub ([7f98815](https://github.com/ExaDev/agent-comms/commit/7f988151a2aa5dbc0fcdb55bbba4064113b5685b)), references [agent-comms#155](https://github.com/agent-comms/issues/155)
* **core:** randomise mesh-e2e's coordinator port ([bed922e](https://github.com/ExaDev/agent-comms/commit/bed922eacf61a02684ea40913ea9bddbfb671842))

## [3.9.0](https://github.com/ExaDev/agent-comms/compare/v3.8.0...v3.9.0) (2026-09-17)

### Features

* **bridges:** wire the default cc-peer front into every real bridge entry point ([4bb8def](https://github.com/ExaDev/agent-comms/commit/4bb8def55a924bf7ecd62c365ded75bb35ebf9a6))
* **cc-peer:** add DI-testable relay wiring for one fronted session ([7113949](https://github.com/ExaDev/agent-comms/commit/7113949b5968e94d02eb9e4d940908d1a6bc2039))
* **cc-peer:** add pure roster-selection and inbound-routing logic for the default front ([84b058d](https://github.com/ExaDev/agent-comms/commit/84b058d2d1f0b4e3620ebcb8bfed1baa4340eba5)), references [agent-comms#157](https://github.com/agent-comms/issues/157)
* **cc-peer:** add the coordinator-only periodic front controller ([d739908](https://github.com/ExaDev/agent-comms/commit/d739908fbd133ba0197cc9c2b3724418236cfefc))
* **cc-peer:** add the store.onCoordinatorRoleChanged glue for the default front ([668fbf2](https://github.com/ExaDev/agent-comms/commit/668fbf21de0231a7c74593b22c3325d3cdcbb915))
* **cc-peer:** wire the default front's real cc-peer/MeshStore construction ([4d8dcb7](https://github.com/ExaDev/agent-comms/commit/4d8dcb7077ceb841fe030b271da97d1806280001))
* **core:** add an onCoordinatorRoleChanged hook to MeshStore ([401b1f8](https://github.com/ExaDev/agent-comms/commit/401b1f8a5c257fcb6f6cd761820335cbe0af65f0)), references [agent-comms#157](https://github.com/agent-comms/issues/157)
* **core:** add read-only slot probing and lock-free identity loading ([63e9964](https://github.com/ExaDev/agent-comms/commit/63e99644a914441420ab9381ad8686fe00a9f2e5))

### Refactoring

* **core:** split bridge-mesh construction from identity loading ([5e9615e](https://github.com/ExaDev/agent-comms/commit/5e9615e0fa0aba8e0204c874e7a9e903a56f4fce)), references [agent-comms#157](https://github.com/agent-comms/issues/157)

### Documentation

* **readme:** document the default cc-peer front ([71c1d5c](https://github.com/ExaDev/agent-comms/commit/71c1d5c368d41a48300d54271b10c95c548c3d55))

### Styles

* **core:** satisfy prettier formatting for the new identity-store tests ([dcf42d0](https://github.com/ExaDev/agent-comms/commit/dcf42d06f8a6072ae46468d806cfcb50d40e5428))

## [3.8.0](https://github.com/ExaDev/agent-comms/compare/v3.7.0...v3.8.0) (2026-09-17)

### Features

* **core:** add issuer-side delegation policy resolver ([4d1a4a4](https://github.com/ExaDev/agent-comms/commit/4d1a4a4aec00d1e63918c8a9e8717f8606c0ed30))
* **core:** add VersionDriftChecker for npm release drift detection ([d6ac974](https://github.com/ExaDev/agent-comms/commit/d6ac9744910ae4860fedd15ec0330487c28b5a16))
* **core:** admit and remove a device from the user principal's group ([23a6864](https://github.com/ExaDev/agent-comms/commit/23a6864d5d813ce166f78f7602bad5ea4868cd1a))
* **core:** read this package's own version from package.json ([0590d33](https://github.com/ExaDev/agent-comms/commit/0590d33f41e40cf89ea63f524afa1f34775f0ba1))
* **core:** record the user principal's own issued device-membership grants ([980dee4](https://github.com/ExaDev/agent-comms/commit/980dee49ff16937967e3965a4f21ff387af68a63))
* **core:** start a VersionDriftChecker for every bridge on construction ([8c09b02](https://github.com/ExaDev/agent-comms/commit/8c09b02fad3d49fafca151aa350381d027efbfa1))
* **core:** store a device's own held group:member token ([0ee1eff](https://github.com/ExaDev/agent-comms/commit/0ee1eff48dc138d978a68a511c16903512441fe8))
* **core:** surface this bridge's own version in whoami/update output ([9bb5215](https://github.com/ExaDev/agent-comms/commit/9bb5215a25799779764dfa6ba08e637aafd24313))
* **core:** verify group:member device-membership tokens ([2ba0a7a](https://github.com/ExaDev/agent-comms/commit/2ba0a7a7e6044cb181c691d879c247a77aa54e20))
* **core:** wire room:member mints through the delegation policy ([4817398](https://github.com/ExaDev/agent-comms/commit/4817398a00e6b5cf5b5ea342b31679cf957b2f80))

### Bug Fixes

* **core:** narrow resolveDelegationsRemaining's return type by overload ([8bd2a35](https://github.com/ExaDev/agent-comms/commit/8bd2a35d69010972db29bc065d16493750a60dc8))

### Styles

* **core:** keep isVersionedPackageJson's signature on one line ([6179f70](https://github.com/ExaDev/agent-comms/commit/6179f70a8e2569b0b9c7c90d529e4964e3b08bd5))

## [3.7.0](https://github.com/ExaDev/agent-comms/compare/v3.6.0...v3.7.0) (2026-09-17)

### Features

* **core:** route a capability-request up its issuer chain ([6f96357](https://github.com/ExaDev/agent-comms/commit/6f963570712e134cbfcbfae06b1c0d4be97efe08)), references [agent-comms#164](https://github.com/agent-comms/issues/164)

### Tests

* **core:** add failing specs for issuer-chain bubble-up routing ([525d9b6](https://github.com/ExaDev/agent-comms/commit/525d9b6705f59e7d24ace36546173191db67af07))

## [3.6.0](https://github.com/ExaDev/agent-comms/compare/v3.5.0...v3.6.0) (2026-09-17)

### Features

* **core:** add connectHub/disconnectHub to the transport contract ([8e67e64](https://github.com/ExaDev/agent-comms/commit/8e67e64b9babb5a31f30a26d0dae6c81e3466495))
* **core:** add CoordinatorGateway connection-lifecycle collaborator ([9c6634c](https://github.com/ExaDev/agent-comms/commit/9c6634c022f6b55699b33f5f51272c26b7b406e9))
* **core:** thread hubUrl through createBridgeMesh/createBridgeMeshSync ([f7aaaea](https://github.com/ExaDev/agent-comms/commit/f7aaaeaf0b8b22f6c824b7bfe6293d34231a75ce))
* **core:** wire CoordinatorGateway into MeshStore's become/lose paths ([27f3b90](https://github.com/ExaDev/agent-comms/commit/27f3b90a35aac40c71854abc13fe7decd40dcbd6))

### Bug Fixes

* **core:** drop state_sync/state_update relayed by hub peers ([9db4d68](https://github.com/ExaDev/agent-comms/commit/9db4d68dc862ae5c512bd0c274e7f7b01f1c1c7a)), references [#169](https://github.com/ExaDev/agent-comms/issues/169) [#151](https://github.com/ExaDev/agent-comms/issues/151)
* **core:** isolate a hub dial failure from local coordinator election ([2100b2c](https://github.com/ExaDev/agent-comms/commit/2100b2c33c0062b440c95282e6deb53f1d178724))

### Tests

* **core:** extract real-hub-over-ws test harness into hub-helpers ([fd47fde](https://github.com/ExaDev/agent-comms/commit/fd47fdecfa9eddc9c5a9fab6b93a255e4974ce64))
* **core:** point the multi-process smoke test at an unreachable hub ([5cd582a](https://github.com/ExaDev/agent-comms/commit/5cd582af5841a0456fa5aea09cbc48bf63727d42)), references [agent-comms#154](https://github.com/agent-comms/issues/154)

## [3.5.0](https://github.com/ExaDev/agent-comms/compare/v3.4.2...v3.5.0) (2026-09-17)

### Features

* **core:** add a persisted user-principal identity ([9f175eb](https://github.com/ExaDev/agent-comms/commit/9f175eb01c0f7caee222043558fc48e8de0ad0b6))

## [3.4.2](https://github.com/ExaDev/agent-comms/compare/v3.4.1...v3.4.2) (2026-09-17)

### Chores

* **deps:** bump actions/upload-artifact from 4 to 7 ([e039d67](https://github.com/ExaDev/agent-comms/commit/e039d67672bb33868659adbe0da214612bfcbc60))

## [3.4.1](https://github.com/ExaDev/agent-comms/compare/v3.4.0...v3.4.1) (2026-09-17)

### Documentation

* **build:** add the production hub smoke check ([d3afe07](https://github.com/ExaDev/agent-comms/commit/d3afe07db31eea334a287eca9655592f029af222))

## [3.4.0](https://github.com/ExaDev/agent-comms/compare/v3.3.0...v3.4.0) (2026-09-17)

### Features

* **core:** add hub relay mode ([e0313e4](https://github.com/ExaDev/agent-comms/commit/e0313e46e81180031d7f8cbf3136eadeef15fa76)), closes [#151](https://github.com/ExaDev/agent-comms/issues/151)

## [3.3.0](https://github.com/ExaDev/agent-comms/compare/v3.2.0...v3.3.0) (2026-09-16)

### Features

* **core:** dial remote connections over ws or wss URLs ([99841b8](https://github.com/ExaDev/agent-comms/commit/99841b874ec3216395e30b6ec9b2961e431728a5)), closes [#149](https://github.com/ExaDev/agent-comms/issues/149)

## [3.2.0](https://github.com/ExaDev/agent-comms/compare/v3.1.0...v3.2.0) (2026-09-16)

### Features

* **bridge:** add a cc-peer bridge for cross-machine Claude Code relay ([80ce989](https://github.com/ExaDev/agent-comms/commit/80ce989e02366b17415edd45f7e430d0b0c14aa8))

## [3.1.0](https://github.com/ExaDev/agent-comms/compare/v3.0.2...v3.1.0) (2026-09-16)

### Features

* **core:** gossip operator-registered listener addresses (wire-mesh[#38](https://github.com/ExaDev/agent-comms/issues/38)) ([6a5c887](https://github.com/ExaDev/agent-comms/commit/6a5c887dd350ca23fbd33500d981efea64b9899a)), references [#92](https://github.com/ExaDev/agent-comms/issues/92)

## [3.0.2](https://github.com/ExaDev/agent-comms/compare/v3.0.1...v3.0.2) (2026-09-16)

### Bug Fixes

* **core:** name the actual mismatch when the mesh coordinator port is unusable ([97fcae2](https://github.com/ExaDev/agent-comms/commit/97fcae2630cd0e5427a6778559acdc35541d8e07))

## [3.0.1](https://github.com/ExaDev/agent-comms/compare/v3.0.0...v3.0.1) (2026-09-16)

### Bug Fixes

* **bridge:** stop the mesh SharedWorker merging patches on top of stale local state ([92f352e](https://github.com/ExaDev/agent-comms/commit/92f352e44da35fdf0d1e42ab9f9efa24b25475df))

## [3.0.0](https://github.com/ExaDev/agent-comms/compare/v2.31.1...v3.0.0) (2026-09-16)

### ⚠ BREAKING CHANGES

* **core:** retire federation.ts in favour of wire-mesh's own connectToRemote

### Features

* **core:** retire federation.ts in favour of wire-mesh's own connectToRemote ([4232b08](https://github.com/ExaDev/agent-comms/commit/4232b08041e4dad95b6e45d4247a00462d24cae2)), references [agent-comms#48](https://github.com/agent-comms/issues/48)

## [2.31.1](https://github.com/ExaDev/agent-comms/compare/v2.31.0...v2.31.1) (2026-09-16)

### Bug Fixes

* **core:** actually re-advertise on discovery visibility resume ([76c00ac](https://github.com/ExaDev/agent-comms/commit/76c00acd3af713629782f277fbc2b0880bda1389))

## [2.31.0](https://github.com/ExaDev/agent-comms/compare/v2.30.0...v2.31.0) (2026-09-16)

### Features

* **core:** retire the last two mesh-wide broadcast sites for directed room.notify ([ffd60b8](https://github.com/ExaDev/agent-comms/commit/ffd60b8de24cc70c3fd443c68f3c1f331711da0b))

## [2.30.0](https://github.com/ExaDev/agent-comms/compare/v2.29.0...v2.30.0) (2026-09-16)

### Features

* **core:** retire two more mesh-wide broadcast sites for directed room.notify ([60b331c](https://github.com/ExaDev/agent-comms/commit/60b331c275f13746519f51be0b9a9f31f3047613))

## [2.29.0](https://github.com/ExaDev/agent-comms/compare/v2.28.0...v2.29.0) (2026-09-16)

### Features

* **core:** retire deliverToRoom's mesh-wide broadcast for a real directed room.notify ([7c0a606](https://github.com/ExaDev/agent-comms/commit/7c0a60689d2c077cf1359e399e5675f50cd273be)), references [agent-comms#48](https://github.com/agent-comms/issues/48)

## [2.28.0](https://github.com/ExaDev/agent-comms/compare/v2.27.0...v2.28.0) (2026-09-16)

### Features

* **core:** gossip this side's own agent identity and merge discoveries into listAgents ([1fe110f](https://github.com/ExaDev/agent-comms/commit/1fe110ffa550f0b285a68895599e3b9c552841fe)), references [#138](https://github.com/ExaDev/agent-comms/issues/138)

## [2.27.0](https://github.com/ExaDev/agent-comms/compare/v2.26.0...v2.27.0) (2026-09-16)

### Features

* **core:** merge gossip-discovered rooms into listRooms ([a753487](https://github.com/ExaDev/agent-comms/commit/a753487ec24e50207169c0432ba7db8a913ebea9)), references [131/#132](https://github.com/ExaDev/agent-comms/issues/132)

## [2.26.0](https://github.com/ExaDev/agent-comms/compare/v2.25.0...v2.26.0) (2026-09-16)

### Features

* **core:** wire sendRoomMessage's opt-in durable-recording flag ([a93ecff](https://github.com/ExaDev/agent-comms/commit/a93ecff33a22050960f122642585024a5b49c582)), references [#135](https://github.com/ExaDev/agent-comms/issues/135) [#136](https://github.com/ExaDev/agent-comms/issues/136)

## [2.25.0](https://github.com/ExaDev/agent-comms/compare/v2.24.2...v2.25.0) (2026-09-16)

### Features

* **core:** record a room.send as a durable room-notice in the sender's own oplog ([090af14](https://github.com/ExaDev/agent-comms/commit/090af14a80d5cfa0c5bfd92b6aa7f01e88ff7d66))
* **core:** wire core/data's sync protocol into WireMeshTransport's frame handling ([5b29146](https://github.com/ExaDev/agent-comms/commit/5b29146d865d813779257ed7e1f2eca24cccdd8f)), references [wire-mesh#102](https://github.com/wire-mesh/issues/102)

## [2.24.2](https://github.com/ExaDev/agent-comms/compare/v2.24.1...v2.24.2) (2026-09-16)

### Chores

* **deps:** bump wire-mesh-core from 1.30.0 to 1.30.1 ([01321f4](https://github.com/ExaDev/agent-comms/commit/01321f4f704e66b1d79c1da299e34ed47ad887d6))

## [2.24.1](https://github.com/ExaDev/agent-comms/compare/v2.24.0...v2.24.1) (2026-09-16)

### Chores

* **deps:** bump wire-mesh-core from 1.13.0 to 1.30.0 ([2cbe843](https://github.com/ExaDev/agent-comms/commit/2cbe843b62fb7467209f38f5d65955c91b8a8818)), references [wire-mesh#84](https://github.com/wire-mesh/issues/84)

## [2.24.0](https://github.com/ExaDev/agent-comms/compare/v2.23.0...v2.24.0) (2026-09-16)

### Features

* **core:** wire this store's own rooms into the hosted-rooms gossip ([d592f4a](https://github.com/ExaDev/agent-comms/commit/d592f4ae8aeebd0ae2ec59c3eddb6f36753b8725))

## [2.23.0](https://github.com/ExaDev/agent-comms/compare/v2.22.0...v2.23.0) (2026-09-16)

### Features

* **core:** gossip this side's own currently-hosted public/private rooms ([76dbc44](https://github.com/ExaDev/agent-comms/commit/76dbc44faa9725e455acdd1bc3f40055661ba1de))

## [2.22.0](https://github.com/ExaDev/agent-comms/compare/v2.21.19...v2.22.0) (2026-09-16)

### Features

* **core:** aggregate a mesh-wide known-devices view from gossip ([a8c3749](https://github.com/ExaDev/agent-comms/commit/a8c37498419f2c6e13802e46c5a624e5f1a7d307))

## [2.21.19](https://github.com/ExaDev/agent-comms/compare/v2.21.18...v2.21.19) (2026-09-16)

### Tests

* **core:** assert RoomLifecycle's CRUD, join/leave, and grant logic directly ([246b56c](https://github.com/ExaDev/agent-comms/commit/246b56cdeecc8b16a57132a09a7f9b495cbec6cf))
* **core:** close four more real gaps found in a fresh RoomLifecycle run ([878a5c7](https://github.com/ExaDev/agent-comms/commit/878a5c7641a6ad93aef689e1133902a90d6de805))
* **core:** close sixteen real gaps in RoomLifecycle mutation coverage ([6542bd6](https://github.com/ExaDev/agent-comms/commit/6542bd6ee76dc535fb932712e128fda0928ab4c4))

## [2.21.18](https://github.com/ExaDev/agent-comms/compare/v2.21.17...v2.21.18) (2026-09-15)

### Tests

* **core:** assert DeliveryEngine's queueing, merge, and delivery logic directly ([82bb16b](https://github.com/ExaDev/agent-comms/commit/82bb16bda8728fb6a6e99d3817fb56b6a73a9146))
* **core:** close applyPatch(agent_offline)'s missing gap, document a real equivalent ([843e019](https://github.com/ExaDev/agent-comms/commit/843e019915c9f62e05ab890ab47736d86e6f8098))
* **core:** close six real gaps in DeliveryEngine mutation coverage ([e32969b](https://github.com/ExaDev/agent-comms/commit/e32969b98b3c26b349ec585d42c1b973313c35bd))
* **core:** document the three remaining equivalent DeliveryEngine mutants ([3982352](https://github.com/ExaDev/agent-comms/commit/39823526e6e9d38f9f1bbd19153493f878db203d))

## [2.21.17](https://github.com/ExaDev/agent-comms/compare/v2.21.16...v2.21.17) (2026-09-15)

### Tests

* **core:** assert RoomProtocol's wire-verb handlers and token verification directly ([08f1a77](https://github.com/ExaDev/agent-comms/commit/08f1a773caf919e081b3eeb3cbe60f03a8428094))
* **core:** close two real gaps in DM-send and handleRoomMembers coverage ([0a6e69a](https://github.com/ExaDev/agent-comms/commit/0a6e69a51d74f22b4caaaf80ae3548e37bd4a848))

## [2.21.16](https://github.com/ExaDev/agent-comms/compare/v2.21.15...v2.21.16) (2026-09-15)

### Tests

* **mesh-store:** assert MeshStore's own orchestration logic directly ([78a1f76](https://github.com/ExaDev/agent-comms/commit/78a1f76c501d3d8aeb7b97a13e196f2941154eb7))
* **mesh-store:** close four more real gaps a fresh mutation run surfaced ([0ad906b](https://github.com/ExaDev/agent-comms/commit/0ad906bbe59df9a900e89fab9be2d04052d148bf))
* **mesh-store:** close two more real gaps, init()'s onError message and isShutDown ([60e3e18](https://github.com/ExaDev/agent-comms/commit/60e3e18de17c3fa7fb61837c8f7ed644a53c9bac))
* **mesh-store:** fix isShutDown test to actually reach the guarded branch ([13f94ab](https://github.com/ExaDev/agent-comms/commit/13f94ab86e79ac8e776c8f8f33a4c2d6a958c2da))

## [2.21.15](https://github.com/ExaDev/agent-comms/compare/v2.21.14...v2.21.15) (2026-09-15)

### Tests

* **core:** assert RoomMessaging's optional-field spreads and DM key derivation directly ([ba88af3](https://github.com/ExaDev/agent-comms/commit/ba88af365a23a1c4dd9609e189976a0031310090))
* **core:** close three real gaps, document readRoomMessages' since='' equivalent ([6f594e8](https://github.com/ExaDev/agent-comms/commit/6f594e813e0ec52ffd3225d265b30a0f818070b3))
* **core:** correct equivalent-mutant documentation for readRoomMessages ([d68d991](https://github.com/ExaDev/agent-comms/commit/d68d991eb67678abf6341462fe8a60871debc37c))

## [2.21.14](https://github.com/ExaDev/agent-comms/compare/v2.21.13...v2.21.14) (2026-09-15)

### Tests

* **core:** assert FederationBridge's fed:-prefix and filtering logic directly ([a774a84](https://github.com/ExaDev/agent-comms/commit/a774a844ea0bda6c866353c9efe96d48df285808))
* **core:** assert onRoomLeave calls refreshMembership, document equivalent Map.set mutants ([884170b](https://github.com/ExaDev/agent-comms/commit/884170b33f3632382f98125c9fbc269e1253c9b1))

## [2.21.13](https://github.com/ExaDev/agent-comms/compare/v2.21.12...v2.21.13) (2026-09-15)

### Tests

* **core:** assert PeerLifecycle's dispatch and self-connect guards directly ([4ec2e40](https://github.com/ExaDev/agent-comms/commit/4ec2e400a7dabab0d2ccd35e1ffa83b196337003))

## [2.21.12](https://github.com/ExaDev/agent-comms/compare/v2.21.11...v2.21.12) (2026-09-15)

### Tests

* **core:** assert ConnectionApproval's admission and fallback behaviour directly ([76e04a4](https://github.com/ExaDev/agent-comms/commit/76e04a4b1e5c7f282cb7eaf6bc8d9dbf5841bb57))

## [2.21.11](https://github.com/ExaDev/agent-comms/compare/v2.21.10...v2.21.11) (2026-09-15)

### Tests

* **core:** assert AgentRegistry's identity cache, registration, and lifecycle directly ([3382e82](https://github.com/ExaDev/agent-comms/commit/3382e8227a54e7a8c3e074c2c9902e5082e270a2))
* **core:** document setAgentOffline's equivalent redundant-Map.set mutant ([e89130a](https://github.com/ExaDev/agent-comms/commit/e89130a461e4e719a38cc1422852e5f1cf9b2f62))

## [2.21.10](https://github.com/ExaDev/agent-comms/compare/v2.21.9...v2.21.10) (2026-09-15)

### Tests

* **core:** assert wire-mesh-transport's shutdown/unref cleanup mechanisms directly ([629cc8c](https://github.com/ExaDev/agent-comms/commit/629cc8c13f1b9b24839e719508d5a49a38e60eb9))

## [2.21.9](https://github.com/ExaDev/agent-comms/compare/v2.21.8...v2.21.9) (2026-09-14)

### Tests

* **core:** add dedicated coverage for mesh-store-shared ([d9a5c4d](https://github.com/ExaDev/agent-comms/commit/d9a5c4d7da45b062738ceeadd1d27b1fbcf48854))

## [2.21.8](https://github.com/ExaDev/agent-comms/compare/v2.21.7...v2.21.8) (2026-09-14)

### Styles

* **core:** satisfy the newly-adopted no-magic-numbers rule ([df2eefd](https://github.com/ExaDev/agent-comms/commit/df2eefd5e8e290f72ad9a91b6ef295e6cfe5fced))

### Tests

* **core:** add dedicated coverage for StaleAgentChecker ([66b7bba](https://github.com/ExaDev/agent-comms/commit/66b7bba8775c1cd1b6ec7a57c7fb2c73669c9b81))
* **core:** kill start/stop and purge-boundary mutants in StaleAgentChecker ([b36e00a](https://github.com/ExaDev/agent-comms/commit/b36e00ae8bb084c1ed9c279b8c7a731ca83de685))

## [2.21.7](https://github.com/ExaDev/agent-comms/compare/v2.21.6...v2.21.7) (2026-09-14)

### Bug Fixes

* **bridge:** isolate the web-server test suite's coordinator port ([e6edc27](https://github.com/ExaDev/agent-comms/commit/e6edc27834a431a6b5d071599186d8e639f65a4a))
* **bridge:** resolve @exadev/eslint-config fallout in non-web bridges ([c7dfb03](https://github.com/ExaDev/agent-comms/commit/c7dfb0311727a88770049317b7bf0addafa887eb))
* **bridge:** resolve @exadev/eslint-config fallout in web frontend/server ([b4ba944](https://github.com/ExaDev/agent-comms/commit/b4ba94406368c61e0170fb557f733e7b0e628650))
* **bridge:** resolve @exadev/eslint-config fallout in web tests ([246340f](https://github.com/ExaDev/agent-comms/commit/246340f085de7e3d135d90d4d1999ed033c70545))
* **cli:** resolve @exadev/eslint-config fallout in cli.ts and scripts ([484ef0f](https://github.com/ExaDev/agent-comms/commit/484ef0f21f8da0d11037a82fe1e6d9bfd66bece9))
* **core:** resolve @exadev/eslint-config fallout in src/test ([6039f77](https://github.com/ExaDev/agent-comms/commit/6039f77de6192bd741e9c29cf4b6c9b863c213ed))
* **core:** resolve exadev/eslint-config fallout with real behavioural fixes ([1b52de1](https://github.com/ExaDev/agent-comms/commit/1b52de117b013957ff65dee967148d9ababeafe9))
* **core:** resolve remaining @exadev/eslint-config fallout in src/core ([f390757](https://github.com/ExaDev/agent-comms/commit/f39075764b27ebab2874612791069aa527ceafed))

### Build

* **deps:** adopt @exadev/eslint-config and bump to pnpm 12.4.1 ([bf38aab](https://github.com/ExaDev/agent-comms/commit/bf38aab2fa3395422a3e6b9cdf16b227f5388610))

## [2.21.6](https://github.com/ExaDev/agent-comms/compare/v2.21.5...v2.21.6) (2026-09-14)

### Tests

* **core:** cover accepting-side disconnect wiring and dial dedup cleanup ([e408ca1](https://github.com/ExaDev/agent-comms/commit/e408ca187076e0507dee409b44ed73b3df6f0bad))

## [2.21.5](https://github.com/ExaDev/agent-comms/compare/v2.21.4...v2.21.5) (2026-09-14)

### Tests

* **core:** cover presence early-return and pending-connection expiry message ([6987407](https://github.com/ExaDev/agent-comms/commit/69874070c4a96765f2b8e5f05ccdab847d43903f))
* **core:** cover WireMeshTransport constants, presence interval, and connect_request lifecycle ([af64ab7](https://github.com/ExaDev/agent-comms/commit/af64ab7b9c3d222d6794256f9d1b84bcb5c7eaba))
* **core:** drop unused AgentStatus type import ([258e5df](https://github.com/ExaDev/agent-comms/commit/258e5df90ce671fed5317d1b63e10ab68fc5b370))

## [2.21.4](https://github.com/ExaDev/agent-comms/compare/v2.21.3...v2.21.4) (2026-09-14)

### Tests

* **core:** assert Basic Constraints criticality and PEM line wrapping ([5027e62](https://github.com/ExaDev/agent-comms/commit/5027e620b7160d2a2a34c2a356fc33b858eff112))
* **core:** assert notBefore/notAfter as an exact zero-padded date ([315275e](https://github.com/ExaDev/agent-comms/commit/315275edd2a6f279683f35da7b58b0422e7a9298))
* **core:** assert rawPublicKeyFromPrivateKey rejects non-EC keys ([f6291c9](https://github.com/ExaDev/agent-comms/commit/f6291c9ae70d108b938d4a6a6386a284e87823a5))
* **core:** assert the certificate's X.509 v3 tag and serial byte spread ([71ab639](https://github.com/ExaDev/agent-comms/commit/71ab6398611e9bd70075e354214369e6f0a30bd2))
* **core:** pin CERTIFICATE_VALIDITY_MS to its exact millisecond value ([f1d80ac](https://github.com/ExaDev/agent-comms/commit/f1d80ac91c1960b60150c83cfe453ad382d37074))

## [2.21.3](https://github.com/ExaDev/agent-comms/compare/v2.21.2...v2.21.3) (2026-09-14)

### Bug Fixes

* **core:** exclude .stryker-tmp from vitest test discovery ([4d329ae](https://github.com/ExaDev/agent-comms/commit/4d329aee213c3cec3d6c79fa185513fea587140c))

## [2.21.2](https://github.com/ExaDev/agent-comms/compare/v2.21.1...v2.21.2) (2026-09-14)

### Tests

* **bridge:** widen blockPort's EADDRINUSE retry window ([0d3afb8](https://github.com/ExaDev/agent-comms/commit/0d3afb8ae4492c0340be658530a717650f26fe90))

## [2.21.1](https://github.com/ExaDev/agent-comms/compare/v2.21.0...v2.21.1) (2026-09-14)

### Chores

* **ci:** expand mutation-testing scope to mesh-store.ts's split files ([b8a70e3](https://github.com/ExaDev/agent-comms/commit/b8a70e3e9b4986f6205e64555180ff3071cf7d72))

## [2.21.0](https://github.com/ExaDev/agent-comms/compare/v2.20.2...v2.21.0) (2026-09-14)

### Features

* **build:** cap source file length at 800 lines ([8f2de6f](https://github.com/ExaDev/agent-comms/commit/8f2de6fe1a934d0adb96a47d94aa24760527768e))

### Bug Fixes

* **core:** re-export MeshStoreIdentity from mesh-store.ts ([d5af1fd](https://github.com/ExaDev/agent-comms/commit/d5af1fd316d9ba724e1bbcac2bb3e5ca33c38424))

### Refactoring

* **core:** add AgentRegistry ([6f6e88e](https://github.com/ExaDev/agent-comms/commit/6f6e88ec0aa36a4c0deeda029e3ec0c1004d8749))
* **core:** add ConnectionApproval ([348be88](https://github.com/ExaDev/agent-comms/commit/348be880744fcc8e6243d7386bc27022d2ecfc12))
* **core:** add DeliveryEngine ([fa1117b](https://github.com/ExaDev/agent-comms/commit/fa1117b3944ac70f7291244f2daee6633c96990a))
* **core:** add FederationBridge ([7edd943](https://github.com/ExaDev/agent-comms/commit/7edd943c6a93434dd7bbe85e247b205ace506b03))
* **core:** add mesh-store constants and room-wire extension helpers ([8851758](https://github.com/ExaDev/agent-comms/commit/885175801789282828ac0596775edd6075faf499))
* **core:** add PeerLifecycle ([57f382c](https://github.com/ExaDev/agent-comms/commit/57f382c1170e14f94d07c5fb18af88e55fbd9f56))
* **core:** add RoomLifecycle ([0757049](https://github.com/ExaDev/agent-comms/commit/07570492663b36273b0f3ff97cdc256364546cf8))
* **core:** add RoomMessaging ([ddd183b](https://github.com/ExaDev/agent-comms/commit/ddd183b7d34c580ec0c53a4725735806588f3d38))
* **core:** add RoomProtocol ([d3cfc25](https://github.com/ExaDev/agent-comms/commit/d3cfc251169c8833d244a3a007cf049c135698f7))
* **core:** add StaleAgentChecker ([6191a2d](https://github.com/ExaDev/agent-comms/commit/6191a2d0dc55448a345f94c02bbef1925e14aaa9))
* **core:** wire mesh-store.ts to delegate to its collaborators ([950f757](https://github.com/ExaDev/agent-comms/commit/950f757424c6b9d1dc1893cc6383ee8b70c2ac28))

## [2.20.2](https://github.com/ExaDev/agent-comms/compare/v2.20.1...v2.20.2) (2026-09-14)

### Bug Fixes

* **ci:** raise the mutation matrix's per-file timeout to 240 minutes ([fc791b9](https://github.com/ExaDev/agent-comms/commit/fc791b9f1903d2d7196eff3da8eab037557977e1))

## [2.20.1](https://github.com/ExaDev/agent-comms/compare/v2.20.0...v2.20.1) (2026-09-14)

### Bug Fixes

* **bridge:** retry blockPort's bind against a transient EADDRINUSE ([b1cbd1e](https://github.com/ExaDev/agent-comms/commit/b1cbd1ed842140f36d2b7497d5711886f9558540))

## [2.20.0](https://github.com/ExaDev/agent-comms/compare/v2.19.1...v2.20.0) (2026-09-13)

### Features

* **ci:** split mutation testing into a per-file matrix job ([c477dcc](https://github.com/ExaDev/agent-comms/commit/c477dcce29a07663412ef0971594008e7db28c40))

## [2.19.1](https://github.com/ExaDev/agent-comms/compare/v2.19.0...v2.19.1) (2026-09-13)

### Bug Fixes

* **ci:** raise the mutation testing job's own timeout to 240 minutes ([c702a9e](https://github.com/ExaDev/agent-comms/commit/c702a9e8dcead9568c737bc728357fbf4f31a1c3))

## [2.19.0](https://github.com/ExaDev/agent-comms/compare/v2.18.4...v2.19.0) (2026-09-13)

### Features

* add StrykerJS mutation testing scoped to src/core ([9abd460](https://github.com/ExaDev/agent-comms/commit/9abd460baf5893a0c6dbc8eb61c753ed2bb74832))
* **ci:** run mutation testing against vitest on a dispatchable job ([0207e00](https://github.com/ExaDev/agent-comms/commit/0207e0080097c23b14185407f33aa5737edc9055))

### Bug Fixes

* **build:** exclude Stryker's own sandbox and report output from lint ([daa250b](https://github.com/ExaDev/agent-comms/commit/daa250b770acd0791aaf0033f491bb72fc6dd79b))
* **ci:** force-include the built dist/ in each mutant sandbox ([ca99384](https://github.com/ExaDev/agent-comms/commit/ca993846c4a599ae198c8f96744305800a2c6fdf))
* **core:** raise the mutation dry run's own absolute timeout ([af261e0](https://github.com/ExaDev/agent-comms/commit/af261e0a498111372e7f1eb329466cdc85e5a22a))
* **core:** scope mutation testing to its own stated three files ([1b6ec83](https://github.com/ExaDev/agent-comms/commit/1b6ec83944d41e0bf96118d844b65209f08ca944))

## [2.18.4](https://github.com/ExaDev/agent-comms/compare/v2.18.3...v2.18.4) (2026-09-13)

### Bug Fixes

* **build:** point the pre-push hook at vitest instead of node:test ([b7564b5](https://github.com/ExaDev/agent-comms/commit/b7564b553af6f8cb2892a70d26c99efb69e8d8d4))
* keep a project-room directory node with no agents in the tree ([408a0b1](https://github.com/ExaDev/agent-comms/commit/408a0b1aed5cea5ecb8919125b209ab587fc8382))

### Tests

* migrate core unit tests to vitest's describe/it/expect ([59a17bb](https://github.com/ExaDev/agent-comms/commit/59a17bb1f24815b9cfa362c88a171775612b4fe8))
* migrate frontend component and unit tests to vitest ([46e86b3](https://github.com/ExaDev/agent-comms/commit/46e86b3111a2a095733941c6e53d6d2bfccaaeed))
* migrate identity and room-primitive tests to vitest ([83e7ebf](https://github.com/ExaDev/agent-comms/commit/83e7ebf01d5473635f7bf0a62431426e3458326c))
* migrate mesh, transport, and connection tests to vitest ([2b12620](https://github.com/ExaDev/agent-comms/commit/2b126207ef75310c27e59325c31c3ffebad488dd))
* migrate room lifecycle and admission tests to vitest ([a10b638](https://github.com/ExaDev/agent-comms/commit/a10b6384053f12a6fd61f75c0f914c7e94db42b1))
* migrate web bridge server-side tests to vitest ([47846cc](https://github.com/ExaDev/agent-comms/commit/47846cc24d6800300fd40e149e608469448c10a3))
* point pnpm test at vitest and finish its runtime config ([576acd8](https://github.com/ExaDev/agent-comms/commit/576acd81740f21da1b6e67f810bdb3a5534f0f4a))

### Chores

* add vitest and a serial-execution config ([737a76d](https://github.com/ExaDev/agent-comms/commit/737a76de1dc161e9b8261ef0758f80532e836041))

## [2.18.3](https://github.com/ExaDev/agent-comms/compare/v2.18.2...v2.18.3) (2026-09-13)

### Bug Fixes

* **core:** renew identity by re-certifying the existing key pair ([f059230](https://github.com/ExaDev/agent-comms/commit/f05923067a6bdae2387a5f2cf38858eddd98f0bd))

## [2.18.2](https://github.com/ExaDev/agent-comms/compare/v2.18.1...v2.18.2) (2026-09-13)

### Bug Fixes

* **release:** retry a transient 5xx from the MCP registry, not just npm propagation lag ([3bfb933](https://github.com/ExaDev/agent-comms/commit/3bfb93359d1cd53b6146d24a3c659b0b452098a2))

## [2.18.1](https://github.com/ExaDev/agent-comms/compare/v2.18.0...v2.18.1) (2026-09-13)

### Bug Fixes

* **build:** scope no-pointless-reassignments to const bindings only ([7588a89](https://github.com/ExaDev/agent-comms/commit/7588a89c96f7da53e6619875918d66f7b073fe26))
* **release:** retry the MCP registry publish for up to 15 minutes ([6a0b32f](https://github.com/ExaDev/agent-comms/commit/6a0b32f23b99d2717d1de3e765497206b44c4136))

### Tests

* cover the MCP registry publish retry logic ([929bd0e](https://github.com/ExaDev/agent-comms/commit/929bd0ed8c1935743bd86f071df413a347215b94))

## [2.18.0](https://github.com/ExaDev/agent-comms/compare/v2.17.0...v2.18.0) (2026-09-13)

### Features

* **core:** periodically re-advertise and consume presence over gossip ([685d5b8](https://github.com/ExaDev/agent-comms/commit/685d5b85f094ae66d682ef1b7db1a1c23cd9babe))

### Styles

* reformat presence-readvertise test to satisfy prettier ([8da5fcc](https://github.com/ExaDev/agent-comms/commit/8da5fcc9256e3002f10c2d61a70d9d8400b2546b))

### Chores

* bump wire-mesh-core to the release carrying sendGossipUpdate ([bfed2c0](https://github.com/ExaDev/agent-comms/commit/bfed2c066e5a51197480ce9a06c042cae44abb06))

## [2.17.0](https://github.com/ExaDev/agent-comms/compare/v2.16.0...v2.17.0) (2026-09-13)

### Features

* **core:** expire an unanswered connect_request after a configurable timeout ([007f7e0](https://github.com/ExaDev/agent-comms/commit/007f7e0834b463a3a30c1446ce168c616c99818d))

## [2.16.0](https://github.com/ExaDev/agent-comms/compare/v2.15.0...v2.16.0) (2026-09-12)

### Features

* **core:** revoke every member's grant for real when a room is destroyed ([61ce084](https://github.com/ExaDev/agent-comms/commit/61ce0842e378002e07dd5fb2bb5b1c385131061a))

## [2.15.0](https://github.com/ExaDev/agent-comms/compare/v2.14.0...v2.15.0) (2026-09-12)

### Features

* **core:** revoke a leaving or declining member's grant for real ([0fe440c](https://github.com/ExaDev/agent-comms/commit/0fe440cd12542746a1167337def49474ee534056))

### Styles

* **core:** wrap a few lines a pre-commit formatting pass had missed ([cbf7cac](https://github.com/ExaDev/agent-comms/commit/cbf7cacdd43fd8587783fd2096e0ab594bbd52da))

### Tests

* **core:** cover real leave/decline revocation and fix a convergence test ([2c5f369](https://github.com/ExaDev/agent-comms/commit/2c5f3697b76ea98d64d967b510b161e0b4c1af82))

## [2.14.0](https://github.com/ExaDev/agent-comms/compare/v2.13.0...v2.14.0) (2026-09-12)

### Features

* **core:** deliver room invites over a real, wire-authenticated request ([40ab9ec](https://github.com/ExaDev/agent-comms/commit/40ab9ec584f9a523d2f09c04f4ff58938ef1009d))

### Styles

* **core:** wrap handleRoomInvite's inviterId ternary onto two lines ([dbf9038](https://github.com/ExaDev/agent-comms/commit/dbf9038916c1d498e663c34b5a5eefff9897b52d))

## [2.13.0](https://github.com/ExaDev/agent-comms/compare/v2.12.0...v2.13.0) (2026-09-12)

### Features

* **core:** announce and ingest revocation entries over the wire ([80d2bfe](https://github.com/ExaDev/agent-comms/commit/80d2bfe0043cd588295a3cc10c949e8367550075))
* **core:** revoke a kicked member's own grant for real ([4f201b6](https://github.com/ExaDev/agent-comms/commit/4f201b6dc9117d51ac2232da95689e600af2bd16))

### Tests

* **core:** cover kick revoking a member's token for every peer ([1abd8cf](https://github.com/ExaDev/agent-comms/commit/1abd8cf2d8880c2769cf652859dcb13b17469964))

## [2.12.0](https://github.com/ExaDev/agent-comms/compare/v2.11.0...v2.12.0) (2026-09-12)

### Features

* **core:** sync real room name, description, and type on join ([c42e3d8](https://github.com/ExaDev/agent-comms/commit/c42e3d87c3bd877eeecc2f44401fca2be3b88247))

### Tests

* **core:** cover room-state sync on join and refresh ([6e53365](https://github.com/ExaDev/agent-comms/commit/6e53365e32ac152fef22fc0b6a8345f0579924a5))

## [2.11.0](https://github.com/ExaDev/agent-comms/compare/v2.10.0...v2.11.0) (2026-09-12)

### Features

* **core:** deliver read receipts via a directed room.read ([3e47ef3](https://github.com/ExaDev/agent-comms/commit/3e47ef35d90f16a16c3218ef433f6264c3ad6716))

### Tests

* **core:** cover directed room.read delivery ([2c8b521](https://github.com/ExaDev/agent-comms/commit/2c8b5217a015f67b45ba5579909b392ae09ccc20))
* give the smoke test's own join-admission poll a realistic budget ([7090708](https://github.com/ExaDev/agent-comms/commit/709070861b826b138641eac80ab479520e9a9593))

## [2.10.0](https://github.com/ExaDev/agent-comms/compare/v2.9.0...v2.10.0) (2026-09-12)

### Features

* **core:** fan out room.send to every member over directed wire sends ([be4e933](https://github.com/ExaDev/agent-comms/commit/be4e93381e4edd0b94363f15270e435eb5f63108))

### Bug Fixes

* **deps:** bump wire-mesh-core to 1.1.0 for bytesFromHex ([c0c5964](https://github.com/ExaDev/agent-comms/commit/c0c59645c9ab89548c5436296c459026500ba20d)), references [ExaDev/wire-mesh#90](https://github.com/ExaDev/wire-mesh/issues/90)

### Tests

* admit real room joins before sending across integration tests ([5d2925f](https://github.com/ExaDev/agent-comms/commit/5d2925f7e8a0aea4f14a83df0737abc2c37501da))
* **core:** cover the directed room.send retry queue ([cbba2a6](https://github.com/ExaDev/agent-comms/commit/cbba2a6c6c007dad3b54a13b944b40672df5e299))
* give the self-join CRDT-merge test a token before joinRoom ([6e72948](https://github.com/ExaDev/agent-comms/commit/6e729483854d2a6eda957c01bb14f6a41edef0d9))
* replace downtime-replay.integration.test.ts with the retry-queue version ([39ef09d](https://github.com/ExaDev/agent-comms/commit/39ef09db48faabeaa97b8b01535140a7185c299d)), references [#28](https://github.com/ExaDev/agent-comms/issues/28)
* split invite replay out of downtime-replay.test.ts ([0a41a07](https://github.com/ExaDev/agent-comms/commit/0a41a07870c9a7110b4e6dead49f2518f1160660))

## [2.9.0](https://github.com/ExaDev/agent-comms/compare/v2.8.0...v2.9.0) (2026-09-12)

### Features

* **core:** verify and deliver a directed room.send ([b9c110b](https://github.com/ExaDev/agent-comms/commit/b9c110b1df3fcd328d2120ea0c9ce33dc40c6827))

### Bug Fixes

* **deps:** bump wire-mesh-core to 1.0.3 for the real-wire signature fix ([3cb441e](https://github.com/ExaDev/agent-comms/commit/3cb441e9f3f81e3d34637dbd05940567d14105fc))

### Refactoring

* **core:** generalise token-id.ts into random-id.ts ([3708080](https://github.com/ExaDev/agent-comms/commit/37080804c1b6b09e91f10c0d27706664470485af))

### Styles

* apply eslint --fix formatting ([b69bddb](https://github.com/ExaDev/agent-comms/commit/b69bddbb02034b0ec1ef5f2b06942194ef2cce59))

### Tests

* **core:** cover directed room.send delivery end to end ([796916f](https://github.com/ExaDev/agent-comms/commit/796916f7c26290fe115e881a20884bde7d116c93))
* wire the smoke test's generated script for real room-verb dispatch ([a01c564](https://github.com/ExaDev/agent-comms/commit/a01c56436a541e2cb4acfd54d309dc264f399f07))

## [2.8.0](https://github.com/ExaDev/agent-comms/compare/v2.7.0...v2.8.0) (2026-09-12)

### Features

* **core:** implement the two-round DM consent flow ([481ec2a](https://github.com/ExaDev/agent-comms/commit/481ec2a2273d021fca79c5a5e7a51acd6aa42a16))

## [2.7.0](https://github.com/ExaDev/agent-comms/compare/v2.6.0...v2.7.0) (2026-09-12)

### Features

* **core:** expose room.join admission through room_accept/room_reject/room_pending ([08d91da](https://github.com/ExaDev/agent-comms/commit/08d91daa3e9b1f8debed34546d50ea8e454c8cba))

## [2.6.0](https://github.com/ExaDev/agent-comms/compare/v2.5.0...v2.6.0) (2026-09-12)

### Features

* **core:** add room.join owner-side admission and the requester wire path ([76f1f26](https://github.com/ExaDev/agent-comms/commit/76f1f26b3ffed6d63e09c1934011a430c6526f09))

## [2.5.0](https://github.com/ExaDev/agent-comms/compare/v2.4.0...v2.5.0) (2026-09-12)

### Features

* **core:** add a random token-id generator for minted capability tokens ([47514d0](https://github.com/ExaDev/agent-comms/commit/47514d0a52fdedfaa4488f93f20eeb57ee20ea1c))
* **core:** mint and persist the room owner's own room:member grant ([6d50426](https://github.com/ExaDev/agent-comms/commit/6d5042637c7099676a5db7a010f66e7208a0d7aa))

### Tests

* wire the smoke test's spawned peers with identity, retry the port wait ([6de80e4](https://github.com/ExaDev/agent-comms/commit/6de80e4744af82bb9535ad0417927027c2ced1bb))

## [2.4.0](https://github.com/ExaDev/agent-comms/compare/v2.3.1...v2.4.0) (2026-09-12)

### Features

* **core:** extract verb-routed dispatch into a dedicated room router ([8b778d0](https://github.com/ExaDev/agent-comms/commit/8b778d0ef171a6de44bda877507791abbc26d61d))

## [2.3.1](https://github.com/ExaDev/agent-comms/compare/v2.3.0...v2.3.1) (2026-09-12)

### Bug Fixes

* **core:** reject a room token whose own capability isn't room:member ([923c721](https://github.com/ExaDev/agent-comms/commit/923c7214e8c5cfa3a265879e27022e79530fcbb1))

## [2.3.0](https://github.com/ExaDev/agent-comms/compare/v2.2.0...v2.3.0) (2026-09-12)

### Features

* **core:** persist a per-room capability token set in the identity slot ([a5601da](https://github.com/ExaDev/agent-comms/commit/a5601dad1b931a913fe97aca60346e4cb2f8708b)), references [#68](https://github.com/ExaDev/agent-comms/issues/68)

## [2.2.0](https://github.com/ExaDev/agent-comms/compare/v2.1.0...v2.2.0) (2026-09-12)

### Features

* **core:** add the six-obligation room-token verification helper ([3e26c48](https://github.com/ExaDev/agent-comms/commit/3e26c484dc91169f97667d12e38b8547b2a7373b))

## [2.1.0](https://github.com/ExaDev/agent-comms/compare/v2.0.1...v2.1.0) (2026-09-11)

### Features

* **core:** re-key rooms and DMs onto core/room's path grammar ([a6b9be5](https://github.com/ExaDev/agent-comms/commit/a6b9be5e90c6370412413d0b5b8cc2c7c381f12a))

### Bug Fixes

* **core:** sanitise createRoom's name before constructing its path ([d57da03](https://github.com/ExaDev/agent-comms/commit/d57da0308a3147b78bb4bb2fecabbb71c604efef))

### Refactoring

* retire the browser-mesh-relay prototype ([e768f39](https://github.com/ExaDev/agent-comms/commit/e768f39073e7945a6ad54cf1313cdb1a43799257))

## [2.0.1](https://github.com/ExaDev/agent-comms/compare/v2.0.0...v2.0.1) (2026-09-11)

### Build

* depend on the real published wire-mesh-core npm package ([7b0bf19](https://github.com/ExaDev/agent-comms/commit/7b0bf19ac35298e40cdccdc5c694dab356b0f6f2))

## [2.0.0](https://github.com/ExaDev/agent-comms/compare/v1.33.1...v2.0.0) (2026-09-11)

### ⚠ BREAKING CHANGES

* peer IDs are now derived from SHA-256 of the raw public
  key (device-id), not the SHA-256 fingerprint of the self-signed X.509
  certificate. Every agent ID, room membership, and pending delivery queue
  tied to a pre-v2 identity is orphaned on upgrade, with no migration path.
  A v2 bridge cannot interoperate with a v1 one at all.

### Documentation

* correct identity description to device-id, flag the v2 breaking change ([8d52488](https://github.com/ExaDev/agent-comms/commit/8d524884e5d027fa658246114d276c7246e04c26))

### Chores

* stop pre-push from building and running a hardcoded compiled test ([e5bcf41](https://github.com/ExaDev/agent-comms/commit/e5bcf41e89f788d7dc89ede75b72fc86a7a57aa1))

## [1.33.1](https://github.com/ExaDev/agent-comms/compare/v1.33.0...v1.33.1) (2026-09-11)

### Bug Fixes

* **core:** report the OS-assigned port from becomeCoordinator and addListener ([a674834](https://github.com/ExaDev/agent-comms/commit/a674834bbad14223b6013087283c4e15abef6855))

### Refactoring

* **core:** delete TlsTransport now that every bridge runs on WireMeshTransport ([2a8d759](https://github.com/ExaDev/agent-comms/commit/2a8d759e2a162ec821a5a08331e1ed106169b37f))

## [1.33.0](https://github.com/ExaDev/agent-comms/compare/v1.32.1...v1.33.0) (2026-09-11)

### Features

* **core:** cut the remaining five bridges over to createBridgeMesh ([a985426](https://github.com/ExaDev/agent-comms/commit/a985426544943c3d6e96dc99e907a2baefe995ff))

### Tests

* stop deriving a second test port by adding an offset to the first ([84613af](https://github.com/ExaDev/agent-comms/commit/84613af02aaf7fffc587c455e376c4575b8a6181))

## [1.32.1](https://github.com/ExaDev/agent-comms/compare/v1.32.0...v1.32.1) (2026-09-11)

### Bug Fixes

* **core:** quarantine WireMeshTransport sessions until connection approval ([8ea3b3f](https://github.com/ExaDev/agent-comms/commit/8ea3b3f95f98af4ab57a5c5c2ffe3b79b7db6fdf))

### Tests

* give mesh-smoke's own dist-requiring subprocess a dedicated script ([003bba3](https://github.com/ExaDev/agent-comms/commit/003bba3ad18547cab469de4295d0b556d4670157))

## [1.32.0](https://github.com/ExaDev/agent-comms/compare/v1.31.0...v1.32.0) (2026-09-11)

### Features

* **core:** cut the mcp bridge over to WireMeshTransport via createBridgeMesh ([091d497](https://github.com/ExaDev/agent-comms/commit/091d497b5411503c6e918c186547b3e3f74731f0))

### Tests

* run the suite directly against TypeScript source via tsx, no build step ([198c9e4](https://github.com/ExaDev/agent-comms/commit/198c9e48ed40341c42ce3a4838e17695175384d2))

## [1.31.0](https://github.com/ExaDev/agent-comms/compare/v1.30.0...v1.31.0) (2026-09-11)

### Features

* **core:** implement WireMeshTransport over wire-mesh-core ([ba21335](https://github.com/ExaDev/agent-comms/commit/ba21335b5135b040cd722909166948c195963102))

## [1.30.0](https://github.com/ExaDev/agent-comms/compare/v1.29.0...v1.30.0) (2026-09-11)

### Features

* **core:** adapt PeerIdentity into wire-mesh-core's IdentityPort ([bc83bd9](https://github.com/ExaDev/agent-comms/commit/bc83bd95809b70b5b8885196ef7efa00c1d80823))

### Chores

* **deps:** bump wire-mesh-core to pick up createTlsTransport ([d9a337c](https://github.com/ExaDev/agent-comms/commit/d9a337c9a89b5fb5d14d957917606f0598500151))

## [1.29.0](https://github.com/ExaDev/agent-comms/compare/v1.28.1...v1.29.0) (2026-09-11)

### Features

* **core:** add wire-mesh's device-id derivation to PeerIdentity ([8d1c8de](https://github.com/ExaDev/agent-comms/commit/8d1c8de701d2d0aa1c8e48fae67e1d0a956e150d))

## [1.28.1](https://github.com/ExaDev/agent-comms/compare/v1.28.0...v1.28.1) (2026-09-11)

### Bug Fixes

* **core:** guard TlsTransport writes against a peer vanishing mid-write ([979aae1](https://github.com/ExaDev/agent-comms/commit/979aae16642e4c1f7f6ee9e92b55fa9683220b79))
* **core:** remove MeshStore's implicit TcpTransport default ([4c9f377](https://github.com/ExaDev/agent-comms/commit/4c9f37761a027058fb3b7d645508a747a0eba4d3))
* **core:** stop an inbound dial from suppressing the reciprocal outbound one ([2b0b293](https://github.com/ExaDev/agent-comms/commit/2b0b29334c78e6a3cf87549c7dd21c77ce301f48))
* **core:** surface connectToPeer's own socket errors via onError ([ca5413c](https://github.com/ExaDev/agent-comms/commit/ca5413c9e24183326b99ac4d664d1e90283f4727))
* give waitFor a 20s ceiling, not 5s ([ee742f4](https://github.com/ExaDev/agent-comms/commit/ee742f4afc4bb7b5693dd110a33eea3c148b3d50))
* **mesh-store:** destroy in-flight connectToPeer dials on shutdown ([4c087bd](https://github.com/ExaDev/agent-comms/commit/4c087bd3f427909461c03b08d2db11584a2b6a6f))
* **mesh-store:** skip dialling yourself when handling a gossiped peer list ([de2435b](https://github.com/ExaDev/agent-comms/commit/de2435b4775177ea1216ab25da04186613b9a699))
* **mesh-store:** wire onError so transport-level failures are observable ([b22df4e](https://github.com/ExaDev/agent-comms/commit/b22df4eccb8a9f6b9e5615fc919287322c0c81e4))

### Refactoring

* **core:** narrow CommsStore to exclude MeshStore-only features ([8d41880](https://github.com/ExaDev/agent-comms/commit/8d41880194239d6a7471f5a5ed223afd34143811))

### Tests

* poll for real conditions, guarantee store cleanup, bound child waits ([2ca5cb8](https://github.com/ExaDev/agent-comms/commit/2ca5cb83020b8c75b467c525465fda851f0e117d))
* rewire two raw-socket probes for TlsTransport, fix a recursion bug ([62481da](https://github.com/ExaDev/agent-comms/commit/62481da95491a1a24e127c4be6c9e8f767494f83)), references [#42](https://github.com/ExaDev/agent-comms/issues/42)

### Chores

* **ci:** run approval, listener-policy, and mesh-smoke suites ([f864283](https://github.com/ExaDev/agent-comms/commit/f864283a2e72ea42b2e234764bd85baa7466a041))
* **core:** trace peer_list handling and connectToPeer entry ([bd7749d](https://github.com/ExaDev/agent-comms/commit/bd7749d6f3adbca666720e3084dc94761975f709))

## [1.28.0](https://github.com/ExaDev/agent-comms/compare/v1.27.3...v1.28.0) (2026-09-10)

### Features

* **core:** add @exadev/wire-mesh-core as a workspace dependency ([ba04d2f](https://github.com/ExaDev/agent-comms/commit/ba04d2f54e48a18d2637b12123d4ef13290fd918))
* **core:** negotiate wire-format version at connection start ([a261d98](https://github.com/ExaDev/agent-comms/commit/a261d986d19b6d4a94c3c61d4bdb3b12840456a2))

### Bug Fixes

* **core:** declare cbor2 as a direct dependency ([f112c77](https://github.com/ExaDev/agent-comms/commit/f112c770f2693ff7f6ab2b99c645382e4a3aa0d0))
* **core:** gate every connection through the protocol handshake ([fd51bb0](https://github.com/ExaDev/agent-comms/commit/fd51bb0e5e558e7afff715de923258741c483233))
* **core:** tolerate a pre-[#29](https://github.com/ExaDev/agent-comms/issues/29)/[#30](https://github.com/ExaDev/agent-comms/issues/30) state_sync snapshot on the wire ([d76b7d3](https://github.com/ExaDev/agent-comms/commit/d76b7d366c87525a56a91856673c93c3d3b9f0c5))

## [1.27.3](https://github.com/ExaDev/agent-comms/compare/v1.27.2...v1.27.3) (2026-09-09)

### Bug Fixes

* read the OS-assigned port back from the listener in becomeCoordinator ([3876df5](https://github.com/ExaDev/agent-comms/commit/3876df553d53dd66f5be09147b53364c5a94741c))

### Tests

* cover becomeCoordinator's reported port against an OS-assigned bind ([c1c44ca](https://github.com/ExaDev/agent-comms/commit/c1c44caea84937caeb8e5f19b07aa34125b676a1))

## [1.27.2](https://github.com/ExaDev/agent-comms/compare/v1.27.1...v1.27.2) (2026-09-09)

### Bug Fixes

* **core:** verify a claimed peer ID against its presented certificate ([15113b0](https://github.com/ExaDev/agent-comms/commit/15113b0b902f5e7a4135f023fcb888864193fa29))

## [1.27.1](https://github.com/ExaDev/agent-comms/compare/v1.27.0...v1.27.1) (2026-09-09)

### Bug Fixes

* **core:** keep FileStore invites in the membership operation maps ([74c6162](https://github.com/ExaDev/agent-comms/commit/74c61621db3f1c79363d4681041ec87ca267e51a))

## [1.27.0](https://github.com/ExaDev/agent-comms/compare/v1.26.1...v1.27.0) (2026-09-09)

### Features

* **core:** expose federation trust management through CommsStore ([b37ab5e](https://github.com/ExaDev/agent-comms/commit/b37ab5e755cef2c6b91e795b73a1d071b4ef684c))
* **core:** pin certificate fingerprints for federation links ([537f4c9](https://github.com/ExaDev/agent-comms/commit/537f4c9c99ab5b0a4bdc402f9119c35935c40b85))
* **core:** verify federation peer certificates against a trusted allowlist ([ae67382](https://github.com/ExaDev/agent-comms/commit/ae673825808eb27b50f727f1936019ac8ebb49a7))
* **tool:** add MCP actions for managing federation trust ([29f6dd7](https://github.com/ExaDev/agent-comms/commit/29f6dd7a5dc05ef80ec93f3cd052262792366356))

### Tests

* **core:** cover federation fingerprint rejection and run the suite in CI ([6790898](https://github.com/ExaDev/agent-comms/commit/679089857e11fe1b4f322be3b6b85d8ec9ad1045))

## [1.26.1](https://github.com/ExaDev/agent-comms/compare/v1.26.0...v1.26.1) (2026-09-09)

### Documentation

* add claude mcp add as alternative Claude Code install method ([eac9d0c](https://github.com/ExaDev/agent-comms/commit/eac9d0c4978142752183777a7e31a91493086478))

## [1.26.0](https://github.com/ExaDev/agent-comms/compare/v1.25.7...v1.26.0) (2026-09-09)

### Features

* **mesh-store:** add per-agent membership operation maps to rooms ([2f95f9d](https://github.com/ExaDev/agent-comms/commit/2f95f9d122097b5f344cbe1e9debb13ba76a65e9))
* **mesh-store:** converge room membership as a per-agent element set ([0dae92e](https://github.com/ExaDev/agent-comms/commit/0dae92ed66ce4bc9fe2397e05a2d65336eba5320))

## [1.25.7](https://github.com/ExaDev/agent-comms/compare/v1.25.6...v1.25.7) (2026-09-09)

### Bug Fixes

* **mesh-store:** replay only delivery events that carry consumption evidence ([57605c0](https://github.com/ExaDev/agent-comms/commit/57605c07050f5d858cd9d6691678ae652138b783))

## [1.25.6](https://github.com/ExaDev/agent-comms/compare/v1.25.5...v1.25.6) (2026-09-09)

### Bug Fixes

* **mesh-store:** replay pending deliveries to an agent returning from downtime ([39a2020](https://github.com/ExaDev/agent-comms/commit/39a202080350cea0239125769a8c75e21c92cb02))

## [1.25.5](https://github.com/ExaDev/agent-comms/compare/v1.25.4...v1.25.5) (2026-09-09)

### Bug Fixes

* **mesh-store:** converge state sync by per-entity version ([4ea4a73](https://github.com/ExaDev/agent-comms/commit/4ea4a7360fb18ccbb763e816ef0ee24de3467e96))

## [1.25.4](https://github.com/ExaDev/agent-comms/compare/v1.25.3...v1.25.4) (2026-09-09)

### Tests

* **core:** run every tls-transport scenario when no test name is given ([8564519](https://github.com/ExaDev/agent-comms/commit/8564519f93d379f856ec06f4052f7cc44db247c8))
* **core:** wire the mesh integration suites into CI and cover the ws queue ([76591a0](https://github.com/ExaDev/agent-comms/commit/76591a08404a376183e6afaf4e16a6b7172518cf))

## [1.25.3](https://github.com/ExaDev/agent-comms/compare/v1.25.2...v1.25.3) (2026-09-09)

### Bug Fixes

* **core:** keep the certificate serial a minimal DER integer ([aff2031](https://github.com/ExaDev/agent-comms/commit/aff20314fe728c1533320a0f8aa319f4af42eb72))
* **core:** stop dropping broadcasts sent while peer connections are still dialling ([e945458](https://github.com/ExaDev/agent-comms/commit/e9454588c3629d9c3b23e8814764237e033cdc42))

## [1.25.2](https://github.com/ExaDev/agent-comms/compare/v1.25.1...v1.25.2) (2026-09-08)

### Refactoring

* **core:** drop void-operator acknowledgements of unused values ([428188d](https://github.com/ExaDev/agent-comms/commit/428188dac7bf5c98770c5ec8187f48822241e944))

### Build

* **deps-dev:** bump typescript-eslint from 8.64.0 to 8.69.0 ([0d1c2a3](https://github.com/ExaDev/agent-comms/commit/0d1c2a30117907f4facad234ff0dc2625f5d21b3))

## [1.25.1](https://github.com/ExaDev/agent-comms/compare/v1.25.0...v1.25.1) (2026-09-08)

### Build

* **deps:** bump @modelcontextprotocol/sdk from 1.29.0 to 1.30.0 ([0658895](https://github.com/ExaDev/agent-comms/commit/06588951338f22780acfb92a79ba7d329a8a3767))
* **deps:** bump actions/checkout from 6 to 7 ([58ea7f6](https://github.com/ExaDev/agent-comms/commit/58ea7f632811204b1792aa54f1577bb8f6354840))
* **deps:** bump actions/setup-node from 6 to 7 ([bddf7cf](https://github.com/ExaDev/agent-comms/commit/bddf7cfc402ceea31b346ec1ca039adf746f7f5a))

## [1.25.0](https://github.com/ExaDev/agent-comms/compare/v1.24.4...v1.25.0) (2026-09-08)

### Features

* **bridge:** persist bridge identity across restarts ([82b52b2](https://github.com/ExaDev/agent-comms/commit/82b52b2d7bbee946e3aeb37fc6ed39654047d230))

## [1.24.4](https://github.com/ExaDev/agent-comms/compare/v1.24.3...v1.24.4) (2026-09-08)

### Bug Fixes

* **release:** retry MCP registry publish on npm propagation lag ([e1aaaa9](https://github.com/ExaDev/agent-comms/commit/e1aaaa9782f324a4683d94bf8fafcd7e66ba8706))

### Tests

* **mesh-store:** assert cross-peer visibility and room membership in e2e ([023a46a](https://github.com/ExaDev/agent-comms/commit/023a46a144d4564c2bb4053e22631f9c3496e65d))

## [1.24.3](https://github.com/ExaDev/agent-comms/compare/v1.24.2...v1.24.3) (2026-09-08)

### Bug Fixes

* **build:** publish web frontend assets so the CLI doesn't crash on launch ([e0e08ff](https://github.com/ExaDev/agent-comms/commit/e0e08ffe0eb5937a7a1e604735c4105a616309d7)), closes [#18](https://github.com/ExaDev/agent-comms/issues/18)

## [1.24.2](https://github.com/ExaDev/agent-comms/compare/v1.24.1...v1.24.2) (2026-08-03)

### Bug Fixes

* override conventional-changelog-writer to fix empty changelog notes ([5cb0c2e](https://github.com/ExaDev/agent-comms/commit/5cb0c2ebd7994f8641bc63301397006918a1c1e5))

## [1.24.1](https://github.com/ExaDev/agent-comms/compare/v1.24.0...v1.24.1) (2026-07-23)

### Chores

* **deps:** update dependencies to latest ([71709ff](https://github.com/ExaDev/agent-comms/commit/71709ff327e3f8432e2f693f711ae70841052d34))

## [1.24.0](https://github.com/ExaDev/agent-comms/compare/v1.23.1...v1.24.0) (2026-06-06)

### Features

* **bridge:** clean up mesh state on Claude Code exit ([3088e00](https://github.com/ExaDev/agent-comms/commit/3088e00f3fb29f87a114601d9647d149bd8f7899))
* **core:** add hasCoordinatorConnection and onError to transport ([1133260](https://github.com/ExaDev/agent-comms/commit/1133260a5199195be82e7773c328bb2c6369925f))

### Bug Fixes

* **bridge:** adapt pi bridge to graceful mesh degradation ([5ba4e43](https://github.com/ExaDev/agent-comms/commit/5ba4e43451447d0c86cbf430aae2081ab5d81671))
* **mesh-store:** degrade gracefully when coordinator port is held by orphan ([d9303ff](https://github.com/ExaDev/agent-comms/commit/d9303ffe0ad30bce45ab040b6152af76a813604f))

## [1.23.1](https://github.com/ExaDev/agent-comms/compare/v1.23.0...v1.23.1) (2026-06-03)

### Refactoring

* **bridge:** use local tsx path instead of npx for claude-code bridge ([1629c8e](https://github.com/ExaDev/agent-comms/commit/1629c8e0d80c4a787ee48a173ea207d3f6ee220c))

## [1.23.0](https://github.com/ExaDev/agent-comms/compare/v1.22.0...v1.23.0) (2026-05-30)

### Features

* **cli:** add /agent-comms:agents slash command ([16ea3cc](https://github.com/ExaDev/agent-comms/commit/16ea3ccd1d3bc9fed5f19fa563a011779dbc2c5c))
* **cli:** add slash commands for agent-comms actions ([7522d9e](https://github.com/ExaDev/agent-comms/commit/7522d9eb4b463bfb299db0c544f6c0d588545d6a))

### Bug Fixes

* **bridge:** key pending file by Claude Code PID, not just cwd ([8ef9149](https://github.com/ExaDev/agent-comms/commit/8ef914923ec689e528e103ca6920bbb3d78ee1d9))
* **bridge:** use synchronous hooks for Stop and PostToolUse drain ([e5714fe](https://github.com/ExaDev/agent-comms/commit/e5714feba73c11d8ad03d019f5a8834eee86970d))
* **release:** sync marketplace.json version on release ([8d0e288](https://github.com/ExaDev/agent-comms/commit/8d0e28875dd2d721c396412152e6fe9c45e4d2f1))

## [1.22.0](https://github.com/ExaDev/agent-comms/compare/v1.21.2...v1.22.0) (2026-05-30)

### Features

* **bridge:** add asyncRewake hooks for idle-Claude delivery ([dacdeba](https://github.com/ExaDev/agent-comms/commit/dacdebae342cc98f03b2e2de0c5d2ca7bbf68b1f))

## [1.21.2](https://github.com/ExaDev/agent-comms/compare/v1.21.1...v1.21.2) (2026-05-30)

### Bug Fixes

* **bridge:** buffer all delivery events for idle-Claude fallback ([cb340fe](https://github.com/ExaDev/agent-comms/commit/cb340fe61a2bbc3054231f57aac51bfc840eeb51))

## [1.21.1](https://github.com/ExaDev/agent-comms/compare/v1.21.0...v1.21.1) (2026-05-30)

### Chores

* **deps:** upgrade direct deps and add overrides to clear audit warnings ([1712222](https://github.com/ExaDev/agent-comms/commit/1712222eb7ee973f32576ccac6c336d8c41327ac))

## [1.21.0](https://github.com/ExaDev/agent-comms/compare/v1.20.0...v1.21.0) (2026-05-30)

### Features

* **bridge:** reserve channel notifications for actionable events in Claude Code bridge ([ffe123d](https://github.com/ExaDev/agent-comms/commit/ffe123dd6ac0c870790d756c55aec6b9490e405e))

## [1.20.0](https://github.com/ExaDev/agent-comms/compare/v1.19.5...v1.20.0) (2026-05-30)

### Features

* **bridge:** populate meta.streamingBehavior on Claude Code channel notifications ([8f23cc3](https://github.com/ExaDev/agent-comms/commit/8f23cc3a2a76c7032410d41c8c271bc3bfcaa8be))
* **bridge:** use streamingBehavior hint to select deliverAs in pi bridge ([64be6af](https://github.com/ExaDev/agent-comms/commit/64be6af7c1dced2b4fb2af95111352bb37872947))
* **core:** add extractStreamingBehavior and delivery hint prefixes ([58dbc5b](https://github.com/ExaDev/agent-comms/commit/58dbc5b850a55fcfac310dc256f10d8934c30660))
* **core:** add StreamingBehavior type and extend message/action schemas ([0c288a4](https://github.com/ExaDev/agent-comms/commit/0c288a41a43db07b471275422ff5c663a64b8780))
* **core:** thread streamingBehavior through store and tool ([2481743](https://github.com/ExaDev/agent-comms/commit/248174327ec072f64efa52baf277c9f7543cc4e1))

### Documentation

* document streamingBehavior delivery timing field and per-bridge behaviour ([9551a2e](https://github.com/ExaDev/agent-comms/commit/9551a2e6252663f748c5f706b40d0611213165b4))

## [1.19.5](https://github.com/ExaDev/agent-comms/compare/v1.19.4...v1.19.5) (2026-05-27)

### Bug Fixes

* **bridge:** use OS-assigned port for auto-started web servers ([69d3624](https://github.com/ExaDev/agent-comms/commit/69d3624e2d5f5d66f7edb67fd022e1363c3dc0c3))

## [1.19.4](https://github.com/ExaDev/agent-comms/compare/v1.19.3...v1.19.4) (2026-05-27)

### Refactoring

* **bridge:** replace MeshStatePatch type assertion with type guard ([d54cbb5](https://github.com/ExaDev/agent-comms/commit/d54cbb5c026a381aa88fe974ee163990049e1a65))

## [1.19.3](https://github.com/ExaDev/agent-comms/compare/v1.19.2...v1.19.3) (2026-05-27)

### Bug Fixes

* **core:** remove spurious async from synchronous methods ([5c594e4](https://github.com/ExaDev/agent-comms/commit/5c594e4479b2caaeb020ff7423cb770dae5677b6))

## [1.19.2](https://github.com/ExaDev/agent-comms/compare/v1.19.1...v1.19.2) (2026-05-27)

### Bug Fixes

* **build:** restore build step in pre-push hook using direct node calls ([48ba490](https://github.com/ExaDev/agent-comms/commit/48ba49018fd1345ea61f70e7b45f78452e695188))

## [1.19.1](https://github.com/ExaDev/agent-comms/compare/v1.19.0...v1.19.1) (2026-05-27)

### Bug Fixes

* **core:** retry tls.createServer on intermittent OpenSSL ASN.1 race ([6af1d19](https://github.com/ExaDev/agent-comms/commit/6af1d19274456c73103e14f4bb108670e6f1546a))

## [1.19.0](https://github.com/ExaDev/agent-comms/compare/v1.18.0...v1.19.0) (2026-05-27)

### Features

* **bridge:** add E2E tests for PWA features ([ca5f322](https://github.com/ExaDev/agent-comms/commit/ca5f322235942475bca367304208e076a88368d4))
* **bridge:** add sidebar toggle with collapse/expand ([d8b2d47](https://github.com/ExaDev/agent-comms/commit/d8b2d471b8e3c418b1e9da4f127d95aa32bb9278)), closes [#sidebar-toggle](https://github.com/ExaDev/agent-comms/issues/sidebar-toggle)

### Bug Fixes

* **bridge:** relax SW activation check for headless Chromium ([87e5717](https://github.com/ExaDev/agent-comms/commit/87e57179982161871f4c5acd786df6807465cead))
* **bridge:** remove type assertions from PWA E2E test ([28d7819](https://github.com/ExaDev/agent-comms/commit/28d7819369c303258e1b95e636deb443e6bf7da8))
* **bridge:** simplify SW activation test to registration check ([6288265](https://github.com/ExaDev/agent-comms/commit/6288265d272ff9ab4150f75190e1d4df8bae84e8))
* **bridge:** verify SW activation without requiring controller claim ([9131dd5](https://github.com/ExaDev/agent-comms/commit/9131dd5676a9ae897b0001fccb733e492f329680))
* **bridge:** wait for SW controller after reload in PWA E2E test ([da99706](https://github.com/ExaDev/agent-comms/commit/da997067dd9e7dac179bdbd1822c063903486a2d))
* **build:** use direct node invocations in pre-push hook ([900b7c3](https://github.com/ExaDev/agent-comms/commit/900b7c3c059321e6d85014c60fcc080050565451))

### Styles

* **bridge:** apply eslint --fix formatting to PWA E2E test ([9a77db6](https://github.com/ExaDev/agent-comms/commit/9a77db67d4af3882b22ba46ac82ed4a6872d8135))

### Tests

* **bridge:** add E2E tests for deferred mesh connection and connect prompt ([1da3db4](https://github.com/ExaDev/agent-comms/commit/1da3db46b5c921d012b006ea352ea31c9d064cf4))
* **bridge:** add E2E tests for web UI interactions ([90a437f](https://github.com/ExaDev/agent-comms/commit/90a437f747040972e3e63be76e9f1f43d341be89))

### Chores

* **build:** simplify pre-push hook to avoid submodule deadlocks ([6eddd38](https://github.com/ExaDev/agent-comms/commit/6eddd383ea5a9249b65ca6be335294138705b4b1))

## [1.18.0](https://github.com/ExaDev/agent-comms/compare/v1.17.1...v1.18.0) (2026-05-27)

### Features

* **bridge:** extract testable modules and add 31 new tests ([b71aaa2](https://github.com/ExaDev/agent-comms/commit/b71aaa2c1e5bdfb72d2fb321708ee996718a53d2))

### Bug Fixes

* **bridge:** add room-list ID to ProjectTree for E2E test selectors ([b930fe9](https://github.com/ExaDev/agent-comms/commit/b930fe9234ef8c71c5e8b6e9130bd2695aa10f1c)), closes [#room-list](https://github.com/ExaDev/agent-comms/issues/room-list)
* **bridge:** capture deep link before rerender clears URL params ([c162f0c](https://github.com/ExaDev/agent-comms/commit/c162f0c417598f2770f710594bc677feba392e5b))
* **bridge:** correct /join test assertion from 'Switched to' to 'Joined' ([ac1bb24](https://github.com/ExaDev/agent-comms/commit/ac1bb242322577282c8f6c33590bab52aec2d92b))
* **bridge:** fix deep link E2E tests for room ID and message clearing ([bfc55e4](https://github.com/ExaDev/agent-comms/commit/bfc55e4ce98691380d871b446c8f0f04f4cb4e66))
* **bridge:** isolate E2E test coordinator ports to prevent EADDRINUSE ([c0f03ab](https://github.com/ExaDev/agent-comms/commit/c0f03ab4af078eb00d7d8507f23404baa8008886))
* **bridge:** wait for room items before clicking in E2E tests ([c949358](https://github.com/ExaDev/agent-comms/commit/c949358e945d06e7b8908c96aa91b6ea5808a17f))

### Styles

* **bridge:** apply prettier and eslint formatting fixes ([8e5a643](https://github.com/ExaDev/agent-comms/commit/8e5a64356130240eba817f26d19acba21ae499cc))

## [1.17.1](https://github.com/ExaDev/agent-comms/compare/v1.17.0...v1.17.1) (2026-05-27)

### Bug Fixes

* render initial UI on first load without REST or mesh connection ([496e0ee](https://github.com/ExaDev/agent-comms/commit/496e0ee047709467275a6cd5f80cdae12a08685f))

## [1.17.0](https://github.com/ExaDev/agent-comms/compare/v1.16.1...v1.17.0) (2026-05-27)

### Features

* defer mesh connection on first visit to avoid browser prompt ([e618be3](https://github.com/ExaDev/agent-comms/commit/e618be3bbe15b58597f02078b7134fc921587eda))

## [1.16.1](https://github.com/ExaDev/agent-comms/compare/v1.16.0...v1.16.1) (2026-05-27)

### Bug Fixes

* skip REST API calls entirely on standalone PWA ([e76698f](https://github.com/ExaDev/agent-comms/commit/e76698f267b8045aadafa775387f588a9aac509b))

## [1.16.0](https://github.com/ExaDev/agent-comms/compare/v1.15.1...v1.16.0) (2026-05-27)

### Features

* sequential port discovery for standalone PWA mesh discovery ([d23ba26](https://github.com/ExaDev/agent-comms/commit/d23ba26faf55b6a2bf7e52666c3cc415437300e9))

### Bug Fixes

* prettier formatting and void expression in main.tsx ([c318dca](https://github.com/ExaDev/agent-comms/commit/c318dca674954a4046e087581a1913bd1b306d25))
* wrap void-returning callback in braces for no-confusing-void-expression ([b8ef5df](https://github.com/ExaDev/agent-comms/commit/b8ef5df06c9052c4c199ffbad72005540c8574c1))

### Styles

* prettier formatting ([fc54d6f](https://github.com/ExaDev/agent-comms/commit/fc54d6f3ae51830ef50ce541c5f8a02063a780fc))

## [1.15.1](https://github.com/ExaDev/agent-comms/compare/v1.15.0...v1.15.1) (2026-05-27)

### Bug Fixes

* use relative paths for GitHub Pages subpath deployment ([3ea54e4](https://github.com/ExaDev/agent-comms/commit/3ea54e428dea8cae61d82d9be30076e980a093c8))

## [1.15.0](https://github.com/ExaDev/agent-comms/compare/v1.14.0...v1.15.0) (2026-05-27)

### Features

* **bridge:** add mesh_set_visibility and mesh_get_visibility to buildAction ([374ad2d](https://github.com/ExaDev/agent-comms/commit/374ad2da9782a7a6a4772ec92fe6482927ade00b))
* **bridge:** add PWA manifest, offline caching, and installability ([3872e5f](https://github.com/ExaDev/agent-comms/commit/3872e5f426d5544bdb43b0e47092a3b6238ba88b))
* **bridge:** add root entry point for pi auto-discovery ([e16b39b](https://github.com/ExaDev/agent-comms/commit/e16b39b55b43cd0931c0bbd7c8e5448b14e51863))
* **bridge:** add service worker with push notification handling ([b91537c](https://github.com/ExaDev/agent-comms/commit/b91537c5431c6c4461399dd5b507979ff16fc3ab))
* **bridge:** add URL query parameter deep linking for rooms and DMs ([f4ce6e2](https://github.com/ExaDev/agent-comms/commit/f4ce6e26b8a02e7e5e098658feebd8792771e12c))
* **bridge:** enable TLS transport across all bridges ([927ee99](https://github.com/ExaDev/agent-comms/commit/927ee997ae080963da889f77bc892899746ed01d))
* **bridge:** integrate PushManager into web server ([51c7e64](https://github.com/ExaDev/agent-comms/commit/51c7e64d7d7a1185982913718c39478a33caec4a))
* **bridge:** pass discovery manager to CommsTool in all bridges ([ab302d6](https://github.com/ExaDev/agent-comms/commit/ab302d65780f5cd94f9e28d6957431050bdabbb2))
* **bridge:** restore project tree sidebar, agent rename, and routeAction ([74fd260](https://github.com/ExaDev/agent-comms/commit/74fd260fc2d92cac7a5c2e4f19a81311f8c1db32))
* **build:** add mesh-worker.ts as separate esbuild entry point ([c615bc8](https://github.com/ExaDev/agent-comms/commit/c615bc852bcb5cca34142f5d615bcdc5a1c00b8e))
* **core:** add bidirectional approval wire messages and types ([558c68b](https://github.com/ExaDev/agent-comms/commit/558c68b7833ca41fd788b0eea70907cf96df4b11))
* **core:** add cryptographic identity generation ([89ec5cb](https://github.com/ExaDev/agent-comms/commit/89ec5cb392ce683337af23ed33dcec45fdc1aadd))
* **core:** add discovery module with mDNS and Tailscale backends ([8063874](https://github.com/ExaDev/agent-comms/commit/80638740d2dd96679b0889a0830a0feec1a3f4df))
* **core:** add federation wire messages and types ([aca2526](https://github.com/ExaDev/agent-comms/commit/aca2526c35bd118a39cd20513f97bc4265a8ed19))
* **core:** add listener management and network interface discovery to MeshStore ([8bb9570](https://github.com/ExaDev/agent-comms/commit/8bb9570cebb9d4abe2a01b88a4c2ecb5cf9aeead))
* **core:** add mesh_discover, mesh_advertise, mesh_unadvertise action types ([fb9613b](https://github.com/ExaDev/agent-comms/commit/fb9613b3f1b6c98cc12a3faa928224d46ccec66e))
* **core:** add MeshVisibility type and stop() to discovery backends ([696f11d](https://github.com/ExaDev/agent-comms/commit/696f11dff47ece5e44cdfeafd2032b83939ef09f))
* **core:** add multi-listener coordinator support with per-listener policies ([cf897e8](https://github.com/ExaDev/agent-comms/commit/cf897e85f46dc3df6b2c6d3f01ce4816559497c4))
* **core:** add onPatch callback to MeshStore ([4fc5676](https://github.com/ExaDev/agent-comms/commit/4fc567600ff06dd1c155ff657cbf8d21e7e20428))
* **core:** add PushManager for browser push subscriptions ([1dad588](https://github.com/ExaDev/agent-comms/commit/1dad588ed4d839e9a3f858db161b33d4b07ff8a8))
* **core:** add TlsTransport with certificate pinning ([527429c](https://github.com/ExaDev/agent-comms/commit/527429ccc2ba8b94c6bd545e7163cc6922c9dd2b))
* **core:** add VAPID key generation for Web Push ([90ce608](https://github.com/ExaDev/agent-comms/commit/90ce608b218150cc9c7251f0845973087ab84494))
* **core:** add visibility state machine to DiscoveryManager ([3bd6326](https://github.com/ExaDev/agent-comms/commit/3bd6326d2d43d91e0e135dd527b676ead40c4433))
* **core:** add WebSocketTransport for browser mesh participation ([1dbe6c6](https://github.com/ExaDev/agent-comms/commit/1dbe6c6ae6be53e97fdcdbeef5bb2f93fb1780c7))
* **core:** export VAPID and PushManager from public API ([b68c4e7](https://github.com/ExaDev/agent-comms/commit/b68c4e78774716c6f2b70f189bdee720446ed119))
* **core:** handle discovery actions in CommsTool ([8cf06c8](https://github.com/ExaDev/agent-comms/commit/8cf06c8cfe6d2882d191542aa0f2242a70bd22ac))
* **core:** implement bidirectional connection approval ([5fd3d14](https://github.com/ExaDev/agent-comms/commit/5fd3d148996c6be924c41d25336fc25932b55ac9))
* **core:** implement FederationManager ([04bb349](https://github.com/ExaDev/agent-comms/commit/04bb349e9dce7f56da8beac22a1cb8af75f92fe7))
* **core:** implement TcpTransport with connection lifecycle and event dispatch ([a1d2196](https://github.com/ExaDev/agent-comms/commit/a1d21960af05a0ab16d921b75722d815c5ebd69b))
* **core:** implement Web Push encryption and VAPID signing ([eacaa95](https://github.com/ExaDev/agent-comms/commit/eacaa955e34ffb013d99c0f247a9d70de8840123))
* **core:** wire discovery backends into MeshStore and exports ([e545dde](https://github.com/ExaDev/agent-comms/commit/e545dde43fd9523b3c8b645c726d55d154760c2d))
* **core:** wire federation into MeshStore, CommsTool, and buildAction ([9d5a0ac](https://github.com/ExaDev/agent-comms/commit/9d5a0ac3d871530b41bb68c705a8fc514459aa9f))
* **core:** wire listener actions through CommsTool and bridge helpers ([5cb4a3b](https://github.com/ExaDev/agent-comms/commit/5cb4a3bf253d3262cd8ec5487c9a2af85ea44a4f))
* **core:** wire visibility through MeshStore and CommsTool ([0606977](https://github.com/ExaDev/agent-comms/commit/06069772803df0fdff870e975b8975fa713a93ab))
* **web:** add /ws/mesh bridge endpoint for browser mesh participation ([c22e44b](https://github.com/ExaDev/agent-comms/commit/c22e44bcb86a5ab53766b77dd5575eabd1dc40dd))
* **web:** add relay SharedWorker for cross-mesh message forwarding ([f9d6c31](https://github.com/ExaDev/agent-comms/commit/f9d6c31d09f377f485940bf381eecea73ec3b68a))
* **web:** add RelayClient main-thread API ([b163e66](https://github.com/ExaDev/agent-comms/commit/b163e66c65578d691114c727b89e07ed40e8726b))
* **web:** add RelayPanel component with relay configuration UI ([52b3eb7](https://github.com/ExaDev/agent-comms/commit/52b3eb7ba2b1598a98cf3665ae9aa2dc46cda4b1))
* **web:** add SharedWorker mesh node and main-thread MeshClient ([c889c91](https://github.com/ExaDev/agent-comms/commit/c889c911c42ce84f695bd9d33768c4a8ff9fcec6))
* **web:** integrate MeshClient into frontend for real-time mesh state ([b03bbd7](https://github.com/ExaDev/agent-comms/commit/b03bbd71a93ff5b68ee6bd87207ba36b2d53ce59))
* **web:** wire relay client into App, Sidebar, and main entry point ([df4b83e](https://github.com/ExaDev/agent-comms/commit/df4b83eefa3e43d7f7baf0389ed1dc547d883615))

### Bug Fixes

* **bridge:** share mesh store between pi bridge and web server ([6438629](https://github.com/ExaDev/agent-comms/commit/6438629e0f0cb1cd61b67de91a94fbb718c02a37))
* **build:** replace lint-staged with direct eslint in git hooks ([a495d81](https://github.com/ExaDev/agent-comms/commit/a495d818a167a3bb03002a8abd3aed9e0a1fe972))
* **ci:** remove stale _site upload-artifact step ([522e93b](https://github.com/ExaDev/agent-comms/commit/522e93bd20c84d5fcee67bae7c958f9b7c7a4ceb))
* **ci:** skip husky hooks during semantic-release ([05eb4bb](https://github.com/ExaDev/agent-comms/commit/05eb4bb795ec620c3cac2d84d6a59602192813f9))
* **core:** add federation stubs to FileStore and fix test narrowing ([b2abcab](https://github.com/ExaDev/agent-comms/commit/b2abcab41bacd54365fda445b03b02ef5039ebb6))
* **core:** handle EADDRINUSE race in coordinator election and graceful degradation ([b0c3894](https://github.com/ExaDev/agent-comms/commit/b0c3894b7eef749c1b55f1cd40d00e3f4ce01489))
* **core:** prevent event-loop starvation in delivery chain ([c54c07d](https://github.com/ExaDev/agent-comms/commit/c54c07d83528519bab0917c5dbcf2045fce46864))
* **core:** prevent untracked markRead timers after shutdown ([b45e215](https://github.com/ExaDev/agent-comms/commit/b45e215677d4c23b4fa8988c70a3645b4afd6be8))
* **core:** remove invalid adapter reference from meshGetVisibility ([58177a0](https://github.com/ExaDev/agent-comms/commit/58177a0a0b34f8e5b341e6617b199bfab69bd20e))
* **core:** resolve merge conflict leftovers in tool.ts ([90152dc](https://github.com/ExaDev/agent-comms/commit/90152dc8adc752ab4243c8ff9d70f858afd46bea))
* **core:** resolve merge conflicts from parallel agent integration ([9acf30c](https://github.com/ExaDev/agent-comms/commit/9acf30c05feff9c693e3454fe246180915070c39))
* **core:** resolve type errors from parallel agent integration ([c1e9af4](https://github.com/ExaDev/agent-comms/commit/c1e9af4c0acdffec05ce92536364aeb8dfec1a8c))
* **core:** use listener.server.close() in transport shutdown ([4c08bb0](https://github.com/ExaDev/agent-comms/commit/4c08bb06717fe9f6bc5a4a8b70340363c7e0790f))
* remove noInlineConfig to allow eslint-disable for legitimate casts ([e27af8d](https://github.com/ExaDev/agent-comms/commit/e27af8d3b11c1522289af650d5ab38cdf9388c1a))
* resolve all ESLint errors with proper type narrowing and runtime validation ([8d47f7d](https://github.com/ExaDev/agent-comms/commit/8d47f7d386ba56887560f3813497c5191185202f))
* resolve CI type errors and lint failures ([7ffa4f3](https://github.com/ExaDev/agent-comms/commit/7ffa4f3b9058e40859d164d1a8dcca4a8e75cbf9))
* resolve TypeScript errors from satisfies-based type narrowing ([036b603](https://github.com/ExaDev/agent-comms/commit/036b603f687f2f7957391da4425c189859cbd16f))
* **test:** intercept transport events for listener policy test ([b9a0d07](https://github.com/ExaDev/agent-comms/commit/b9a0d07a9d44d38faa3e5d81c4fa314d1c5f07c4))

### Refactoring

* **bridge:** separate folder toggle from directory room selection ([ae2a898](https://github.com/ExaDev/agent-comms/commit/ae2a89809624ddfdf1b430d9bc4776c3ae2c3b71))
* **core:** extract wire protocol and transport interface ([852dc5f](https://github.com/ExaDev/agent-comms/commit/852dc5fde37c4025739cfe377560c1d657192af0))
* **core:** inject transport into MeshStore via DI ([1ab25b0](https://github.com/ExaDev/agent-comms/commit/1ab25b045fa43cd86cf7e6fff767000813e67454))

### Styles

* apply prettier formatting across codebase ([7879d3b](https://github.com/ExaDev/agent-comms/commit/7879d3b77a833a8a562d30f1355a1c36f6a8d181))

### Tests

* add federation integration tests ([19b2241](https://github.com/ExaDev/agent-comms/commit/19b2241d18e9b9d2cd2f8d957762dc7582e3128a))
* add visibility integration tests and test:visibility script ([2ac7298](https://github.com/ExaDev/agent-comms/commit/2ac7298e310ca33fad1f52a15a2f78afb0085ace))
* **core:** add delivery receipt integration tests ([6a59a65](https://github.com/ExaDev/agent-comms/commit/6a59a65cb0edd2803a7da4af9a161c624dbf89df))
* **core:** add listener policy integration test ([386bbac](https://github.com/ExaDev/agent-comms/commit/386bbacb6a1ef28a88c1b726b7d5d34d693212c2))

### Build

* **web:** add relay-worker.ts as separate esbuild IIFE entry point ([6f0f569](https://github.com/ExaDev/agent-comms/commit/6f0f56911588b35de0bf04f862e62fae2d9c524f))

### CI

* deploy PWA to GitHub Pages on push to main ([c9176c1](https://github.com/ExaDev/agent-comms/commit/c9176c1099feefb1d04ac82098083f8b8c03a472))
* trigger Pages deployment ([1458e38](https://github.com/ExaDev/agent-comms/commit/1458e38d0e78e12e210b031d7ed55932b9b3973a))

### Chores

* **ci:** update to Node 26 and latest action versions ([665e14f](https://github.com/ExaDev/agent-comms/commit/665e14f7bb66086ab9dab7789af541dbc2761a53))
* ignore local .worktrees/ directories ([11e1a29](https://github.com/ExaDev/agent-comms/commit/11e1a2900dd2df7bf2765361e865bc6815b2d5b7))

## [1.14.0](https://github.com/ExaDev/agent-comms/compare/v1.13.0...v1.14.0) (2026-05-25)

### Features

* **bridge:** add buildProjectTree function with unit tests ([86d0250](https://github.com/ExaDev/agent-comms/commit/86d02500983c6de343345dc5fd0d43923f812875))
* **bridge:** add footer status line with project room, web URL, and unread count ([9ce0811](https://github.com/ExaDev/agent-comms/commit/9ce08117356372fc9ec18d4b34ab47266f27dd9d))
* **bridge:** add ProjectTree component and rebuild sidebar ([2c38d16](https://github.com/ExaDev/agent-comms/commit/2c38d16eff892cba1d046d3a5e02b6d9c19c0d34))
* **bridge:** categorise delivery events as actionable vs informational ([bffbedb](https://github.com/ExaDev/agent-comms/commit/bffbedb1cc11654f5afdb63d8c5da4fe8fea7359))
* **cli:** add /comms-url slash command ([0877b98](https://github.com/ExaDev/agent-comms/commit/0877b986a36fc0bc94c2258a6641816e6f55bc27))
* **core:** add agent renaming via name_changed event and rename_agent action ([1740a1a](https://github.com/ExaDev/agent-comms/commit/1740a1ad978ab71f23fd59bcf596e5f5b6047a72))
* **core:** add isActionableEvent for delivery event classification ([12cc749](https://github.com/ExaDev/agent-comms/commit/12cc7499170843183841e0333a0458dad1529d6d))
* **core:** auto-create project rooms per working directory ([a44a52a](https://github.com/ExaDev/agent-comms/commit/a44a52a172afb909a3939fbe6c27ec03b85e12cc))

### Bug Fixes

* **bridge:** add required display field to sendMessage call ([5721170](https://github.com/ExaDev/agent-comms/commit/5721170e48068af722291a81b7ba2567b8813434))
* **bridge:** correct sendMessage API usage and add name_changed to TUI ([40fd3e4](https://github.com/ExaDev/agent-comms/commit/40fd3e47113d155805d8473c69d1fb26934916b3))
* **bridge:** fix handler return type and exclude frontend tests from tsc ([f962966](https://github.com/ExaDev/agent-comms/commit/f962966f6eb55ef49776e22591a39b6a71be0087))
* **bridge:** fix TypeScript errors in tests and command handler ([d7aef53](https://github.com/ExaDev/agent-comms/commit/d7aef53b2e1410927fdb31049150b0ee12711d29))
* **bridge:** resolve ESLint errors in web UI components and tests ([ddce4b9](https://github.com/ExaDev/agent-comms/commit/ddce4b9854a28ab6af2b27a0fb52bb9ac5e8f68f))
* **bridge:** rewrite garbled pi bridge index from reconstruction ([4efcdff](https://github.com/ExaDev/agent-comms/commit/4efcdff1d4d2f1500b112e9c8b63ac5e3056ad0e))
* **bridge:** use requireElement with tag for join form inputs ([fc7019a](https://github.com/ExaDev/agent-comms/commit/fc7019a96d3d89b2815c47bc1ea479eab9f1331c))
* **build:** deduplicate package.json keys and add missing preact dependency ([8a10193](https://github.com/ExaDev/agent-comms/commit/8a1019372131fc99dec59abbf374404bcb437664))
* **build:** exclude hanging multi-process integration tests from pnpm test ([c43cca3](https://github.com/ExaDev/agent-comms/commit/c43cca3b470da431d59abfd8668453105c8b67e2))
* **build:** remove stale imperative files and fix project-tree.ts ([642dcac](https://github.com/ExaDev/agent-comms/commit/642dcacd99571c68dcd839e54dedc01c48a6a5c1))
* **core:** remove duplicate isActionableEvent export ([8a50ae8](https://github.com/ExaDev/agent-comms/commit/8a50ae847bd7b52826d8b3349d815ac35a686133))
* **lint:** add test files to allowDefaultProject and fix prettier formatting ([35a831f](https://github.com/ExaDev/agent-comms/commit/35a831ffaa71c1ca2b37d7734ce882ce64b9c238))
* **lint:** downgrade require-await to warning and fix prettier formatting ([9d751a8](https://github.com/ExaDev/agent-comms/commit/9d751a857dc0b88d70943655ef0eb41f3acfb6bc))
* **lint:** rename JSX test files to .tsx and delete stale duplicates ([5d16af2](https://github.com/ExaDev/agent-comms/commit/5d16af2698ebef3719215875ef42cdae8e8d1835))
* **lint:** resolve all ESLint errors flagged by CI ([4bcf690](https://github.com/ExaDev/agent-comms/commit/4bcf6905c52c794d697e2afc22c3a1cbac03f300))
* **lint:** restore async handler, add non-nullable-type-assertion-style to test overrides ([0eeb670](https://github.com/ExaDev/agent-comms/commit/0eeb670d54a6acbb25459c4aa38b5f0d0715c1d3))
* **mesh:** deduplicate delivery events and clean up stale peers ([f78ba74](https://github.com/ExaDev/agent-comms/commit/f78ba7442a4cece22ea272290e72c69a169fffcc))
* **mesh:** deduplicate delivery events at the MeshStore level ([d7d67c5](https://github.com/ExaDev/agent-comms/commit/d7d67c557a36c4be66c9e9965a69744fd34af93d))
* **mesh:** merge members and subscribedRooms on patch receive ([3406c4e](https://github.com/ExaDev/agent-comms/commit/3406c4ec66389c775628e0a46b0ef0fb0fa3001f))
* **mesh:** only owning store broadcasts agent offline status ([d84e227](https://github.com/ExaDev/agent-comms/commit/d84e22780221ac317cfee20ead9a3e5f10a3dd43))
* **mesh:** prevent duplicate name_changed delivery to agent in room ([469dce3](https://github.com/ExaDev/agent-comms/commit/469dce35bd42bf985ab7fede87ed9478ce2a9e48))
* **mesh:** skip setAgentOffline if agent is already offline ([0175a55](https://github.com/ExaDev/agent-comms/commit/0175a55db874c54fa784cfb404e6747e494f8030))
* **tool:** route /join and /leave through local handlers for correct state ([7a8eb36](https://github.com/ExaDev/agent-comms/commit/7a8eb3668def6369ef8b82e95954443a1c20c9fc))

### Refactoring

* **bridge:** replace imperative DOM with Preact components ([e0699d6](https://github.com/ExaDev/agent-comms/commit/e0699d6f68ae7bd0782a4e2cc0b31c7331e03c4b))
* **bridge:** serve frontend as static assets instead of generated TS ([c700219](https://github.com/ExaDev/agent-comms/commit/c700219085faabddc743d5b3e95f0a703a60f34e))
* **web:** extract inline HTML frontend into TypeScript modules ([c272bd0](https://github.com/ExaDev/agent-comms/commit/c272bd09849e0f08531f3f20252d0eddface57da))

### Tests

* **bridge:** add message conversion unit tests, component tests, and web server integration tests ([9449ce5](https://github.com/ExaDev/agent-comms/commit/9449ce5f2327c48d74c0d33943978085035819e4))

## [1.13.0](https://github.com/ExaDev/agent-comms/compare/v1.12.0...v1.13.0) (2026-05-23)

### Features

* **bridge:** add web_url action to agent_comms tool ([db3d73e](https://github.com/ExaDev/agent-comms/commit/db3d73ed2a86abf69ac93680de030f4dae8439e6))
* **bridge:** enable DM by clicking agent in sidebar ([5d6cb33](https://github.com/ExaDev/agent-comms/commit/5d6cb33db5b0c08471eb5e2545a8cee443632d2d))

### Refactoring

* **bridge:** extract inline HTML frontend into TypeScript modules ([196dc6b](https://github.com/ExaDev/agent-comms/commit/196dc6bbc4071db77ffd5281b6e9395d93bb001a))

### Tests

* **bridge:** add Playwright e2e tests for web UI ([a263eeb](https://github.com/ExaDev/agent-comms/commit/a263eeb53e4a3836bb519641d134dd17875650c1))
* **bridge:** expand unit and e2e test coverage ([ee9c0d4](https://github.com/ExaDev/agent-comms/commit/ee9c0d4b70668e37fabc155c6d8308c5d80fbc5a))

### Chores

* **build:** adopt typed test file suffix convention ([b46dc4b](https://github.com/ExaDev/agent-comms/commit/b46dc4b8ffe2657f6e43e935fb1fa9ce290fe289))
* **build:** fix pre-push ESLint errors ([ffc1408](https://github.com/ExaDev/agent-comms/commit/ffc1408273518921c52a9d813cc7ad95ee38c877))
* **build:** relax ESLint rules for test files ([d15fe76](https://github.com/ExaDev/agent-comms/commit/d15fe76d7c581e5d114f66484b8dfaf1094df5b8))

## [1.12.0](https://github.com/ExaDev/agent-comms/compare/v1.11.0...v1.12.0) (2026-05-21)

### Features

* add commitlint and lint-staged ([020fbdf](https://github.com/ExaDev/agent-comms/commit/020fbdf46115b99ff8e5b2c711f5156229e0446d))

## [1.11.0](https://github.com/ExaDev/agent-comms/compare/v1.10.2...v1.11.0) (2026-05-21)

### Features

* bump README version badge on release ([73bea55](https://github.com/ExaDev/agent-comms/commit/73bea55d18b6e4cd7eb26d5b823e73bb247cde30))

### Documentation

* add badges to README ([4d640f9](https://github.com/ExaDev/agent-comms/commit/4d640f9f7f41788c7200d32b00622f9c4941b538))

### Styles

* fix prettier formatting in sync-release-metadata ([33140fd](https://github.com/ExaDev/agent-comms/commit/33140fde2ebffc129b864c19b96a380888343da3))

## [1.10.2](https://github.com/ExaDev/agent-comms/compare/v1.10.1...v1.10.2) (2026-05-21)

### Chores

* filter release commits from CHANGELOG.md ([6513495](https://github.com/ExaDev/agent-comms/commit/6513495bde7f1a6d29abf8bf24fbad2979ab2fd6))

## [1.0.0](https://github.com/ExaDev/agent-comms/releases/tag/v1.0.0) (2026-04-27)

### Features

* add npm publishing config — entry points, exports, provenance, packageManager ([8d87c31](https://github.com/ExaDev/agent-comms/commit/8d87c3102aa378756ef60ad1aafa19efcc06df54))
* add no-pointless-reassignments custom rule ([3f49ba6](https://github.com/ExaDev/agent-comms/commit/3f49ba6e6406edc4f8d3951b43f8f75642fdb192))
* add setup CLI with harness auto-detection ([c8fae13](https://github.com/ExaDev/agent-comms/commit/c8fae1315efe1e4718850ded09b3533cd4383a00))
* add Codex and OpenCode bridges, extract shared helpers, make harness pluggable ([489376b](https://github.com/ExaDev/agent-comms/commit/489376bf7801ba51d8f289d5572c846edac4df97))
* add Codex and OpenCode bridges, fix types and deps ([25c2d2e](https://github.com/ExaDev/agent-comms/commit/25c2d2ea746c2409dbfe9ac227a9ac23c9a39b6e))
* add pi extension bridge with delivery watcher ([c8ef78a](https://github.com/ExaDev/agent-comms/commit/c8ef78a13087c92a321ea5c22afed5686437b690))
* add Claude Code MCP channel server bridge ([b20fd11](https://github.com/ExaDev/agent-comms/commit/b20fd11c1d0ac99c258cab4b907ca29a4a5e356c))
* add barrel export for bus protocol, store, and tool ([11b83c3](https://github.com/ExaDev/agent-comms/commit/11b83c3146ddd2997cae9134fcf69d3df83a0c60))
* add BusAction tool handler with human-readable results ([e0025f9](https://github.com/ExaDev/agent-comms/commit/e0025f962ef3ebee074a582c85952dae7b750bde))
* add filesystem-based bus store — agents, rooms, DMs, delivery ([fd05a5e](https://github.com/ExaDev/agent-comms/commit/fd05a5e721090572872d35d7f343896442c3a658))
* add minimal nanoid utility using crypto.getRandomValues ([c39d1f5](https://github.com/ExaDev/agent-comms/commit/c39d1f51f84ee134957fc7b7f88679b9ae029055))
* add bus protocol types — identity, rooms, messages, delivery events ([5d33018](https://github.com/ExaDev/agent-comms/commit/5d330189d0da922ad44f6fb67afebb048385a685))

### Bug Fixes

* remove MCP_TOOL_SCHEMA alias, add typebox dep, fix eslint config ([cf1c335](https://github.com/ExaDev/agent-comms/commit/cf1c335c3b2fd4219ebcb244d4f452a05bc4b2f4))
* resolve type errors — narrow undefined access, use Zod schema for MCP input ([bb23867](https://github.com/ExaDev/agent-comms/commit/bb23867be30382b5f0522a59d5bc09a01ce34398))
* resolve all ESLint errors (0 errors remaining) ([1d863fc](https://github.com/ExaDev/agent-comms/commit/1d863fc988c56e9a85e3a7f0c1c1fb8d299eac91))
* copy cli.ts to temp dir for npx execution ([174f297](https://github.com/ExaDev/agent-comms/commit/174f29797693018f535e379dfb84f9099e78a929))
* add .js shim for npx compatibility ([3abbbe1](https://github.com/ExaDev/agent-comms/commit/3abbbe14269f46cbff55e3c7e2ce3b41fb1d557b))

### Refactoring

* rename package from agent-bus to agent-comms ([f513c22](https://github.com/ExaDev/agent-comms/commit/f513c22a6ffacedc3b9db3846b822be89058e34d))
* move CLI to src/cli.ts, rename bin to bin.js ([09e78ec](https://github.com/ExaDev/agent-comms/commit/09e78ecc2206f4896df69a3dd78c762a2ea6c9e1))
* convert bin and stop hook to TypeScript, run via tsx ([dd57267](https://github.com/ExaDev/agent-comms/commit/dd57267bfc190e0616486fffd2ace72bc5239095))
* make AgentIdentity.harness a plain string ([64d41e2](https://github.com/ExaDev/agent-comms/commit/64d41e2865f48e4ee70a6a0cb2d44b7196e0af01))

### Documentation

* use literal path placeholders in JSON/TOML configs ([01595dc](https://github.com/ExaDev/agent-comms/commit/01595dca1bdcfd9b54ec720041d870a8e2a4c2f0))
* replace hardcoded ~/Developer/agent-bus/ paths with $AGENT_BUS_DIR ([fd2397d](https://github.com/ExaDev/agent-comms/commit/fd2397da890e06f26462d684dc5305f331fad5f9))
* remove project structure and implicit file paths from README ([37d1a98](https://github.com/ExaDev/agent-comms/commit/37d1a989720886846779ae271274c3b12bd66367))
* add README with symlinked AGENTS.md and CLAUDE.md ([50dcdf9](https://github.com/ExaDev/agent-comms/commit/50dcdf9ebbe47df623000e5498417b67d6dd9009))

### Build

* update pnpm-lock.yaml ([b823e41](https://github.com/ExaDev/agent-comms/commit/b823e415ca14ea4bfaf653ff4d29c2d073bbe143))
* add release.config.mjs — semantic-release configuration ([552ea2a](https://github.com/ExaDev/agent-comms/commit/552ea2a86c3725c0bcbc2b6cc585504347349591))
* add semantic-release with conventionalcommits preset ([adbca55](https://github.com/ExaDev/agent-comms/commit/adbca55abd2e8bf2b55f4beb5ef4762169782eaa))
* pin Node 22 via .tool-versions ([db2df31](https://github.com/ExaDev/agent-comms/commit/db2df31f3479283ddf89d65243c841312d11d226))
* initialise project scaffolding with TypeScript config ([8d004c0](https://github.com/ExaDev/agent-comms/commit/8d004c006ea00526cc5cd4f26aaa63c65c87dd9a))

### CI

* add GitHub Actions workflow — lint, typecheck, test, release ([9f84539](https://github.com/ExaDev/agent-comms/commit/9f84539529e3e1bc89b307e9fbbbdfc3e2e31d7a))

### Chores

* add *.tgz to gitignore ([f44e9a5](https://github.com/ExaDev/agent-comms/commit/f44e9a5ba34e35974452222d6c8207b3cb1636b3))
* clean up stale .mcp.json from local testing ([61b9e08](https://github.com/ExaDev/agent-comms/commit/61b9e08b3abb5b8ea17a779518ad730b60acb23a))
* switch from npm to pnpm ([59849ec](https://github.com/ExaDev/agent-comms/commit/59849ec7d4686aa7094a664e5ed5ae658ec3f0df))

### Other

*  ([0eed337](https://github.com/ExaDev/agent-comms/commit/0eed33701f2a626d1d34ed28c233f43620eb5f9a))

## [1.0.1](https://github.com/ExaDev/agent-comms/compare/v1.0.0...v1.0.1) (2026-04-27)

### Bug Fixes

* remove registry-url from setup-node to allow OIDC trusted publishing ([8f13fc9](https://github.com/ExaDev/agent-comms/commit/8f13fc919aa2074f412465ce66b823bd22967229))

## [1.0.2](https://github.com/ExaDev/agent-comms/compare/v1.0.1...v1.0.2) (2026-04-27)

### CI

* bump actions to latest — checkout@v5, pnpm@v5, setup-node@v6 ([c284a35](https://github.com/ExaDev/agent-comms/commit/c284a35903f9ce8c859ce343109fe565340e2d3d))

## [1.0.3](https://github.com/ExaDev/agent-comms/compare/v1.0.2...v1.0.3) (2026-04-27)

### CI

* configure dependabot for npm and github-actions weekly updates ([72fb7ce](https://github.com/ExaDev/agent-comms/commit/72fb7ce8d3cc409e7beeb6ee584cbd27c51dddf5))

## [1.0.4](https://github.com/ExaDev/agent-comms/compare/v1.0.3...v1.0.4) (2026-04-27)

### Bug Fixes

* add bun types to tsconfig to resolve lint errors ([ef62e40](https://github.com/ExaDev/agent-comms/commit/ef62e402c7090dd4fc1da7c3f4887528a2e7091f))

### Build

* accept dependabot dep bumps and lockfile update ([0dcc5b3](https://github.com/ExaDev/agent-comms/commit/0dcc5b309bb6d728e4fe880d6a1f94618c5e9063))

### CI

* bump node to lts/24, add husky pre-push hook ([8a036ea](https://github.com/ExaDev/agent-comms/commit/8a036ea4f946acc34db7c38c73528284378d7899))

### Chores

* set 7-day minimum release age in project .npmrc ([600f2cb](https://github.com/ExaDev/agent-comms/commit/600f2cbd854a565e82ed544bee52b821789d6950))

## [1.0.5](https://github.com/ExaDev/agent-comms/compare/v1.0.4...v1.0.5) (2026-04-27)

### Documentation

* update README install instructions for npm registry ([1231709](https://github.com/ExaDev/agent-comms/commit/1231709ab5b0591c40650c2f51e23eb4a678b087))

## [1.0.6](https://github.com/ExaDev/agent-comms/compare/v1.0.5...v1.0.6) (2026-04-27)

### Refactoring

* remove bin.js shim, use compiled dist/cli.js directly ([3ba1752](https://github.com/ExaDev/agent-comms/commit/3ba17522b6fcee9e63fb25c32af4cd60f15015e3))

## [1.0.7](https://github.com/ExaDev/agent-comms/compare/v1.0.6...v1.0.7) (2026-04-27)

### Bug Fixes

* add shebang to dist/cli.js via build step ([22b99d9](https://github.com/ExaDev/agent-comms/commit/22b99d99fe933231f2c9e3025b203873696c7c2b))

## [1.0.8](https://github.com/ExaDev/agent-comms/compare/v1.0.7...v1.0.8) (2026-04-27)

### Bug Fixes

* handle missing .mcp.json when configuring Claude Code bridge ([4dc967c](https://github.com/ExaDev/agent-comms/commit/4dc967c6be0f9548ab39a3ae88dbfdea8ab4e5a3))

## [1.0.9](https://github.com/ExaDev/agent-comms/compare/v1.0.8...v1.0.9) (2026-04-27)

### Refactoring

* replace bridge child process spawns with in-process static imports ([c4bfa9f](https://github.com/ExaDev/agent-comms/commit/c4bfa9f820534755d9954597bfc68527f963c0d8))

## [1.0.10](https://github.com/ExaDev/agent-comms/compare/v1.0.9...v1.0.10) (2026-04-27)

### Bug Fixes

* move @modelcontextprotocol/sdk to production dependencies ([0a018db](https://github.com/ExaDev/agent-comms/commit/0a018db32ad0c0b40bbcc693b2fc3a48fe3a8b9c))

## [1.0.11](https://github.com/ExaDev/agent-comms/compare/v1.0.10...v1.0.11) (2026-04-27)

### Bug Fixes

* remove all stale agent-comms/agent-bus pi extension paths ([a81bd7a](https://github.com/ExaDev/agent-comms/commit/a81bd7a84e6eedb26bac45678c33745e8d7a8a2e))

## [1.0.12](https://github.com/ExaDev/agent-comms/compare/v1.0.11...v1.0.12) (2026-04-27)

### Bug Fixes

* isolate agent identity per harness ([fbded01](https://github.com/ExaDev/agent-comms/commit/fbded01f161e04c3a76db622a7c2f2554127cf16))

## [1.0.13](https://github.com/ExaDev/agent-comms/compare/v1.0.12...v1.0.13) (2026-04-27)

### Bug Fixes

* isolate agent identity per harness and working directory ([15585f8](https://github.com/ExaDev/agent-comms/commit/15585f8f0500d7e0625a9b49f21f4d18b486942d))

## [1.0.14](https://github.com/ExaDev/agent-comms/compare/v1.0.13...v1.0.14) (2026-04-27)

### Bug Fixes

* deliver incoming messages as steering messages ([465416c](https://github.com/ExaDev/agent-comms/commit/465416c54e9ca9b053761e9e4bcc1fbdcfc42124))

## [1.1.0](https://github.com/ExaDev/agent-comms/compare/v1.0.14...v1.1.0) (2026-04-27)

### Features

* add Codex PostToolUse hook for mid-turn message delivery ([378805e](https://github.com/ExaDev/agent-comms/commit/378805e90eb57e5b667bd54a125978a08188d32d))

## [1.2.0](https://github.com/ExaDev/agent-comms/compare/v1.1.0...v1.2.0) (2026-04-28)

### Features

* add stale agent cleanup via PID probing (coordinator) ([3561bd7](https://github.com/ExaDev/agent-comms/commit/3561bd7027b40e6b079c67891c0d6f22f96d7414))
* persist MeshStore identity to disk for cross-restart recovery ([de2ad42](https://github.com/ExaDev/agent-comms/commit/de2ad423de89677c5fe45ce5ebef1bec795d55a6))
* wire MeshStore into all bridges, remove filesystem polling ([c337e03](https://github.com/ExaDev/agent-comms/commit/c337e0328355144efa7ea03e14c0c8518be3af60))
* add generic MCP bridge for any MCP-compatible harness ([addc0b5](https://github.com/ExaDev/agent-comms/commit/addc0b5fc3282531827eaab7e997c58254680013))
* add Claude Code marketplace manifest ([81b911c](https://github.com/ExaDev/agent-comms/commit/81b911cc32e914b71afc070de81a295c65b4f9d5))
* add Claude Code plugin manifest and pi package manifest ([10a254e](https://github.com/ExaDev/agent-comms/commit/10a254ee32f9d5ce46f51705a9621399105dc0f7))

### Bug Fixes

* isolate test meshes on separate ports ([eb6b407](https://github.com/ExaDev/agent-comms/commit/eb6b4076256b23370c263e284fcef42a44dac9f7))
* make tests resilient to stale mesh state between runs ([8d44fc6](https://github.com/ExaDev/agent-comms/commit/8d44fc69dc0f7cb6773d76b5962634d810c1dc01))
* merge state_sync instead of replacing — prevents losing local state ([732b9a0](https://github.com/ExaDev/agent-comms/commit/732b9a023ec9d26dd48c43fd4db83609f9a46b88))
* remove identity file persistence — incompatible with concurrent sessions ([1164098](https://github.com/ExaDev/agent-comms/commit/11640986d28dd498502c60139706d49aa8157d82))

### Refactoring

* move CommsError import to top of mesh-store.ts ([6ee7fb0](https://github.com/ExaDev/agent-comms/commit/6ee7fb0c88938e40a0a1c21dcb965e746afa7d63))
* remove Codex hooks — delivery now handled by MeshStore ([c7ba9dc](https://github.com/ExaDev/agent-comms/commit/c7ba9dc45068515a63e57c7c288ad86f0d4e55d0))
* rename Bus to Comms, extract interface, add TCP mesh store ([bbfbacf](https://github.com/ExaDev/agent-comms/commit/bbfbacfefab8032b9937b4eae4d3fff904bfcaf2))

### Documentation

* update README and package description for TCP mesh architecture ([5600f08](https://github.com/ExaDev/agent-comms/commit/5600f08e4c16bfe157a357840f35e09a941c0f04))
* document generic MCP bridge for any MCP-compatible harness ([2e1d5f5](https://github.com/ExaDev/agent-comms/commit/2e1d5f51bb16c6ccc62351398fb515b5a0d7db94))
* add marketplace setup to Claude Code install instructions ([ad62cdb](https://github.com/ExaDev/agent-comms/commit/ad62cdb7cef163b99b0cc7986036a82fe5209318))
* fix pi and Claude Code install commands ([257d517](https://github.com/ExaDev/agent-comms/commit/257d5173fb0d2b9127c773c05428615c9ad1c60a))
* add Claude Code and pi install instructions to README ([dfa61a3](https://github.com/ExaDev/agent-comms/commit/dfa61a3d8ed0e192413f89d291431798eb9ddc66))

### Tests

* add MeshStore end-to-end test ([2256965](https://github.com/ExaDev/agent-comms/commit/2256965f0ec0f98b55e853949b59ba821daab354))

### Chores

* update lockfile after dependency resolution ([a253ae9](https://github.com/ExaDev/agent-comms/commit/a253ae9a6c6905d2a21c027b0fe793c6bab72582))

## [1.3.0](https://github.com/ExaDev/agent-comms/compare/v1.2.0...v1.3.0) (2026-04-28)

### Features

* room member awareness — join roster and status change notifications ([2399f89](https://github.com/ExaDev/agent-comms/commit/2399f89408d361cb46eace37d7c4ca72676262e8))

## [1.3.1](https://github.com/ExaDev/agent-comms/compare/v1.3.0...v1.3.1) (2026-04-28)

### Documentation

* add motivation section, fix broken install path, improve punctuation ([a57b465](https://github.com/ExaDev/agent-comms/commit/a57b4658a2828b8a7889da908b2199368883038c))

## [1.4.0](https://github.com/ExaDev/agent-comms/compare/v1.3.1...v1.4.0) (2026-04-28)

### Features

* automatic delivery status and read receipts ([b61e995](https://github.com/ExaDev/agent-comms/commit/b61e995a641e67117ea690d58f489dc3e51162c5))

## [1.4.1](https://github.com/ExaDev/agent-comms/compare/v1.4.0...v1.4.1) (2026-04-28)

### Documentation

* add delivery status, read receipts, member awareness to README ([d55928f](https://github.com/ExaDev/agent-comms/commit/d55928fd2fb4fb3d37d4e0eaf5c690c608f76fa5))

## [1.4.2](https://github.com/ExaDev/agent-comms/compare/v1.4.1...v1.4.2) (2026-04-28)

### Documentation

* replace ASCII diagrams with Mermaid in README ([97ecf78](https://github.com/ExaDev/agent-comms/commit/97ecf78f9761d020a7f64ce4e10daf161036887a))

## [1.4.3](https://github.com/ExaDev/agent-comms/compare/v1.4.2...v1.4.3) (2026-04-28)

### Refactoring

* rename "bus" to "mesh" in package.json and plugin manifest ([9954bbf](https://github.com/ExaDev/agent-comms/commit/9954bbf77e57db32462b180c2be17d7828746fab))
* rename "bus" to "comms" in FileStore comments and default path ([21f0894](https://github.com/ExaDev/agent-comms/commit/21f089490b271da2429990216dd986990b936d81))
* rename "bus" to "mesh" in CLI, remove legacy "agent-bus" detection ([9ea8934](https://github.com/ExaDev/agent-comms/commit/9ea8934ff4e1b4c2c5005dca74ae52bdf007753f))
* rename "bus" to "mesh" in plugin marketplace manifest ([7e03c89](https://github.com/ExaDev/agent-comms/commit/7e03c89aed1ca39227c885cac10a4232243a2fe6))
* rename "bus" to "mesh" in bridge tool descriptions ([5c0807e](https://github.com/ExaDev/agent-comms/commit/5c0807ec4d19794f9aee4a64fa43cafe4e521f97))

## [1.5.0](https://github.com/ExaDev/agent-comms/compare/v1.4.3...v1.5.0) (2026-04-28)

### Features

* add user bridge — TUI, web UI, and non-interactive CLI ([97ef406](https://github.com/ExaDev/agent-comms/commit/97ef4067c8f43d7996396cacd5d04178fb0a3379))

## [1.6.0](https://github.com/ExaDev/agent-comms/compare/v1.5.0...v1.6.0) (2026-04-28)

### Features

* auto-start web UI from every bridge ([5c1af03](https://github.com/ExaDev/agent-comms/commit/5c1af036228b277539b18eb3cb8986d5ab20eeb7))

## [1.7.0](https://github.com/ExaDev/agent-comms/compare/v1.6.0...v1.7.0) (2026-04-29)

### Features

* add decline_invite action with reason message ([809a87f](https://github.com/ExaDev/agent-comms/commit/809a87f36bf797079e77b314596c3d99a0d90160))
* richer formatDeliveryEvent for room invites ([6f570f7](https://github.com/ExaDev/agent-comms/commit/6f570f7d95cfca48362d4397ed37f11f95fe03b4))
* enrich room_invite event with room description, inviter name and cwd ([2b5c3f0](https://github.com/ExaDev/agent-comms/commit/2b5c3f037e3128808e57703ae826b371ecfb8fd2))
* show cwd and subscribed rooms in list_agents output ([d260d10](https://github.com/ExaDev/agent-comms/commit/d260d1025a5c04b61f070e726e32ab4c85b154ec))
* expose cwd on AgentIdentity ([1104da2](https://github.com/ExaDev/agent-comms/commit/1104da23a6bbacad6bcdca03d96dd65ee092ecce))

### Styles

* fix prettier and eslint violations from pre-push hook ([d6eabd1](https://github.com/ExaDev/agent-comms/commit/d6eabd1926b17ec43d26173485de45950180d7a5))

## [1.8.0](https://github.com/ExaDev/agent-comms/compare/v1.7.0...v1.8.0) (2026-05-08)

### Features

* use dynamic port, await controller init, return structured handle ([48ae0b4](https://github.com/ExaDev/agent-comms/commit/48ae0b414f4f3ef2f1387a12d542242fba55b19c))

### Bug Fixes

* shut down web server before bridge store on session end ([a664b4b](https://github.com/ExaDev/agent-comms/commit/a664b4bfad75a834ff9b3fdf0b9deff48364ab66))
* track and destroy all TCP sockets on shutdown ([4199447](https://github.com/ExaDev/agent-comms/commit/419944705e9bd4badceaa5781dcdc8c754f644bd))

## [1.8.1](https://github.com/ExaDev/agent-comms/compare/v1.8.0...v1.8.1) (2026-05-21)

### Refactoring

* replace custom banEslintDisable rule with noInlineConfig ([30fc24b](https://github.com/ExaDev/agent-comms/commit/30fc24b9d760e7fca0ae3627a8f3d9f453ab5640))

### Chores

* add .pi/ to gitignore ([1ca0e0d](https://github.com/ExaDev/agent-comms/commit/1ca0e0d56e9f9b40ac4f7dd127c8e12220736bbe))

## [1.8.2](https://github.com/ExaDev/agent-comms/compare/v1.8.1...v1.8.2) (2026-05-21)

### Bug Fixes

* add error listener to coordinator server sockets ([833aeef](https://github.com/ExaDev/agent-comms/commit/833aeef17e58d8d72e1a25ac8054b2bfaf0e09ef))

### Tests

* coordinator survives ECONNRESET on accepted socket ([2d8c34e](https://github.com/ExaDev/agent-comms/commit/2d8c34eaec14c1e400a83f9dc991a6d02781d32f))
* coordinator survives ECONNRESET on accepted socket ([567a896](https://github.com/ExaDev/agent-comms/commit/567a8961c4f8dc8fd87475d7aee5b97dd3135182))

## [1.9.0](https://github.com/ExaDev/agent-comms/compare/v1.8.2...v1.9.0) (2026-05-21)

### Features

* publish agent-comms to the MCP Registry ([89c2a4a](https://github.com/ExaDev/agent-comms/commit/89c2a4aa075da0123c2e18d302994e7ceab0ba32))

### Refactoring

* rename release config to TypeScript ([a8c6eb7](https://github.com/ExaDev/agent-comms/commit/a8c6eb711d39cbc61ab06b8f424c2b8fc2598c19))

## [1.9.1](https://github.com/ExaDev/agent-comms/compare/v1.9.0...v1.9.1) (2026-05-21)

### Bug Fixes

* correct MCP Registry name casing to io.github.ExaDev ([d788fe0](https://github.com/ExaDev/agent-comms/commit/d788fe05fc84c70f486fc6975e58e8493edf20c2))

## [1.10.0](https://github.com/ExaDev/agent-comms/compare/v1.9.1...v1.10.0) (2026-05-21)

### Features

* add changelog generation to release pipeline ([76038ac](https://github.com/ExaDev/agent-comms/commit/76038acad1cefcf417e4054bd98ff6f437348373))
* add changelog generation to release pipeline ([ea43920](https://github.com/ExaDev/agent-comms/commit/ea439200c38fbd5966472ac256030689a8aff4e9))

### Chores

* update pnpm-lock.yaml after adding @semantic-release/changelog ([c7bcb2c](https://github.com/ExaDev/agent-comms/commit/c7bcb2cc4d87dc6b7eb6f745abc67fe4c30fac57))

## [1.10.1](https://github.com/ExaDev/agent-comms/compare/v1.10.0...v1.10.1) (2026-05-21)

### Chores

* rewrite CHANGELOG.md to match semantic-release format ([f030208](https://github.com/ExaDev/agent-comms/commit/f0302089d00e7e8a37646f587b0a9497d31034a0))

- - -

Changelog generated by [cocogitto](https://github.com/cocogitto/cocogitto).
