//! Companion generator writing `generated/schemas.{js,d.ts}` and `generated/core.{js,d.ts}`.

use std::fs;
use std::path::Path;

use agent_comms_core::account_bundle::{ACCOUNT_BUNDLE_PREFIX, MIN_ACCOUNT_PASSPHRASE_LENGTH};
use agent_comms_core::bind_retry::{
    BECOME_COORDINATOR_BIND_RETRIES, BECOME_COORDINATOR_BIND_RETRY_DELAY_MS,
};
use agent_comms_core::connection_code::DEFAULT_CONNECTION_CODE_TTL_MS;
use agent_comms_core::data_directory::DATA_DIR_ENV_VAR;
use agent_comms_core::display_name::SHORT_ID_LENGTH;
use agent_comms_core::gateway_trust::TRUST_FILE_RECHECK_INTERVAL_MS;
use agent_comms_core::gossip_extensions::{
    AGENT_SELF_GOSSIP_KEY, DEFAULT_PRESENCE_STALE_AFTER_MS, HOSTED_ROOMS_GOSSIP_KEY,
    PRESENCE_GOSSIP_KEY, PRESENCE_READVERTISE_INTERVAL_MS,
};
use agent_comms_core::identity::CERTIFICATE_VALIDITY_MS;
use agent_comms_core::issuer_identity_file::IDENTITY_RECORD_UNUSABLE;
use agent_comms_core::mesh_store_shared::{
    COORDINATOR_HOST, DEFAULT_HUB_URL, DM_SEND_GRANT_LIFETIME_MS, HUB_URL_ENV_VAR,
    MAX_PENDING_ROOM_REQUESTS_PER_MEMBER, MAX_QUEUED_DELIVERIES_PER_AGENT,
    PENDING_ROOM_REQUEST_TTL_MS, ROOM_TOKEN_LIFETIME_MS,
};
use agent_comms_core::message_limits::MAX_MESSAGE_BYTES;
use agent_comms_core::pid_lock_file::{WRITE_LOCK_TIMEOUT, WRITE_LOCK_WAIT_MS};
use agent_comms_core::request_timeouts::{
    APPROVAL_RESPONSE_GRACE_MS, ROOM_JOIN_APPROVAL_TIMEOUT_MS, ROOM_REQUEST_TIMEOUT_MS,
};
use agent_comms_core::room_wire_extensions::{INVITER_AGENT_EXT_KEY, ROOM_STATE_EXT_KEY};
use agent_comms_core::tool_format::DEFAULT_MESH_COORDINATOR_PORT;
use agent_comms_core::web_access::{
    ACCESS_COOKIE_PREFIX, ACCESS_QUERY_PARAM, HOSTED_DASHBOARD_ORIGIN, LOOPBACK_HOST, WEB_HOST_ENV,
};
use agent_comms_core::wire_protocol::{DOMAIN, FRAME_SCOPE_KIND, FRAME_VERB, PROTOCOL_VERSION};
use agent_comms_types::schemas::{
    SCHEMAS, definitions_schema, enumerations, json_schema_of, options_of, typescript,
};
use agent_comms_types::{CODE_MESSAGE_TOO_LARGE, MAX_DISPLAY_NAME_LENGTH};
use wasm_npm::{Companion, Package};

/// Writes Standard Schema wrappers and core helper JS/DTS modules beside the `wasm-npm` glue.
pub struct AgentCommsCompanion;

impl Companion for AgentCommsCompanion {
    fn write(&self, package: &Package<'_>, dist: &Path) -> Result<(), String> {
        for (name, contents) in [
            ("schemas.js", schemas_js(package)),
            ("schemas.d.ts", schemas_dts()),
            ("core.js", core_js(package)),
            ("core.d.ts", core_dts()),
            ("protocol.js", protocol_js(package)),
            ("protocol.d.ts", protocol_dts()),
        ] {
            fs::write(dist.join(name), contents).map_err(|error| format!("{name}: {error}"))?;
        }
        Ok(())
    }
}

fn js_str(text: &str) -> String {
    trilean_json_shape::Value::String(text.to_owned()).to_string()
}

fn schemas_js(package: &Package<'_>) -> String {
    let mut out = format!(
        "import \"#init\";\nimport {{ readSchema }} from \"./{glue}.js\";\n\n",
        glue = package.glue
    );
    out.push_str(
        "function freeze(value) {\n  if (typeof value === \"object\" && value !== null && !Object.isFrozen(value)) {\n    Object.values(value).forEach(freeze);\n    Object.freeze(value);\n  }\n  return value;\n}\n\n",
    );
    out.push_str(&format!(
        "const definitions = freeze(JSON.parse({}));\n\n",
        js_str(&definitions_schema().to_string())
    ));
    out.push_str(
        "function schema(name, source, options) {\n  const validate = (value) => readSchema(name, value);\n  const entry = {\n    \"~standard\": Object.freeze({\n      version: 1,\n      vendor: \"agent-comms\",\n      validate,\n    }),\n    is: (value) => validate(value).issues === undefined,\n    jsonSchema: freeze({ ...JSON.parse(source), $defs: definitions }),\n  };\n  if (options !== undefined) {\n    entry.options = Object.freeze(options);\n  }\n  return Object.freeze(entry);\n}\n\n",
    );
    for s in SCHEMAS {
        let source = json_schema_of(s.name)
            .map(|doc| doc.to_string())
            .unwrap_or_default();
        let opts = match options_of(s.name) {
            Some(items) => {
                let encoded: Vec<String> = items.iter().map(|i| js_str(i)).collect();
                format!(", [{}]", encoded.join(", "))
            }
            None => String::new(),
        };
        out.push_str(&format!(
            "export const {name} = schema({name_lit}, {src_lit}{opts});\n",
            name = s.name,
            name_lit = js_str(s.name),
            src_lit = js_str(&source),
        ));
    }
    out.push('\n');
    for (name, _, members) in enumerations() {
        let encoded: Vec<String> = members.iter().map(|m| js_str(m)).collect();
        out.push_str(&format!(
            "export const {name} = Object.freeze([{}]);\n",
            encoded.join(", ")
        ));
    }
    out
}

const STANDARD_SCHEMA_DTS: &str = r#"/** The Standard Schema interface (https://standardschema.dev), version 1. */
export interface StandardSchemaV1<Input = unknown, Output = Input> {
  readonly "~standard": StandardSchemaV1.Props<Input, Output>;
}

export declare namespace StandardSchemaV1 {
  interface Props<Input = unknown, Output = Input> {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (value: unknown) => Result<Output>;
    readonly types?: Types<Input, Output> | undefined;
  }
  type Result<Output> = SuccessResult<Output> | FailureResult;
  interface SuccessResult<Output> {
    readonly value: Output;
    readonly issues?: undefined;
  }
  interface FailureResult {
    readonly issues: ReadonlyArray<Issue>;
  }
  interface Issue {
    readonly code?: string | undefined;
    readonly message: string;
    readonly path?: ReadonlyArray<PropertyKey | PathSegment> | undefined;
  }
  interface PathSegment {
    readonly key: PropertyKey;
  }
  interface Types<Input = unknown, Output = Input> {
    readonly input: Input;
    readonly output: Output;
  }
  type InferInput<Schema extends StandardSchemaV1> = NonNullable<Schema["~standard"]["types"]>["input"];
  type InferOutput<Schema extends StandardSchemaV1> = NonNullable<Schema["~standard"]["types"]>["output"];
}

export interface JsonSchema {
  readonly [key: string]: unknown;
}

export interface AgentCommsSchema<T> extends StandardSchemaV1<unknown, T> {
  readonly jsonSchema: JsonSchema;
  readonly is: (value: unknown) => value is T;
}

export interface AgentCommsEnumSchema<T extends string> extends AgentCommsSchema<T> {
  readonly options: readonly T[];
}

"#;

fn schemas_dts() -> String {
    let mut out = String::from(STANDARD_SCHEMA_DTS);
    out.push_str(&typescript());
    out.push('\n');
    for s in SCHEMAS {
        if options_of(s.name).is_some() {
            out.push_str(&format!(
                "export declare const {name}: AgentCommsEnumSchema<{ty}>;\n",
                name = s.name,
                ty = s.type_name
            ));
        } else {
            out.push_str(&format!(
                "export declare const {name}: AgentCommsSchema<{ty}>;\n",
                name = s.name,
                ty = s.type_name
            ));
        }
    }
    out.push('\n');
    for (name, elem_ty, _) in enumerations() {
        out.push_str(&format!(
            "export declare const {name}: readonly {elem_ty}[];\n"
        ));
    }
    out
}

fn core_js(package: &Package<'_>) -> String {
    let glue = package.glue;
    format!(
        r##"import "#init";
import * as wasm from "./{glue}.js";

export const MAX_DISPLAY_NAME_LENGTH = {MAX_DISPLAY_NAME_LENGTH};
export const SHORT_ID_LENGTH = {SHORT_ID_LENGTH};

export const DOMAIN = {domain};
export const FRAME_VERB = {frame_verb};
export const FRAME_SCOPE_KIND = {frame_scope_kind};
export const FRAME_SCOPE = Object.freeze({{ kind: FRAME_SCOPE_KIND }});
export const PROTOCOL_VERSION = {PROTOCOL_VERSION};

export const ROOM_TOKEN_LIFETIME_MS = {ROOM_TOKEN_LIFETIME_MS};
export const DM_SEND_GRANT_LIFETIME_MS = {DM_SEND_GRANT_LIFETIME_MS};
export const MAX_QUEUED_DELIVERIES_PER_AGENT = {MAX_QUEUED_DELIVERIES_PER_AGENT};
export const MAX_PENDING_ROOM_REQUESTS_PER_MEMBER = {MAX_PENDING_ROOM_REQUESTS_PER_MEMBER};
export const PENDING_ROOM_REQUEST_TTL_MS = {PENDING_ROOM_REQUEST_TTL_MS};
export const COORDINATOR_HOST = {coord_host};
export const DEFAULT_HUB_URL = {default_hub};
export const HUB_URL_ENV_VAR = {hub_env};

export const ROOM_REQUEST_TIMEOUT_MS = {ROOM_REQUEST_TIMEOUT_MS};
export const ROOM_JOIN_APPROVAL_TIMEOUT_MS = {ROOM_JOIN_APPROVAL_TIMEOUT_MS};
export const APPROVAL_RESPONSE_GRACE_MS = {APPROVAL_RESPONSE_GRACE_MS};

export const PRESENCE_READVERTISE_INTERVAL_MS = {PRESENCE_READVERTISE_INTERVAL_MS};
export const DEFAULT_PRESENCE_STALE_AFTER_MS = {DEFAULT_PRESENCE_STALE_AFTER_MS};
export const PRESENCE_GOSSIP_KEY = {presence_key};
export const HOSTED_ROOMS_GOSSIP_KEY = {hosted_key};
export const AGENT_SELF_GOSSIP_KEY = {agent_self_key};

export const ROOM_STATE_EXT_KEY = {room_state_key};
export const INVITER_AGENT_EXT_KEY = {inviter_agent_key};

export const BECOME_COORDINATOR_BIND_RETRIES = {BECOME_COORDINATOR_BIND_RETRIES};
export const BECOME_COORDINATOR_BIND_RETRY_DELAY_MS = {BECOME_COORDINATOR_BIND_RETRY_DELAY_MS};

export const WEB_HOST_ENV = {web_host_env};
export const LOOPBACK_HOST = {loopback_host};
export const ACCESS_COOKIE_PREFIX = {cookie_prefix};
export const ACCESS_QUERY_PARAM = {query_param};
export const HOSTED_DASHBOARD_ORIGIN = {hosted_origin};

export const PROJECT_ROOM_PREFIX = "Project room for ";

export class CommsError extends Error {{
  code;
  constructor(message, code) {{
    super(message);
    this.name = "CommsError";
    this.code = code;
  }}
}}

export class InvalidToolParamsError extends Error {{
  issues;
  constructor(issues, message) {{
    const msg =
      message ??
      `Invalid parameters: ${{issues
        .map((i) => `${{(i.path ?? []).join(".") || "(root)"}}: ${{i.message}}`)
        .join("; ")}}`;
    super(msg);
    this.name = "InvalidToolParamsError";
    this.issues = issues;
  }}
}}

function unwrapComms(res) {{
  if (res.ok) return res.value;
  throw new CommsError(res.message, res.code);
}}

export const compareCodeUnits = wasm.compareCodeUnits;
export const compareDisplayNames = wasm.compareDisplayNames;

export const parseDisplayName = wasm.parseDisplayName;
export function requireDisplayName(raw, what) {{
  return unwrapComms(wasm.requireDisplayName(raw, what));
}}
export function requireAgentName(raw) {{
  return unwrapComms(wasm.requireAgentName(raw));
}}
export const shortId = wasm.shortId;
export const formatNames = wasm.formatNames;
export const formatDisplayName = wasm.formatDisplayName;

export const isIsoTimestamp = wasm.isIsoTimestamp;
export const parseIsoTimestampMs = wasm.parseIsoTimestampMs;

export const isDeviceId = wasm.isDeviceId;
export const isLocalRoomName = wasm.isLocalRoomName;
export function ownerNamedRoomPath(owner, localName) {{
  return unwrapComms(wasm.ownerNamedRoomPath(owner, localName));
}}
export function dmRoomPath(a, b) {{
  return unwrapComms(wasm.dmRoomPath(a, b));
}}
export function parseRoomPath(path) {{
  return unwrapComms(wasm.parseRoomPath(path));
}}
export function slugRoomName(name) {{
  return unwrapComms(wasm.slugRoomName(name));
}}
export function resolveRoomId(rooms, nameOrId) {{
  return unwrapComms(wasm.resolveRoomId(rooms, nameOrId));
}}
export const isHostedRoomAdvert = wasm.isHostedRoomAdvert;

export const buildCommand = wasm.buildCommand;
export const encodeMessage = wasm.encodeMessage;
export const isMeshMessage = wasm.isMeshMessage;
export const extractMessage = wasm.extractMessage;
export const normaliseWireState = wasm.normaliseWireState;
export function resolveHubUrl(raw) {{
  return unwrapComms(wasm.resolveHubUrl(raw));
}}
export const mergeMessageHistories = wasm.mergeMessageHistories;

export function buildAction(params) {{
  const res = wasm.buildAction(params);
  if (res.ok) return res.value;
  if (res.kind === "invalid_params") {{
    throw new InvalidToolParamsError(res.issues, res.message);
  }}
  throw new Error(res.message);
}}
export const extractStreamingBehavior = wasm.extractStreamingBehavior;
export const formatDeliveryEvent = wasm.formatDeliveryEvent;
export const isActionableEvent = wasm.isActionableEvent;

export const transientOutcomeCode = wasm.transientOutcomeCode;
export const classifyManageOutcome = wasm.classifyManageOutcome;
export const describeRefusal = wasm.describeRefusal;
export const describeDeliveryFor = wasm.describeDeliveryFor;

export const resolveDefaultCommand = wasm.resolveDefaultCommand;
export const isClaudeCodeComm = wasm.isClaudeCodeComm;
export const resolveDelegationsRemaining = wasm.resolveDelegationsRemaining;
export const manageRequestTimeoutMs = wasm.manageRequestTimeoutMs;
export const selectRelay = wasm.selectRelay;
export const hostedRoomAdverts = wasm.hostedRoomAdverts;
export const summariseHostedRooms = wasm.summariseHostedRooms;
export const summariseAgentSelfAdvert = wasm.summariseAgentSelfAdvert;
export const roomStateExtension = wasm.roomStateExtension;
export const parseRoomStateExtension = wasm.parseRoomStateExtension;
export const inviterAgentExtension = wasm.inviterAgentExtension;
export const parseInviterAgentExtension = wasm.parseInviterAgentExtension;

export const describeMeshError = wasm.describeMeshError;
export const formatMeshError = wasm.formatMeshError;
export const isAddrInUse = wasm.isAddrInUse;
export const isConnectionRefused = wasm.isConnectionRefused;
export const agentTable = wasm.agentTable;
export function groupAgentsByMachine(agents, machines, ownMachine, namer = (id) => id) {{
  const pairs = machines == null
    ? null
    : machines instanceof Map
      ? [...machines.entries()]
      : Array.isArray(machines)
        ? machines
        : Object.entries(machines);
  return wasm.groupAgentsByMachine(agents, pairs, ownMachine, namer);
}}
export const formatSelfVersionLines = wasm.formatSelfVersionLines;
export const formatListedAgentVersions = wasm.formatListedAgentVersions;
export const handleQueryVersionOutcome = wasm.handleQueryVersionOutcome;

export const accessCookieName = wasm.accessCookieName;
export const isHostedDashboardOrigin = wasm.isHostedDashboardOrigin;
export const canonicalAddress = wasm.canonicalAddress;
export const isLoopbackAddress = wasm.isLoopbackAddress;
export const isWildcardHost = wasm.isWildcardHost;
export const urlHost = wasm.urlHost;
export const localWebUrl = wasm.localWebUrl;
export function resolveWebBindHost(explicit, env = {{}}) {{
  return unwrapComms(wasm.resolveWebBindHost(explicit, env));
}}
export const requiresAccessToken = wasm.requiresAccessToken;
export const wildcardAfterResolve = wasm.wildcardAfterResolve;
export const tokensMatch = wasm.tokensMatch;
export const isOwnClient = wasm.isOwnClient;
export const accessUrls = wasm.accessUrls;
export function authorise(cfg, req) {{
  const headers = {{}};
  for (const [k, v] of Object.entries(req.headers ?? {{}})) {{
    if (typeof v === "string") headers[k.toLowerCase()] = v;
    else if (Array.isArray(v)) headers[k.toLowerCase()] = v.join(", ");
  }}
  return wasm.authorise(
    {{
      bindHost: cfg.bindHost,
      port: cfg.port,
      token: cfg.token,
      acceptedTicket: cfg.acceptedTicket,
      acceptedSession: cfg.acceptedSession,
      localClientAddresses: cfg.localClientAddresses ?? [],
    }},
    {{
      method: req.method ?? "GET",
      url: req.url ?? "/",
      headers,
      remoteAddress: req.remoteAddress ?? "",
    }},
  );
}}

export const hasConnectedBefore = wasm.hasConnectedBefore;
export const isServedByBridge = wasm.isServedByBridge;
export const shouldAutoConnect = wasm.shouldAutoConnect;
export const parseInput = wasm.parseInput;
export const routeParsedInput = wasm.routeParsedInput;
export const routeActionOnly = wasm.routeActionOnly;
export const formatTime = wasm.formatTime;
export const roomMessageToDisplay = wasm.roomMessageToDisplay;
export const deliveryEventToMessage = wasm.deliveryEventToMessage;
export const buildProjectTree = wasm.buildProjectTree;
export const parseDeepLink = wasm.parseDeepLink;
export const resolveParsedDeepLink = wasm.resolveParsedDeepLink;
export const syncUrl = wasm.syncUrl;

export const DATA_DIR_ENV_VAR = {data_dir_env_var};
export const WRITE_LOCK_WAIT_MS = {WRITE_LOCK_WAIT_MS};
export const WRITE_LOCK_TIMEOUT = {write_lock_timeout};
export const CERTIFICATE_VALIDITY_MS = {CERTIFICATE_VALIDITY_MS};
export const IDENTITY_RECORD_UNUSABLE = {identity_record_unusable};

export class WriteLockTimeoutError extends CommsError {{
  file;
  constructor(file) {{
    super(
      `Timed out waiting for another process to finish writing ${{file}}; nothing was written. If no other agent-comms process is running, remove ${{wasm.writeLockFor(file)}}.`,
      WRITE_LOCK_TIMEOUT,
    );
    this.name = "WriteLockTimeoutError";
    this.file = file;
  }}
}}

export class UnusableIdentityRecordError extends CommsError {{
  file;
  reason;
  constructor(file, reason) {{
    super(
      `${{file}} exists but does not hold a usable identity record (${{reason}}). It has been left as it was. Restore it from a backup, or move it aside to start a new identity, which changes this identity's id for every peer that knows it.`,
      IDENTITY_RECORD_UNUSABLE,
    );
    this.name = "UnusableIdentityRecordError";
    this.file = file;
    this.reason = reason;
  }}
}}

export class ConnectionCodeError extends Error {{
  reason;
  constructor(reason, message) {{
    super(message);
    this.name = "ConnectionCodeError";
    this.reason = reason;
  }}
}}

function unwrapWave2A(res) {{
  if (res.ok) return res.value;
  if (res.kind === "write_lock_timeout") throw new WriteLockTimeoutError(res.file);
  if (res.kind === "unusable") throw new UnusableIdentityRecordError(res.file, res.reason);
  if (res.kind === "connection_code") throw new ConnectionCodeError(res.reason, res.message);
  if (res.kind === "comms") throw new CommsError(res.message, res.code);
  if (res.kind === "host") {{
    const err = new Error(res.message);
    if (res.code !== undefined) err.code = res.code;
    throw err;
  }}
  throw new Error(res.message);
}}

export function resolveDataDir(host, options) {{
  return unwrapWave2A(wasm.resolveDataDir(host, options));
}}

export function writeFileAtomic(host, filePath, content, mode) {{
  return unwrapWave2A(wasm.writeFileAtomic(host, filePath, content, mode));
}}

export function createFileExclusive(host, filePath, content, mode) {{
  return unwrapWave2A(wasm.createFileExclusive(host, filePath, content, mode));
}}

export function isPidAlive(host, pid) {{
  return wasm.isPidAlive(host, pid);
}}

export function liveLockHolder(host, lockFile) {{
  return unwrapWave2A(wasm.liveLockHolder(host, lockFile));
}}

export function tryAcquireLock(host, lockFile) {{
  return unwrapWave2A(wasm.tryAcquireLock(host, lockFile));
}}

export function releaseLockFile(host, lockFile) {{
  return unwrapWave2A(wasm.releaseLockFile(host, lockFile));
}}

export const writeLockFor = wasm.writeLockFor;

export function sleepSync(host, ms) {{
  host.sleepMs(ms);
}}

export function withWriteLock(host, file, action) {{
  const lockFile = wasm.writeLockFor(file);
  const deadline = wasm.writeLockDeadline(host);
  for (;;) {{
    const step = unwrapWave2A(wasm.writeLockStep(host, file, deadline));
    if (step.status === "acquired") break;
    host.sleepMs(step.delayMs);
  }}
  try {{
    return action();
  }} finally {{
    unwrapWave2A(wasm.releaseLockFile(host, lockFile));
  }}
}}

export async function withWriteLockAsync(host, file, action) {{
  const lockFile = wasm.writeLockFor(file);
  const deadline = wasm.writeLockDeadline(host);
  for (;;) {{
    const step = unwrapWave2A(wasm.writeLockStep(host, file, deadline));
    if (step.status === "acquired") break;
    await new Promise((resolve) => setTimeout(resolve, step.delayMs));
  }}
  try {{
    return action();
  }} finally {{
    unwrapWave2A(wasm.releaseLockFile(host, lockFile));
  }}
}}

export async function claimLedgerLock(host, lockFile) {{
  const deadline = wasm.ledgerLockDeadline(host);
  for (;;) {{
    const step = unwrapWave2A(wasm.ledgerLockStep(host, lockFile, deadline));
    if (step.status === "acquired") return;
    await new Promise((resolve) => setTimeout(resolve, step.delayMs));
  }}
}}

export function generateIdentity(host) {{
  return unwrapWave2A(wasm.generateIdentity(host));
}}

export function certifyKeyPair(host, privateKeyPem) {{
  return unwrapWave2A(wasm.certifyKeyPair(host, privateKeyPem));
}}

export const getCertificateFingerprint = wasm.getCertificateFingerprint;
export const fingerprintDer = wasm.fingerprintDer;

export function rawPublicKeyFromPrivateKey(privateKeyPem) {{
  return unwrapWave2A(wasm.rawPublicKeyFromPrivateKey(privateKeyPem));
}}

export function pkcs8DerFromPrivateKey(privateKeyPem) {{
  return unwrapWave2A(wasm.pkcs8DerFromPrivateKey(privateKeyPem));
}}

export function deriveDeviceId(privateKeyPem) {{
  return unwrapWave2A(wasm.deriveDeviceId(privateKeyPem));
}}

export const isStoredIssuerKey = wasm.isStoredIssuerKey;

export function readIssuerRecord(host, file, guard) {{
  return unwrapWave2A(wasm.readIssuerRecord(host, file, guard));
}}

export function writeIssuerRecord(host, file, record) {{
  return unwrapWave2A(wasm.writeIssuerRecord(host, file, record));
}}

export function issuerPeerIdentity(stored) {{
  return unwrapWave2A(wasm.issuerPeerIdentity(stored));
}}

export function issuerKeyRecord(host, identity) {{
  return unwrapWave2A(wasm.issuerKeyRecord(host, identity));
}}

export function loadOrCreateIssuerIdentity(host, file, guard) {{
  return unwrapWave2A(wasm.loadOrCreateIssuerIdentity(host, file, guard));
}}

export const isSerializedCapabilityToken = wasm.isSerializedCapabilityToken;

export function serializeToken(token) {{
  return unwrapWave2A(wasm.serializeToken(token));
}}

export function deserializeToken(serialized) {{
  return unwrapWave2A(wasm.deserializeToken(serialized));
}}

export function oplogDirFor(host, slot) {{
  return unwrapWave2A(wasm.oplogDirFor(host, slot));
}}

export function loadOrCreateIdentity(host, slot) {{
  return unwrapWave2A(wasm.loadOrCreateIdentity(host, slot));
}}

export function probeSlotOwner(host, slot) {{
  return unwrapWave2A(wasm.probeSlotOwner(host, slot));
}}

export function loadIdentityForFront(host, slot) {{
  return unwrapWave2A(wasm.loadIdentityForFront(host, slot));
}}

export function releaseIdentityLock(host, slot) {{
  return unwrapWave2A(wasm.releaseIdentityLock(host, slot));
}}

async function waitForConcurrentCreate(host, slot) {{
  const deadline = wasm.concurrentCreateDeadline(host);
  for (;;) {{
    const step = unwrapWave2A(wasm.concurrentCreateStep(host, slot, deadline));
    if (step.status === "done") return;
    await new Promise((resolve) => setTimeout(resolve, step.delayMs));
  }}
}}

async function runSlotTokenUpdate(host, slot, requireIdentity, applyFn) {{
  if (unwrapWave2A(wasm.isSlotEphemeral(host, slot))) {{
    applyFn();
    return;
  }}
  if (requireIdentity) {{
    await waitForConcurrentCreate(host, slot);
  }}
  const idFile = unwrapWave2A(wasm.slotIdentityFile(host, slot));
  await withWriteLockAsync(host, idFile, applyFn);
}}

export function loadRoomTokens(host, slot) {{
  return unwrapWave2A(wasm.loadRoomTokens(host, slot));
}}

export async function saveRoomToken(host, slot, roomPath, token) {{
  await runSlotTokenUpdate(host, slot, true, () =>
    unwrapWave2A(wasm.applySaveRoomToken(host, slot, roomPath, token)),
  );
}}

export async function deleteRoomToken(host, slot, roomPath) {{
  await runSlotTokenUpdate(host, slot, false, () =>
    unwrapWave2A(wasm.applyDeleteRoomToken(host, slot, roomPath)),
  );
}}

export function loadGroupTokens(host, slot) {{
  return unwrapWave2A(wasm.loadGroupTokens(host, slot));
}}

export async function saveGroupToken(host, slot, groupPath, token) {{
  await runSlotTokenUpdate(host, slot, true, () =>
    unwrapWave2A(wasm.applySaveGroupToken(host, slot, groupPath, token)),
  );
}}

export async function deleteGroupToken(host, slot, groupPath) {{
  await runSlotTokenUpdate(host, slot, false, () =>
    unwrapWave2A(wasm.applyDeleteGroupToken(host, slot, groupPath)),
  );
}}

export function loadIssuedRoomGrant(host, slot, roomPath, memberDeviceHex) {{
  return unwrapWave2A(wasm.loadIssuedRoomGrant(host, slot, roomPath, memberDeviceHex));
}}

export async function saveIssuedRoomGrant(host, slot, roomPath, memberDeviceHex, tokenId) {{
  await runSlotTokenUpdate(host, slot, true, () =>
    unwrapWave2A(wasm.applySaveIssuedRoomGrant(host, slot, roomPath, memberDeviceHex, tokenId)),
  );
}}

export async function deleteIssuedRoomGrant(host, slot, roomPath, memberDeviceHex) {{
  await runSlotTokenUpdate(host, slot, false, () =>
    unwrapWave2A(wasm.applyDeleteIssuedRoomGrant(host, slot, roomPath, memberDeviceHex)),
  );
}}

export function loadGatewayTrust(host, location) {{
  return unwrapWave2A(wasm.loadGatewayTrust(host, location));
}}

export function saveGatewayTrust(host, location, trust) {{
  return unwrapWave2A(wasm.saveGatewayTrust(host, location, trust));
}}

export function gatewayTrustStamp(host, location) {{
  return unwrapWave2A(wasm.gatewayTrustStamp(host, location));
}}

export function loadConnectionCodeLedger(host, slot) {{
  return unwrapWave2A(wasm.loadConnectionCodeLedger(host, slot));
}}

export function saveConnectionCodeLedger(host, slot, ledger) {{
  return unwrapWave2A(wasm.saveConnectionCodeLedger(host, slot, ledger));
}}

export function userIdentityDir(host, options) {{
  return unwrapWave2A(wasm.userIdentityDir(host, options));
}}

export function loadOrCreateUserIdentity(host, options) {{
  return unwrapWave2A(wasm.loadOrCreateUserIdentity(host, options));
}}

export async function loadOrCreateLedgerWriterNonce(host, options, generate) {{
  const existing = unwrapWave2A(wasm.readExistingLedgerWriterNonce(host, options));
  if (existing !== undefined) return existing;
  const file = unwrapWave2A(wasm.userIdentityFile(host, options));
  return withWriteLockAsync(host, file, () => {{
    const again = unwrapWave2A(wasm.readExistingLedgerWriterNonce(host, options));
    if (again !== undefined) return again;
    return unwrapWave2A(wasm.applyLedgerWriterNonce(host, options, Uint8Array.from(generate())));
  }});
}}

export function readLegacyIssuedGrants(host, options) {{
  return unwrapWave2A(wasm.readLegacyIssuedGrants(host, options));
}}

export async function clearLegacyIssuedGrants(host, options, migrated) {{
  const file = unwrapWave2A(wasm.userIdentityFile(host, options));
  await withWriteLockAsync(host, file, () =>
    unwrapWave2A(wasm.applyClearLegacyIssuedGrants(host, options, migrated)),
  );
}}

export function loadUserDisplayName(host, options) {{
  return unwrapWave2A(wasm.loadUserDisplayName(host, options));
}}

export async function saveUserDisplayName(host, options, displayName) {{
  const file = unwrapWave2A(wasm.userIdentityFile(host, options));
  await withWriteLockAsync(host, file, () =>
    unwrapWave2A(wasm.applySaveUserDisplayName(host, options, displayName)),
  );
}}

export function readAccountContents(host, options) {{
  return unwrapWave2A(wasm.readAccountContents(host, options));
}}

export function replacedUserIdentityFile(host, options, replaced) {{
  return unwrapWave2A(wasm.replacedUserIdentityFile(host, options, replaced));
}}

export async function importAccountKey(host, options, contents) {{
  const prepared = unwrapWave2A(wasm.prepareImportAccountKey(host, options, contents));
  const file = unwrapWave2A(wasm.userIdentityFile(host, options));
  return withWriteLockAsync(host, file, () =>
    unwrapWave2A(wasm.applyImportAccountKey(host, options, contents, prepared)),
  );
}}

export function machineIdentityFile(host, options) {{
  return unwrapWave2A(wasm.machineIdentityFile(host, options));
}}

export function loadOrCreateMachineIdentity(host, options) {{
  return unwrapWave2A(wasm.loadOrCreateMachineIdentity(host, options));
}}

export function loadMachineDisplayName(host, options) {{
  return unwrapWave2A(wasm.loadMachineDisplayName(host, options));
}}

export async function saveMachineDisplayName(host, options, displayName) {{
  const file = unwrapWave2A(wasm.machineIdentityFile(host, options));
  await withWriteLockAsync(host, file, () =>
    unwrapWave2A(wasm.applySaveMachineDisplayName(host, options, displayName)),
  );
}}

export function createPetnames(host, location) {{
  const file =
    location === undefined
      ? undefined
      : unwrapWave2A(wasm.petnamesFilePath(host, location));
  const memory = new Map();
  return {{
    list: () =>
      file === undefined
        ? new Map(memory)
        : new Map(unwrapWave2A(wasm.petnamesListFile(host, file))),
    set: (deviceHex, name) => {{
      if (file !== undefined) {{
        return unwrapWave2A(wasm.petnamesSetFile(host, file, deviceHex, name));
      }}
      const [device, label] = unwrapWave2A(wasm.petnamesValidateSet(deviceHex, name));
      memory.set(device, label);
      return label;
    }},
    clear: (deviceHex) =>
      file === undefined
        ? memory.delete(deviceHex.toLowerCase())
        : unwrapWave2A(wasm.petnamesClearFile(host, file, deviceHex)),
  }};
}}

export const ACCOUNT_BUNDLE_PREFIX = {account_bundle_prefix};
export const MIN_ACCOUNT_PASSPHRASE_LENGTH = {MIN_ACCOUNT_PASSPHRASE_LENGTH};
export const TRUST_FILE_RECHECK_INTERVAL_MS = {TRUST_FILE_RECHECK_INTERVAL_MS};
export const DEFAULT_CONNECTION_CODE_TTL_MS = {DEFAULT_CONNECTION_CODE_TTL_MS};

export function sealAccountBundle(host, contents, passphrase) {{
  return unwrapWave2A(wasm.sealAccountBundle(host, contents, passphrase));
}}

export function openAccountBundle(bundle, passphrase) {{
  return unwrapWave2A(wasm.openAccountBundle(bundle, passphrase));
}}

export function sealAccountKeyForInvite(host, contents, invite) {{
  return unwrapWave2A(wasm.sealAccountKeyForInvite(host, contents, invite));
}}

export function openAccountKeyFromInvite(sealed, invite) {{
  return unwrapWave2A(wasm.openAccountKeyFromInvite(sealed, invite));
}}

export async function fetchPgpPublicKeyByFingerprint(fingerprint, fetchImpl = fetch) {{
  const req = wasm.pgpKeyserverPrepare(fingerprint);
  const response = await fetchImpl(req.url);
  const body = response.ok ? await response.text() : "";
  return unwrapWave2A(
    wasm.pgpKeyserverFinish(req.segment, Boolean(response.ok), response.status, body),
  );
}}

export class GatewayTrust {{
  #inner;
  #clock;
  #backend;
  constructor(options = {{}}) {{
    this.#clock = options.clock ?? {{ now: () => Date.now() }};
    if (options.backend !== undefined) {{
      this.#backend = {{ kind: "callbacks", ...options.backend }};
    }} else if (options.location !== undefined && options.host !== undefined) {{
      this.#backend = {{
        kind: "host",
        host: options.host,
        dir: options.location.dir,
        dataDir: options.location.dataDir,
      }};
    }} else {{
      this.#backend = undefined;
    }}
    this.#inner = new wasm.WasmGatewayTrust(this.#clock.now(), this.#backend);
  }}
  add(deviceHex) {{
    this.#inner.add(this.#clock.now(), this.#backend, deviceHex);
  }}
  remove(deviceHex) {{
    this.#inner.remove(this.#clock.now(), this.#backend, deviceHex);
  }}
  list() {{
    return this.#inner.list(this.#clock.now(), this.#backend);
  }}
  isTrusted(deviceHex) {{
    return this.#inner.isTrusted(this.#clock.now(), this.#backend, deviceHex);
  }}
  isReachable(deviceHex) {{
    return this.#inner.isReachable(this.#clock.now(), this.#backend, deviceHex);
  }}
  isVouchedBy(deviceHex, kind) {{
    return this.#inner.isVouchedBy(this.#clock.now(), this.#backend, deviceHex, kind);
  }}
  noteVerifiedMember(deviceHex, voucher, expiresAt) {{
    this.#inner.noteVerifiedMember(
      this.#clock.now(),
      deviceHex,
      voucher.kind,
      voucher.issuer,
      expiresAt,
    );
  }}
  listVerifiedMembers() {{
    return this.#inner.listVerifiedMembers(this.#clock.now(), this.#backend);
  }}
  addPrincipal(deviceHex) {{
    this.#inner.addPrincipal(this.#clock.now(), this.#backend, deviceHex);
  }}
  removePrincipal(deviceHex) {{
    this.#inner.removePrincipal(this.#clock.now(), this.#backend, deviceHex);
  }}
  listPrincipals() {{
    return this.#inner.listPrincipals(this.#clock.now(), this.#backend);
  }}
  isTrustedPrincipal(deviceHex) {{
    return this.#inner.isTrustedPrincipal(this.#clock.now(), this.#backend, deviceHex);
  }}
  addMachine(deviceHex) {{
    this.#inner.addMachine(this.#clock.now(), this.#backend, deviceHex);
  }}
  removeMachine(deviceHex) {{
    this.#inner.removeMachine(this.#clock.now(), this.#backend, deviceHex);
  }}
  listMachines() {{
    return this.#inner.listMachines(this.#clock.now(), this.#backend);
  }}
  isTrustedFor(bearerHex, rootIssuerHex) {{
    return this.#inner.isTrustedFor(this.#clock.now(), this.#backend, bearerHex, rootIssuerHex);
  }}
  hasAny() {{
    return this.#inner.hasAny(this.#clock.now(), this.#backend);
  }}
}}

export class ConnectionCodeLedger {{
  #inner;
  #host;
  #signer;
  constructor(host, slot, signer) {{
    this.#host = host;
    this.#signer = signer;
    this.#inner = new wasm.WasmConnectionCodeLedger(host, slot);
  }}
  async generate(deviceId, options = {{}}) {{
    const pending = unwrapWave2A(
      this.#inner.beginGenerate(this.#host, deviceId, options.ttlMs, options.now),
    );
    let signature;
    if (options.privateKeyArmored !== undefined) {{
      if (!this.#signer) {{
        throw new Error("Cannot sign connection code without an OpenPGP signer");
      }}
      signature = await this.#signer.signDetached(
        pending.message,
        options.privateKeyArmored,
        options.passphrase,
      );
    }}
    return unwrapWave2A(this.#inner.finishGenerate(this.#host, pending, signature));
  }}
  async redeem(candidate, options = {{}}) {{
    const step = unwrapWave2A(
      this.#inner.beginRedeem(
        this.#host,
        candidate,
        options.publicKeyArmored,
        options.expectedFingerprint,
        options.now,
      ),
    );
    if (step.done) return step.result;
    if (!this.#signer) {{
      throw new Error("Cannot verify signed connection code without an OpenPGP signer");
    }}
    const verification = await this.#signer.verifyDetached(
      step.message,
      candidate.signature,
      options.publicKeyArmored,
    );
    return unwrapWave2A(
      this.#inner.finishRedeemVerified(
        this.#host,
        candidate,
        options.expectedFingerprint,
        Boolean(verification.valid),
        verification.fingerprint,
      ),
    );
  }}
}}

export class FileStore {{
  root;
  #host;
  constructor(root, host) {{
    if (host === undefined) {{
      throw new Error("FileStore requires a HostAdapter");
    }}
    this.#host = host;
    this.root = root !== undefined ? root : unwrapWave2A(wasm.fileStoreDefaultRoot(host));
  }}
  agentPath(id) {{
    return wasm.fileStoreAgentPath(this.#host, this.root, id);
  }}
  roomPath(id) {{
    return wasm.fileStoreRoomPath(this.#host, this.root, id);
  }}
  roomMessagesDir(id) {{
    return wasm.fileStoreRoomMessagesDir(this.#host, this.root, id);
  }}
  dmDir(a, b) {{
    return wasm.fileStoreDmDir(this.#host, this.root, a, b);
  }}
  deliveryDir(id) {{
    return wasm.fileStoreDeliveryDir(this.#host, this.root, id);
  }}
  identityPath(harness, cwd) {{
    return wasm.fileStoreIdentityPath(this.#host, this.root, harness, cwd);
  }}
  async readIdentity(harness, cwd) {{
    return unwrapWave2A(wasm.fileStoreReadIdentity(this.#host, this.root, harness, cwd));
  }}
  async writeIdentity(harness, cwd, id) {{
    unwrapWave2A(wasm.fileStoreWriteIdentity(this.#host, this.root, harness, cwd, id));
  }}
  async registerAgent(opts) {{
    return unwrapWave2A(wasm.fileStoreRegisterAgent(this.#host, this.root, opts));
  }}
  async getAgent(id) {{
    return unwrapWave2A(wasm.fileStoreGetAgent(this.#host, this.root, id));
  }}
  async updateAgent(id, patch) {{
    return unwrapWave2A(wasm.fileStoreUpdateAgent(this.#host, this.root, id, patch));
  }}
  async listAgents(requesterId) {{
    return unwrapWave2A(wasm.fileStoreListAgents(this.#host, this.root, requesterId));
  }}
  async setAgentOffline(id) {{
    unwrapWave2A(wasm.fileStoreSetAgentOffline(this.#host, this.root, id));
  }}
  async createRoom(opts) {{
    return unwrapWave2A(wasm.fileStoreCreateRoom(this.#host, this.root, opts));
  }}
  async getRoom(id) {{
    return unwrapWave2A(wasm.fileStoreGetRoom(this.#host, this.root, id));
  }}
  async listRooms(requesterId) {{
    return unwrapWave2A(wasm.fileStoreListRooms(this.#host, this.root, requesterId));
  }}
  async joinRoom(roomId, agentId) {{
    return unwrapWave2A(wasm.fileStoreJoinRoom(this.#host, this.root, roomId, agentId));
  }}
  async leaveRoom(roomId, agentId) {{
    unwrapWave2A(wasm.fileStoreLeaveRoom(this.#host, this.root, roomId, agentId));
  }}
  async inviteToRoom(roomId, targetId, inviterId) {{
    unwrapWave2A(
      wasm.fileStoreInviteToRoom(this.#host, this.root, roomId, targetId, inviterId),
    );
  }}
  async declineInvite(roomId, agentId, reason) {{
    unwrapWave2A(wasm.fileStoreDeclineInvite(this.#host, this.root, roomId, agentId, reason));
  }}
  async kickFromRoom(roomId, targetId, kickerId) {{
    unwrapWave2A(wasm.fileStoreKickFromRoom(this.#host, this.root, roomId, targetId, kickerId));
  }}
  async destroyRoom(roomId, agentId) {{
    unwrapWave2A(wasm.fileStoreDestroyRoom(this.#host, this.root, roomId, agentId));
  }}
  async sendRoomMessage(roomId, from, content, options) {{
    return unwrapWave2A(
      wasm.fileStoreSendRoomMessage(this.#host, this.root, roomId, from, content, options),
    );
  }}
  async readRoomMessages(roomId, since) {{
    return unwrapWave2A(wasm.fileStoreReadRoomMessages(this.#host, this.root, roomId, since));
  }}
  async sendDm(from, to, content, streamingBehavior) {{
    return unwrapWave2A(
      wasm.fileStoreSendDm(this.#host, this.root, from, to, content, streamingBehavior),
    );
  }}
  async deliver(agentId, event) {{
    unwrapWave2A(wasm.fileStoreDeliver(this.#host, this.root, agentId, event));
  }}
  async drainDelivery(agentId) {{
    return unwrapWave2A(wasm.fileStoreDrainDelivery(this.#host, this.root, agentId));
  }}
  async init() {{
    unwrapWave2A(wasm.fileStoreInit(this.#host, this.root));
  }}
}}

const _wave3aConstants = wasm.wave3aConstants();
export const ROOM_MEMBER_CAPABILITY = _wave3aConstants.ROOM_MEMBER_CAPABILITY;
export const DM_SEND_CAPABILITY = _wave3aConstants.DM_SEND_CAPABILITY;
export const DM_SEND_SCOPE_KIND = _wave3aConstants.DM_SEND_SCOPE_KIND;
export const DEVICE_MEMBER_CAPABILITY = _wave3aConstants.DEVICE_MEMBER_CAPABILITY;
export const MAX_MEMBERSHIP_PROOF_LENGTH = _wave3aConstants.MAX_MEMBERSHIP_PROOF_LENGTH;
export const MEMBERSHIP_PROOF_LIFETIME_MS = _wave3aConstants.MEMBERSHIP_PROOF_LIFETIME_MS;
export const PROOF_REFRESH_INTERVAL_MS = _wave3aConstants.PROOF_REFRESH_INTERVAL_MS;
export const MAX_NAME_CLAIM_LENGTH = _wave3aConstants.MAX_NAME_CLAIM_LENGTH;
export const VERDICT_CACHE_LIMIT = _wave3aConstants.VERDICT_CACHE_LIMIT;

export function encodeTokenText(token) {{
  return wasm.encodeTokenText(token);
}}

export function decodeTokenText(text) {{
  return unwrapWave2A(wasm.decodeTokenTextResult(text));
}}

export function groupPath(issuerDeviceId) {{
  return wasm.groupPath(issuerDeviceId);
}}

async function collectRevocationsForTokenIds(initialIds, revocation) {{
  const queue = [...initialIds];
  const seen = new Set();
  const pairs = [];
  while (queue.length > 0) {{
    const id = queue.shift();
    const key = Array.from(id, (b) => b.toString(16).padStart(2, "0")).join("");
    if (seen.has(key)) continue;
    seen.add(key);
    const entries = await revocation.entriesFor(id);
    const copied = [];
    for (const entry of entries) {{
      copied.push(entry);
      if (entry.authorization instanceof Uint8Array) {{
        for (const childId of wasm.collectTokenChainIdsFromBytes(entry.authorization)) {{
          const childKey = Array.from(childId, (b) => b.toString(16).padStart(2, "0")).join("");
          if (!seen.has(childKey)) queue.push(childId);
        }}
      }}
    }}
    pairs.push([Uint8Array.from(id), copied]);
  }}
  return pairs;
}}

export async function verifyRoomToken(token, options) {{
  const chainIds = wasm.collectTokenChainIds(token);
  const revocations = await collectRevocationsForTokenIds(chainIds, options.revocation);
  return unwrapWave2A(
    wasm.verifyRoomTokenResolved(
      token,
      options.identity.deviceId,
      options.identity.identityKey,
      options.clock.now(),
      revocations,
      options.expectedBearer,
      options.roomPath,
    ),
  );
}}

export async function verifyDmSendToken(token, options) {{
  const chainIds = wasm.collectTokenChainIds(token);
  const revocations = await collectRevocationsForTokenIds(chainIds, options.revocation);
  return wasm.verifyDmSendTokenResolved(
    token,
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    revocations,
    options.expectedBearer,
    options.userPrincipalDeviceId,
  );
}}

export async function verifyDeviceMembership(token, options) {{
  const chainIds = wasm.collectTokenChainIds(token);
  const revocations = await collectRevocationsForTokenIds(chainIds, options.revocation);
  return wasm.verifyDeviceMembershipResolved(
    token,
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    revocations,
    options.expectedBearer,
    options.groupIssuerId,
  );
}}

export async function identifyGroupIssuer(token, options) {{
  const chainIds = wasm.collectTokenChainIds(token);
  const revocations = await collectRevocationsForTokenIds(chainIds, options.revocation);
  return wasm.identifyGroupIssuerResolved(
    token,
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    revocations,
    options.expectedBearer,
  );
}}

export async function mintGroupMembership(options) {{
  const prepared = wasm.prepareGroupMembershipMint(
    options.issuer.deviceId,
    options.issuer.identityKey,
    options.clock.now(),
    options.tokenId,
    options.deviceId,
    options.expires,
  );
  if (!prepared.ok) return prepared;
  const sig = await options.issuer.sign(prepared.signingInput);
  prepared.token[3] = Uint8Array.from(sig);
  return {{ ok: true, token: prepared.token }};
}}

export async function admitDevice(options) {{
  const verdict = await mintGroupMembership({{
    issuer: options.userIdentity,
    clock: options.clock,
    tokenId: options.tokenId,
    deviceId: options.deviceId,
    expires: options.expires,
  }});
  if (!verdict.ok) return verdict;
  await options.accountLedger.recordGrant(
    "device",
    groupPath(options.deviceId),
    options.tokenId,
  );
  return verdict;
}}

export async function removeDevice(options) {{
  const deviceHex = groupPath(options.deviceId);
  const {{ grants: outstanding, unreadable }} =
    await options.accountLedger.outstandingGrantsChecked("device", deviceHex);
  const entries = [];
  for (const {{ tokenId }} of outstanding) {{
    const prepared = wasm.prepareRevocationEntryMint(
      options.userIdentity.deviceId,
      options.userIdentity.identityKey,
      tokenId,
      options.clock.now(),
    );
    const sig = await options.userIdentity.sign(prepared.signingInput);
    prepared.entry[3] = Uint8Array.from(sig);
    await options.revocation.record(prepared.entry, {{ identity: options.userIdentity }});
    await options.accountLedger.recordRevocation("device", deviceHex, tokenId, prepared.entry);
    entries.push(prepared.entry);
  }}
  return {{ entries, unreadable }};
}}

export async function delegateDmSendToDevice(options) {{
  const prepared = wasm.prepareDmSendDelegationMint(
    options.userIdentity.deviceId,
    options.userIdentity.identityKey,
    options.clock.now(),
    options.tokenId,
    options.parent,
    options.deviceId,
    options.remoteUserPrincipalDeviceId,
    options.expires,
    options.delegationsRemaining,
  );
  if (!prepared.ok) return prepared;
  const sig = await options.userIdentity.sign(prepared.signingInput);
  prepared.token[3] = Uint8Array.from(sig);
  await options.accountLedger.recordGrant(
    "dm",
    groupPath(options.deviceId),
    options.tokenId,
  );
  return {{ ok: true, token: prepared.token }};
}}

export async function mintMembershipProof(options) {{
  let tokenId;
  if (options.tokenId !== undefined) {{
    tokenId = options.tokenId;
  }} else if (options.host !== undefined) {{
    tokenId = new Uint8Array(16);
    options.host.fillRandom(tokenId);
  }} else {{
    tokenId = globalThis.crypto.getRandomValues(new Uint8Array(16));
  }}
  const verdict = await mintGroupMembership({{
    issuer: options.issuer,
    clock: options.clock,
    tokenId,
    deviceId: options.deviceId,
    expires: options.clock.now() + MEMBERSHIP_PROOF_LIFETIME_MS,
  }});
  if (!verdict.ok) {{
    throw new CommsError(`Failed to mint a membership proof: ${{verdict.reason}}`, "MINT_FAILED");
  }}
  return encodeTokenText(verdict.token);
}}

export async function verifyMembershipProof(options) {{
  const decoded = wasm.decodeMembershipProofForRevocation(options.proof);
  if (!decoded.ok) return decoded;
  const revocations = await collectRevocationsForTokenIds(decoded.tokenIds, options.revocation);
  return wasm.verifyMembershipProofResolved(
    options.proof,
    options.deviceId,
    options.issuerId,
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    revocations,
  );
}}

export async function identifyMembershipProofIssuer(options) {{
  const decoded = wasm.decodeMembershipProofForRevocation(options.proof);
  if (!decoded.ok) return decoded;
  const revocations = await collectRevocationsForTokenIds(decoded.tokenIds, options.revocation);
  return wasm.identifyMembershipProofIssuerResolved(
    options.proof,
    options.deviceId,
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    revocations,
  );
}}

export async function mintNameClaim(options) {{
  const subject = groupPath(options.issuer.deviceId);
  const expires = options.clock.now() + options.lifetimeMs;
  const signedBytes = wasm.nameClaimSignedBytes(subject, options.name, expires);
  const sig = await options.issuer.sign(signedBytes);
  return wasm.finishNameClaimMint(
    subject,
    options.name,
    expires,
    options.issuer.identityKey.alg,
    options.issuer.identityKey["public-key"],
    sig,
  );
}}

export async function verifyNameClaim(options) {{
  return wasm.verifyNameClaimSync(
    options.claim,
    options.subject,
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
  );
}}

export const WasmMembershipProofs = wasm.WasmMembershipProofs;
export const WasmSelfNameClaim = wasm.WasmSelfNameClaim;
export const WasmIssuerGrouping = wasm.WasmIssuerGrouping;

export const WasmOfflineOrderTracker = wasm.WasmOfflineOrderTracker;
export const WasmReceiverSetIndex = wasm.WasmReceiverSetIndex;
export const detailsShared = wasm.detailsShared;
export const identityCacheKey = wasm.identityCacheKey;
export function planRegisterAgent(opts, existingCachedId, peerId, startedAt) {{
  return unwrapComms(wasm.planRegisterAgent(opts, existingCachedId, peerId, startedAt));
}}
export function planUpdateAgent(existing, id, patch) {{
  return unwrapComms(wasm.planUpdateAgent(existing, id, patch));
}}
export const selectAgent = wasm.selectAgent;
export const selectVisibleAgents = wasm.selectVisibleAgents;
export const planSetAgentOffline = wasm.planSetAgentOffline;

export const PROBE_INTERVAL_MS = wasm.probeIntervalMs();
export const OFFLINE_PURGE_THRESHOLD_MS = wasm.offlinePurgeThresholdMs();
export const findDeadActiveAgents = wasm.findDeadActiveAgents;
export const findPurgeableOfflineAgents = wasm.findPurgeableOfflineAgents;

export const WasmConnectionApproval = wasm.WasmConnectionApproval;
export const buildConnectToRemote = wasm.buildConnectToRemote;
export const buildSelfPeerInfo = wasm.buildSelfPeerInfo;

export const formatNameFor = wasm.formatNameFor;
export const plainNamer = wasm.plainNamer;
export const idWithNames = wasm.idWithNames;
export function validateMachineName(name) {{
  const value = unwrapComms(wasm.validateMachineName(name));
  return value === null ? undefined : value;
}}
export function validatePrincipalName(name) {{
  const value = unwrapComms(wasm.validatePrincipalName(name));
  return value === null ? undefined : value;
}}
export const mergeSelfNames = wasm.mergeSelfNames;
export const collectNameParts = wasm.collectNameParts;
export const WasmResolvedNamer = wasm.WasmResolvedNamer;

export const namingUnavailable = wasm.namingUnavailable;
export const formatPetnameSet = wasm.formatPetnameSet;
export const formatPetnameClear = wasm.formatPetnameClear;
export const formatPetnameList = wasm.formatPetnameList;
export const formatMachineName = wasm.formatMachineName;
export const formatPrincipalName = wasm.formatPrincipalName;

export const LAN_WEB_UI_STALE_AFTER_MS = wasm.lanWebUiStaleAfterMs();
export const WasmLanWebUis = wasm.WasmLanWebUis;
export const formatLanWebUisAction = wasm.formatLanWebUisAction;

export const abbreviateCwd = wasm.abbreviateCwd;
export const renderAgentList = wasm.renderAgentList;

export const MAX_LOCAL_DELIVERY_DEDUP_KEYS = wasm.maxLocalDeliveryDedupKeys();
export const deliveryQueueEvictCount = wasm.deliveryQueueEvictCount;
export const canonicalEventKey = wasm.canonicalEventKey;
export const mergeRoomRecords = wasm.mergeRoomRecords;
export const refreshRoomMembership = wasm.refreshRoomMembership;
export const recordRoomMemberOp = wasm.recordRoomMemberOp;
export const planPresenceAdvert = wasm.planPresenceAdvert;
export const planAgentUpsert = wasm.planAgentUpsert;
export const planAgentOffline = wasm.planAgentOffline;
export const planRoomUpsert = wasm.planRoomUpsert;
export const planApplyPatchDelivery = wasm.planApplyPatchDelivery;
export const planFireLocalDelivery = wasm.planFireLocalDelivery;
export const planDeliverToMemberRoute = wasm.planDeliverToMemberRoute;
export const planDeliverToRoom = wasm.planDeliverToRoom;
export const planNotifyRoomsOfStatus = wasm.planNotifyRoomsOfStatus;
export function planNotifyRoomsOfNameChange(peerId, agentId, oldName, newName, subscribedRooms) {{
  return unwrapComms(
    wasm.planNotifyRoomsOfNameChange(peerId, agentId, oldName, newName, subscribedRooms),
  );
}}
export const planEmitDeliveryStatus = wasm.planEmitDeliveryStatus;
export const planMarkRead = wasm.planMarkRead;
export const planDrainDelivery = wasm.planDrainDelivery;
export const planStateSync = wasm.planStateSync;

export const deviceIdFromHex = wasm.deviceIdFromHex;
export const deviceIdToHex = wasm.deviceIdToHex;
export const extractDiscoveredRooms = wasm.extractDiscoveredRooms;

export async function verifyCapabilityToken(token, options) {{
  const chainIds = wasm.collectTokenChainIds(token);
  const revocations = await collectRevocationsForTokenIds(chainIds, options.revocation);
  return wasm.verifyCapabilityTokenResolved(
    token,
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    revocations,
    options.expectedBearer,
  );
}}

export async function mintRoomMemberGrant(options) {{
  const prepared = wasm.prepareRoomMemberGrantMint(
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    options.tokenId,
    options.bearerHex,
    options.roomPath,
  );
  if (!prepared.ok) return prepared;
  const sig = await options.identity.sign(prepared.signingInput);
  prepared.token[3] = Uint8Array.from(sig);
  return {{ ok: true, token: prepared.token }};
}}

export async function mintDmSendGrant(options) {{
  const prepared = wasm.prepareDmSendGrantMint(
    options.identity.deviceId,
    options.identity.identityKey,
    options.clock.now(),
    options.tokenId,
    options.bearerHex,
    options.delegationsRemaining,
  );
  if (!prepared.ok) return prepared;
  const sig = await options.identity.sign(prepared.signingInput);
  prepared.token[3] = Uint8Array.from(sig);
  return {{ ok: true, token: prepared.token }};
}}

export async function mintRevocationEntry(options) {{
  const prepared = wasm.prepareRevocationEntryMint(
    options.identity.deviceId,
    options.identity.identityKey,
    options.tokenId,
    options.revokedAt,
  );
  const sig = await options.identity.sign(prepared.signingInput);
  prepared.entry[3] = Uint8Array.from(sig);
  return prepared.entry;
}}

export async function recordRoomSendNotice(deps, options) {{
  const prepared = wasm.prepareRoomNoticeSign(
    deps.identity.deviceId,
    deps.identity.identityKey,
    deps.clock.now(),
    options.noticeId,
    options,
  );
  const sig = await deps.identity.sign(prepared.signingInput);
  prepared.notice[3] = Uint8Array.from(sig);
  const encoded = Uint8Array.from(wasm.encodeRoomNoticeCbor(prepared.notice));
  const headKey = wasm.dataSyncHeadKey(deps.identity.deviceId);
  const existing = await deps.storage.get(headKey);
  const plan = wasm.planDataSyncAppend(deps.identity.deviceId, existing);
  await deps.storage.set(plan.entryKey, encoded);
  await deps.storage.set(plan.headKey, Uint8Array.from(plan.headBytes));
  return {{
    seq: plan.seq,
    haveFrame: {{
      type: "data-have",
      peer: Uint8Array.from(plan.haveFrame.peer),
      "head-seq": plan.haveFrame["head-seq"],
    }},
  }};
}}

export const extractRouterMessage = wasm.extractRouterMessage;
export const planIncomingRouterRequest = wasm.planIncomingRouterRequest;

export function resolveLifecycleRoomId(localRooms, discoveredRooms, roomIdOrName) {{
  return unwrapComms(wasm.resolveLifecycleRoomId(localRooms, discoveredRooms, roomIdOrName));
}}
export function planCreateRoom(name, roomType, owner, description, createdAt, existingRoomIds) {{
  return unwrapComms(
    wasm.planCreateRoom(name, roomType, owner, description, createdAt, existingRoomIds),
  );
}}
export const planListRooms = wasm.planListRooms;
export function planJoinRoomStart(
  roomIdOrName,
  agentId,
  peerId,
  localRooms,
  discoveredRooms,
  hasRoomToken,
) {{
  return unwrapComms(
    wasm.planJoinRoomStart(
      roomIdOrName,
      agentId,
      peerId,
      localRooms,
      discoveredRooms,
      hasRoomToken,
    ),
  );
}}
export function parseJoinRemoteRoomOutcome(roomPath, owner, localName, outcome, createdAt) {{
  return unwrapWave2A(
    wasm.parseJoinRemoteRoomOutcome(roomPath, owner, localName, outcome, createdAt),
  );
}}
export function planRefreshRoomMembersStart(roomPath, hasToken) {{
  return unwrapComms(wasm.planRefreshRoomMembersStart(roomPath, hasToken));
}}
export function parseRefreshRoomMembersOutcome(
  roomPath,
  owner,
  localName,
  existingRoom,
  outcome,
  createdAt,
) {{
  return unwrapWave2A(
    wasm.parseRefreshRoomMembersOutcome(
      roomPath,
      owner,
      localName,
      existingRoom,
      outcome,
      createdAt,
    ),
  );
}}
export function planRequestDmAccessStart(peerId, counterpart) {{
  return unwrapComms(wasm.planRequestDmAccessStart(peerId, counterpart));
}}
export function parseRequestDmAccessOutcome(counterpart, outcome) {{
  return unwrapWave2A(wasm.parseRequestDmAccessOutcome(counterpart, outcome));
}}
export function planLeaveRoom(roomIdOrName, agentId, peerId, localRooms, discoveredRooms) {{
  return unwrapComms(
    wasm.planLeaveRoom(roomIdOrName, agentId, peerId, localRooms, discoveredRooms),
  );
}}
export function planLeaveRemoteRoom(roomPath, hasToken, reason) {{
  return unwrapComms(wasm.planLeaveRemoteRoom(roomPath, hasToken, reason));
}}
export function planInviteToRoom(roomIdOrName, targetId, inviterId, localRooms, discoveredRooms) {{
  return unwrapComms(
    wasm.planInviteToRoom(roomIdOrName, targetId, inviterId, localRooms, discoveredRooms),
  );
}}
export const buildRoomInviteParams = wasm.buildRoomInviteParams;
export function planDeclineInvite(roomId, agentId, peerId) {{
  return unwrapComms(wasm.planDeclineInvite(roomId, agentId, peerId));
}}
export function planKickFromRoom(roomIdOrName, kickerId, localRooms, discoveredRooms) {{
  return unwrapComms(
    wasm.planKickFromRoom(roomIdOrName, kickerId, localRooms, discoveredRooms),
  );
}}
export function planDestroyRoom(roomIdOrName, agentId, localRooms, discoveredRooms) {{
  return unwrapComms(
    wasm.planDestroyRoom(roomIdOrName, agentId, localRooms, discoveredRooms),
  );
}}
export function classifyPresentDmGrant(
  deviceVerdictOk,
  deviceReason,
  userVerdictOk,
  userReason,
  userRootIssuerHex,
  userExpiresMs,
) {{
  return unwrapComms(
    wasm.classifyPresentDmGrant(
      deviceVerdictOk,
      deviceReason,
      userVerdictOk,
      userReason,
      userRootIssuerHex,
      userExpiresMs,
    ),
  );
}}

export const WasmPendingRoomRequestQueue = wasm.WasmPendingRoomRequestQueue;
export const WasmPendingRoomJoinTable = wasm.WasmPendingRoomJoinTable;
export function requirePendingRoomJoinKey(table, roomPath, requesterId) {{
  return unwrapComms(table.requireKey(roomPath, requesterId));
}}
export const extractRoomSendMessageId = wasm.extractRoomSendMessageId;
export const planHandleRoomSend = wasm.planHandleRoomSend;
export const planHandleRoomNotify = wasm.planHandleRoomNotify;
export const planHandleRoomRead = wasm.planHandleRoomRead;
export const planHandleRoomMembers = wasm.planHandleRoomMembers;
export const buildRoomJoinOkResponse = wasm.buildRoomJoinOkResponse;
export function planHandleRoomJoinGate(peerId, roomPath, hasToken, dmInitiatedByMe) {{
  return unwrapComms(
    wasm.planHandleRoomJoinGate(peerId, roomPath, hasToken, dmInitiatedByMe),
  );
}}
export const planHandleRoomJoinDecision = wasm.planHandleRoomJoinDecision;
export const planHandleRoomInvite = wasm.planHandleRoomInvite;
export const planHandleRoomLeave = wasm.planHandleRoomLeave;
export const finishFlushedRequest = wasm.finishFlushedRequest;

export function planSendRoomMessage(
  roomId,
  roomExists,
  isMember,
  hasToken,
  from,
  content,
  messageIdBytes,
  timestamp,
  replyTo,
  streamingBehavior,
  roomMembers,
) {{
  return unwrapWave2A(
    wasm.planSendRoomMessage(
      roomId,
      roomExists,
      isMember,
      hasToken,
      from,
      content,
      messageIdBytes,
      timestamp,
      replyTo,
      streamingBehavior,
      roomMembers,
    ),
  );
}}
export const buildRoomSendParams = wasm.buildRoomSendParams;
export const filterRoomMessages = wasm.filterRoomMessages;
export function planSendDmRecipient(from, to, recipientExists, recipientVisibility) {{
  return unwrapComms(
    wasm.planSendDmRecipient(from, to, recipientExists, recipientVisibility),
  );
}}
export const buildDmMessage = wasm.buildDmMessage;
export const memberDeliveryFromOutcome = wasm.memberDeliveryFromOutcome;
export function finishSendDmOutcome(to, outcome) {{
  return unwrapComms(wasm.finishSendDmOutcome(to, outcome));
}}

export const bytesToHex = wasm.bytesToHex;

const _wave4bConstants = wasm.wave4bConstants();
export const MAX_SNAPSHOT_ENTRIES = _wave4bConstants.MAX_SNAPSHOT_ENTRIES;
export const MAX_KNOWN_AGENTS = _wave4bConstants.MAX_KNOWN_AGENTS;
export const MAX_AGENTS_PER_SOURCE = _wave4bConstants.MAX_AGENTS_PER_SOURCE;
export const MAX_HELD_SENDERS = _wave4bConstants.MAX_HELD_SENDERS;
export const MAX_HELD_AGENTS_PER_SENDER = _wave4bConstants.MAX_HELD_AGENTS_PER_SENDER;
export const MAX_HELD_DEPARTURES_PER_SENDER = _wave4bConstants.MAX_HELD_DEPARTURES_PER_SENDER;
export const COORDINATOR_TAKEOVER_ROUNDS = _wave4bConstants.COORDINATOR_TAKEOVER_ROUNDS;
export const MAX_VERIFICATIONS_PER_BATCH = _wave4bConstants.MAX_VERIFICATIONS_PER_BATCH;
export const NEGATIVE_VERDICT_TTL_MS = _wave4bConstants.NEGATIVE_VERDICT_TTL_MS;
export const AGENT_COMMS_VERSION_GOSSIP_KEY = _wave4bConstants.AGENT_COMMS_VERSION_GOSSIP_KEY;
export const AGENT_DETAILS_VERB = _wave4bConstants.AGENT_DETAILS_VERB;
export const AGENT_DETAILS_CAPABILITY_VERB = _wave4bConstants.AGENT_DETAILS_CAPABILITY_VERB;
export const DETAILS_ROUTE_WAIT_MS = _wave4bConstants.DETAILS_ROUTE_WAIT_MS;
export const DETAILS_ROUTE_RETRY_MS = _wave4bConstants.DETAILS_ROUTE_RETRY_MS;

export const WasmCoordinatorRole = wasm.WasmCoordinatorRole;
export const WasmElectionSessions = wasm.WasmElectionSessions;
export const WasmAgentSlots = wasm.WasmAgentSlots;
export const WasmDeferredIntake = wasm.WasmDeferredIntake;
export const WasmContestCoordinator = wasm.WasmContestCoordinator;
export const WasmPeerLifecycle = wasm.WasmPeerLifecycle;
export const WasmKnownDevicesIndex = wasm.WasmKnownDevicesIndex;
export const WasmDirectoryAdmission = wasm.WasmDirectoryAdmission;
export const WasmAgentDetailsCache = wasm.WasmAgentDetailsCache;

export const isWellFormedAgent = wasm.isWellFormedAgent;
export const isAwaitingAuthority = wasm.isAwaitingAuthority;
export const planPeerListDials = wasm.planPeerListDials;
export const shouldDialJoinedPeer = wasm.shouldDialJoinedPeer;
export const buildIntroducedPeer = wasm.buildIntroducedPeer;
export const stateToShare = wasm.stateToShare;
export const planJoinBindError = wasm.planJoinBindError;
export const planClaimWhileAlone = wasm.planClaimWhileAlone;
export const planCoordinatorHandover = wasm.planCoordinatorHandover;
export const shouldRetireDepartedAgent = wasm.shouldRetireDepartedAgent;
export const mergeKnownDevicesDecisions = wasm.mergeKnownDevicesDecisions;
export const findPresenceAdvert = wasm.findPresenceAdvert;
export const readMembershipProof = wasm.readMembershipProof;
export const readNameClaim = wasm.readNameClaim;
export const buildReadvertiseGossipPayloads = wasm.buildReadvertiseGossipPayloads;
export const shouldStartGossipInterval = wasm.shouldStartGossipInterval;
export const staysAdmitted = wasm.staysAdmitted;
export const prepareDirectoryAdmissionEntries = wasm.prepareDirectoryAdmissionEntries;
export const extractPeerWireMeshCoreVersion = wasm.extractPeerWireMeshCoreVersion;
export const extractPeerAgentCommsVersions = wasm.extractPeerAgentCommsVersions;
export const parseQueryVersionOutcome = wasm.parseQueryVersionOutcome;
export const handleAgentDetailsRequest = wasm.handleAgentDetailsRequest;
export const parseAgentDetails = wasm.parseAgentDetails;
export const ownAgentDetailsOf = wasm.ownAgentDetailsOf;
export const planAgentDetailsRefresh = wasm.planAgentDetailsRefresh;
export const isTransientDetailsOutcome = wasm.isTransientDetailsOutcome;
export const computeMeshGraph = wasm.computeMeshGraph;
export const handlePathTraceRequest = wasm.handlePathTraceRequest;
export const planTraceMeshPath = wasm.planTraceMeshPath;
export const notConnectedTraceResult = wasm.notConnectedTraceResult;
export const planHubForwarding = wasm.planHubForwarding;
export const notConnectedManageOutcome = wasm.notConnectedManageOutcome;

const _wave4cConstants = wasm.wave4cConstants();
export const WRITER_LOG_ID_BYTES = _wave4cConstants.WRITER_LOG_ID_BYTES;
export const WRITER_NONCE_BYTES = _wave4cConstants.WRITER_NONCE_BYTES;
export const UNDECODABLE_REASON = _wave4cConstants.UNDECODABLE_REASON;
export const LEDGER_STALL_ROUNDS = _wave4cConstants.LEDGER_STALL_ROUNDS;
export const LEDGER_REPORT_REPEAT_ROUNDS = _wave4cConstants.LEDGER_REPORT_REPEAT_ROUNDS;
export const MAX_TRACKED_LEDGER_LOGS = _wave4cConstants.MAX_TRACKED_LEDGER_LOGS;
export const MAX_ANNOUNCED_HEAD_DISTANCE = _wave4cConstants.MAX_ANNOUNCED_HEAD_DISTANCE;
export const DATA_ENTRIES_RESPONSE_LIMIT = _wave4cConstants.DATA_ENTRIES_RESPONSE_LIMIT;
export const PRINCIPAL_DELEGATION_DEPTH = _wave4cConstants.PRINCIPAL_DELEGATION_DEPTH;
export const ACCOUNT_JOIN_VERB = _wave4cConstants.ACCOUNT_JOIN_VERB;
export const ACCOUNT_JOIN_CAPABILITY_VERB = _wave4cConstants.ACCOUNT_JOIN_CAPABILITY_VERB;
export const NO_ROUTE_CODES = _wave4cConstants.NO_ROUTE_CODES;
export const JOIN_ROUTE_WAIT_MS = _wave4cConstants.JOIN_ROUTE_WAIT_MS;
export const JOIN_ROUTE_RETRY_MS = _wave4cConstants.JOIN_ROUTE_RETRY_MS;

export function deriveAccountLedgerKeys(accountPrivateKeyPem) {{
  return unwrapWave2A(wasm.deriveAccountLedgerKeys(accountPrivateKeyPem));
}}

export function generateLedgerWriterNonce(host) {{
  return unwrapWave2A(wasm.generateLedgerWriterNonce(host));
}}

export function writerLogId(entryKey, writerKey, nonce) {{
  return unwrapWave2A(wasm.writerLogId(entryKey, writerKey, nonce));
}}

export const isWriterLogId = wasm.isWriterLogId;

export function sealLedgerEntry(host, entryKey, writerKey, logId, seq, plaintext) {{
  return unwrapWave2A(wasm.sealLedgerEntry(host, entryKey, writerKey, logId, seq, plaintext));
}}

export const openLedgerEntry = wasm.openLedgerEntry;

export const formatDamagedEntryMessage = wasm.formatDamagedEntryMessage;
export const formatUnreadableRevocationsMessage = wasm.formatUnreadableRevocationsMessage;
export const formatUnverifiedRevocationMessage = wasm.formatUnverifiedRevocationMessage;
export const WasmAccountLedgerState = wasm.WasmAccountLedgerState;

export function accountLedgerDir(host, userIdentityOptions, principalDeviceId) {{
  return unwrapWave2A(wasm.accountLedgerDir(host, userIdentityOptions, principalDeviceId));
}}

export const accountLedgerLockFile = wasm.accountLedgerLockFile;

export const WasmLedgerGapTracker = wasm.WasmLedgerGapTracker;

export const WasmDataConnectionRegistry = wasm.WasmDataConnectionRegistry;
export const decideDirectDataRoute = wasm.decideDirectDataRoute;
export const decideRelayedDataRoute = wasm.decideRelayedDataRoute;
export const ledgerOfferRoundReached = wasm.ledgerOfferRoundReached;
export const planRequestFrom = wasm.planRequestFrom;
export const noLiveConnectionError = wasm.noLiveConnectionError;

export class CapabilityAskState {{
  #inner;
  constructor() {{
    this.#inner = new wasm.WasmCapabilityAskState();
  }}
  register(host, capability, scopeKind, scopePath, requesterDeviceHex) {{
    return this.#inner.register(host, capability, scopeKind, scopePath, requesterDeviceHex);
  }}
  expire(requestId) {{
    return this.#inner.expire(requestId);
  }}
  listPending() {{
    return this.#inner.listPending();
  }}
  takeAccept(requestId, expires, delegationsRemaining, capability) {{
    return unwrapComms(
      this.#inner.takeAccept(requestId, expires, delegationsRemaining, capability),
    );
  }}
  takeReject(requestId, reason) {{
    return unwrapComms(this.#inner.takeReject(requestId, reason));
  }}
}}

export const dmGrantsUnavailable = wasm.dmGrantsUnavailable;
export const dmAdmitDelegationDepth = wasm.dmAdmitDelegationDepth;
export const formatDmAdmitResult = wasm.formatDmAdmitResult;

export function parseDmUseGrant(grantText) {{
  return unwrapComms(wasm.parseDmUseGrant(grantText));
}}

export const formatDmUseGrantResult = wasm.formatDmUseGrantResult;
export const formatDmRevokeResult = wasm.formatDmRevokeResult;

export function validateInviteTtl(ttlMs) {{
  return unwrapComms(wasm.validateInviteTtl(ttlMs));
}}

export function validateJoinLabel(label) {{
  return unwrapComms(wasm.validateJoinLabel(label));
}}

export const shouldRetryJoinRoute = wasm.shouldRetryJoinRoute;

export function extractSealedInviteReply(result, sealed, errorCode, errorMessage) {{
  return unwrapComms(wasm.extractSealedInviteReply(result, sealed, errorCode, errorMessage));
}}

export class AccountInviteTable {{
  #inner;
  constructor() {{
    this.#inner = new wasm.WasmAccountInviteTable();
  }}
  register(code, expiresAt, deviceId) {{
    this.#inner.register(code, expiresAt, deviceId);
  }}
  pruneExpired(nowMs) {{
    return this.#inner.pruneExpired(nowMs);
  }}
  beginRedeem(params) {{
    return this.#inner.beginRedeem(params);
  }}
  commitRedeem(host, code, privateKey, displayName) {{
    return unwrapComms(this.#inner.commitRedeem(host, code, privateKey, displayName));
  }}
}}

export const MAX_MESSAGE_BYTES = {max_message_bytes};
export const MESSAGE_TOO_LARGE = {message_too_large};

export function requireMessageWithinLimit(content) {{
  return unwrapComms(wasm.requireMessageWithinLimit(content));
}}

export const describeMessageDeliveryFor = wasm.describeMessageDeliveryFor;
export const formatWhoamiVersionLines = wasm.formatWhoamiVersionLines;
export const formatUpdateVersionSuffix = wasm.formatUpdateVersionSuffix;

export function planProjectRoom(pathStyle, agentId, cwd) {{
  return unwrapComms(wasm.planProjectRoom(pathStyle, agentId, cwd));
}}

export const drainAndFormatEvents = wasm.drainAndFormatEvents;

export async function ensureProjectRoom(store, agentId, cwd, pathStyle = "posix") {{
  const plan = planProjectRoom(pathStyle, agentId, cwd);
  const existing = await store.getRoom(plan.roomId);
  if (existing) {{
    if (!existing.members.includes(agentId)) {{
      await store.joinRoom(plan.roomId, agentId);
    }}
    return plan.roomId;
  }}
  await store.createRoom({{
    name: plan.localName,
    type: "public",
    owner: agentId,
    description: plan.description,
  }});
  return plan.roomId;
}}

export async function ensureRegistered(opts) {{
  const pathStyle = opts.pathStyle ?? "posix";
  const pid = opts.pid ?? 0;
  await opts.store.init();
  const identity = await opts.store.readIdentity(opts.harness, opts.cwd);
  if (identity) {{
    await opts.store.updateAgent(identity.id, {{ status: "active", pid }});
    await ensureProjectRoom(opts.store, identity.id, opts.cwd, pathStyle);
    return {{ agentId: identity.id, store: opts.store, isNew: false }};
  }}
  const agent = await opts.store.registerAgent({{
    name: opts.defaultName,
    harness: opts.harness,
    cwd: opts.cwd,
    pid,
    visibility: opts.visibility ?? "visible",
    tags: opts.tags ?? [],
  }});
  await ensureProjectRoom(opts.store, agent.id, opts.cwd, pathStyle);
  return {{ agentId: agent.id, store: opts.store, isNew: true }};
}}

export async function drainAndFormat(store, agentId) {{
  const events = await store.drainDelivery(agentId);
  return drainAndFormatEvents(events);
}}

export const notMeshBacked = wasm.notMeshBacked;

export async function tryMeshAction(verb, action) {{
  try {{
    return {{ content: await action(), isError: false }};
  }} catch (err) {{
    return wasm.formatMeshActionError(
      verb,
      err instanceof Error ? err.message : String(err),
    );
  }}
}}

function trySyncToolAction(verb, action) {{
  try {{
    return {{ content: action(), isError: false }};
  }} catch (err) {{
    return wasm.formatMeshActionError(
      verb,
      err instanceof Error ? err.message : String(err),
    );
  }}
}}

async function resolveToolNamer(naming, agentId) {{
  return naming === undefined ? plainNamer : naming.namer(agentId);
}}

export async function handleCommsToolAction(deps, ctx, action) {{
  const store = deps.store;
  const discovery = deps.discovery;
  const naming = deps.naming;
  try {{
    switch (action.action) {{
      case "register": {{
        const agent = await store.registerAgent({{
          name: action.name,
          harness: ctx.harness,
          cwd: ctx.cwd,
          pid: ctx.pid,
          visibility: action.visibility,
          tags: action.tags,
        }});
        return wasm.formatRegisterResult(agent);
      }}
      case "update": {{
        const patch = {{}};
        if (action.visibility !== undefined) patch.visibility = action.visibility;
        if (action.status !== undefined) patch.status = action.status;
        if (action.name !== undefined) patch.name = action.name;
        if (action.tags !== undefined) patch.tags = action.tags;
        const agent = await store.updateAgent(ctx.agentId, patch);
        const unreadable = deps.getUnreadableLedgerEntries?.() ?? 0;
        const stalled = deps.getStalledLedgerLogs?.() ?? [];
        const newer = deps.getNewerVersionIfAny?.();
        return wasm.formatUpdateResult(
          agent,
          deps.ownVersion,
          deps.wireMeshCoreVersion,
          store.getCcPeerVersion?.(),
          unreadable,
          stalled,
          newer,
        );
      }}
      case "whoami": {{
        const agent = await store.getAgent(ctx.agentId);
        if (!agent) return wasm.whoamiNotRegistered();
        const principal = store.getUserPrincipalId?.();
        const machine = store.getMachineId?.();
        const namer = await resolveToolNamer(naming, ctx.agentId);
        const principalNamed = principal !== undefined ? namer(principal) : undefined;
        const machineNamed = machine !== undefined ? namer(machine) : undefined;
        const stalled = deps.getStalledLedgerLogs?.() ?? [];
        const newer = deps.getNewerVersionIfAny?.();
        return wasm.formatWhoamiResult(
          agent,
          principal,
          principalNamed,
          machine,
          machineNamed,
          deps.ownVersion,
          deps.wireMeshCoreVersion,
          store.getCcPeerVersion?.(),
          stalled,
          newer,
        );
      }}
      case "web_url": {{
        return wasm.formatWebUrlStatus(
          deps.getWebUrlStatus?.() ?? {{ kind: "not_running" }},
        );
      }}
      case "create_room": {{
        const room = await store.createRoom({{
          name: action.name,
          type: action.type,
          owner: ctx.agentId,
          description: action.description,
        }});
        await store.joinRoom(room.id, ctx.agentId);
        return wasm.formatCreateRoomResult(room);
      }}
      case "list_rooms": {{
        return wasm.formatListRoomsResult(
          await store.listRooms(ctx.agentId),
          ctx.agentId,
        );
      }}
      case "join_room": {{
        return wasm.formatJoinRoomResult(
          await store.joinRoom(action.room, ctx.agentId),
        );
      }}
      case "leave_room": {{
        await store.leaveRoom(action.room, ctx.agentId);
        return wasm.formatLeaveRoomResult(action.room);
      }}
      case "send": {{
        requireMessageWithinLimit(action.content);
        const sendOpts = {{}};
        if (action.replyTo !== undefined) sendOpts.replyTo = action.replyTo;
        if (action.streamingBehavior !== undefined) {{
          sendOpts.streamingBehavior = action.streamingBehavior;
        }}
        const {{ message, deliveries }} = await store.sendRoomMessage(
          action.target,
          ctx.agentId,
          action.content,
          sendOpts,
        );
        return wasm.formatSendRoomResult(action.target, message.id, deliveries);
      }}
      case "dm": {{
        requireMessageWithinLimit(action.content);
        const {{ message, delivery }} = await store.sendDm(
          ctx.agentId,
          action.target,
          action.content,
          action.streamingBehavior,
        );
        return wasm.formatDmResult(action.target, message.id, delivery);
      }}
      case "list_agents": {{
        const agents = await store.listAgents(ctx.agentId);
        if (agents.length === 0) {{
          return {{ content: "No other agents online.", isError: false }};
        }}
        store.agentDetailsExchange?.refresh(agents, ctx.agentId);
        const namer = await resolveToolNamer(naming, ctx.agentId);
        const agentNamesBesideId = {{}};
        const cachedDetails = {{}};
        const versions = {{}};
        for (const a of agents) {{
          agentNamesBesideId[a.id] = namer(a.id, {{
            selfName: a.name,
            besideFullId: true,
          }});
          const asked = store.agentDetailsExchange?.cached(a.id);
          if (asked !== undefined) {{
            cachedDetails[a.id] = {{
              cwd: asked.cwd,
              roomPaths: asked.rooms.map((r) => r.path),
            }};
          }}
          const isSelf = a.id === ctx.agentId;
          versions[a.id] = {{
            agentComms: isSelf ? deps.ownVersion : store.getPeerAgentCommsVersion?.(a.id),
            wireMeshCore: isSelf
              ? deps.wireMeshCoreVersion
              : store.getPeerWireMeshCoreVersion?.(a.id),
            ccPeer: isSelf ? store.getCcPeerVersion?.() : store.getPeerCcPeerVersion?.(a.id),
          }};
        }}
        const machinesMap = await store.listAgentMachines?.();
        const ownMachine = store.getMachineId?.();
        const machines =
          machinesMap !== undefined ? Object.fromEntries(machinesMap) : undefined;
        const machineLabels = {{}};
        if (machinesMap !== undefined) {{
          for (const machineId of machinesMap.values()) {{
            if (!(machineId in machineLabels)) {{
              machineLabels[machineId] = namer(machineId);
            }}
          }}
        }}
        if (ownMachine !== undefined && !(ownMachine in machineLabels)) {{
          machineLabels[ownMachine] = namer(ownMachine);
        }}
        return wasm.renderAgentList({{
          agents,
          selfId: ctx.agentId,
          homeDir: deps.homeDir,
          agentNamesBesideId,
          cachedDetails,
          versions,
          machines,
          ownMachine,
          machineLabels,
        }});
      }}
      case "read_room": {{
        return wasm.formatReadRoomResult(
          await store.readRoomMessages(action.room, action.since),
        );
      }}
      case "invite": {{
        await store.inviteToRoom(action.room, action.agent, ctx.agentId);
        return wasm.formatInviteResult(action.agent, action.room);
      }}
      case "decline_invite": {{
        await store.declineInvite(action.room, ctx.agentId, action.reason);
        return wasm.formatDeclineInviteResult(action.room);
      }}
      case "kick": {{
        await store.kickFromRoom(action.room, action.agent, ctx.agentId);
        return wasm.formatKickResult(action.agent, action.room);
      }}
      case "destroy_room": {{
        await store.destroyRoom(action.room, ctx.agentId);
        return wasm.formatDestroyRoomResult(action.room);
      }}
      case "mesh_connect": {{
        if (!store.connectToRemote) return notMeshBacked("mesh_connect");
        return tryMeshAction("connect", async () => {{
          await store.connectToRemote(action.host, action.port);
          return wasm.formatMeshConnectResult(action.host, action.port);
        }});
      }}
      case "mesh_accept": {{
        if (!store.acceptConnection) return notMeshBacked("mesh_accept");
        return tryMeshAction("accept", async () => {{
          await store.acceptConnection(action.connectionId);
          return wasm.formatMeshAcceptResult(action.connectionId);
        }});
      }}
      case "mesh_reject": {{
        if (!store.rejectConnection) return notMeshBacked("mesh_reject");
        return tryMeshAction("reject", async () => {{
          await store.rejectConnection(action.connectionId, action.reason);
          return wasm.formatMeshRejectResult(action.connectionId, action.reason);
        }});
      }}
      case "mesh_pending": {{
        if (!store.listPendingConnections) return notMeshBacked("mesh_pending");
        return wasm.formatMeshPendingResult(store.listPendingConnections());
      }}
      case "room_accept": {{
        if (!store.acceptRoomJoin) return notMeshBacked("room_accept");
        return trySyncToolAction("accept", () => {{
          store.acceptRoomJoin(action.room, action.requesterId);
          return wasm.formatRoomAcceptResult(action.room, action.requesterId);
        }});
      }}
      case "room_reject": {{
        if (!store.rejectRoomJoin) return notMeshBacked("room_reject");
        return trySyncToolAction("reject", () => {{
          store.rejectRoomJoin(action.room, action.requesterId, action.reason);
          return wasm.formatRoomRejectResult(action.room, action.requesterId);
        }});
      }}
      case "room_pending": {{
        if (!store.listPendingRoomJoins) return notMeshBacked("room_pending");
        return wasm.formatRoomPendingResult(store.listPendingRoomJoins());
      }}
      case "capability_accept": {{
        if (!store.acceptCapabilityRequest) return notMeshBacked("capability_accept");
        return tryMeshAction("accept", async () => {{
          await store.acceptCapabilityRequest(action.requestId, {{
            expires: action.expires,
            ...(action.delegationsRemaining !== undefined
              ? {{ delegationsRemaining: action.delegationsRemaining }}
              : {{}}),
            ...(action.capability !== undefined
              ? {{ capability: action.capability }}
              : {{}}),
          }});
          return wasm.formatCapabilityAcceptResult(action.requestId);
        }});
      }}
      case "capability_reject": {{
        if (!store.rejectCapabilityRequest) return notMeshBacked("capability_reject");
        return tryMeshAction("reject", async () => {{
          await store.rejectCapabilityRequest(action.requestId, action.reason);
          return wasm.formatCapabilityRejectResult(action.requestId);
        }});
      }}
      case "capability_pending": {{
        if (!store.listPendingCapabilityRequests) {{
          return notMeshBacked("capability_pending");
        }}
        return wasm.formatCapabilityPendingResult(
          store.listPendingCapabilityRequests(),
        );
      }}
      case "mesh_discover": {{
        if (!discovery) return wasm.discoveryUnavailable();
        return wasm.formatMeshDiscoverResult(
          await discovery.discover({{ backendName: action.method }}),
        );
      }}
      case "mesh_advertise": {{
        if (!discovery) return wasm.discoveryUnavailable();
        const port = action.port ?? {default_mesh_coordinator_port};
        const opts = {{ name: action.name, port }};
        if (action.adapter !== undefined) opts.adapter = action.adapter;
        const id = await discovery.advertise(action.method, opts);
        return wasm.formatMeshAdvertiseResult(action.name, action.method, port, id);
      }}
      case "mesh_unadvertise": {{
        if (!discovery) return wasm.discoveryUnavailable();
        await discovery.stopAdvertising(action.id);
        return wasm.formatMeshUnadvertiseResult(action.id);
      }}
      case "mesh_interfaces": {{
        if (!store.getNetworkInterfaces) return notMeshBacked("mesh_interfaces");
        return wasm.formatMeshInterfacesResult(store.getNetworkInterfaces());
      }}
      case "lan_web_uis": {{
        if (!store.lanWebUis) return wasm.formatLanWebUisAction(undefined);
        const namer = await resolveToolNamer(naming, ctx.agentId);
        const pairs = store.lanWebUis
          .list()
          .map((entry) => [entry, namer(entry.peerId, {{ besideFullId: true }})]);
        return wasm.formatLanWebUisAction(pairs);
      }}
      case "mesh_listen": {{
        const checked = wasm.validateListenerPolicy(action.policy);
        if (!checked.ok) return checked.result;
        if (!store.addListener) return notMeshBacked("mesh_listen");
        return tryMeshAction("add listener", async () => {{
          const id = await store.addListener(
            action.host,
            action.port ?? 0,
            checked.policy,
          );
          return wasm.formatMeshListenResult(
            id,
            action.host,
            action.port,
            checked.policy,
          );
        }});
      }}
      case "mesh_unlisten": {{
        if (!store.removeListener) return notMeshBacked("mesh_unlisten");
        return tryMeshAction("remove listener", async () => {{
          await store.removeListener(action.id);
          return wasm.formatMeshUnlistenResult(action.id);
        }});
      }}
      case "mesh_listeners": {{
        if (!store.listListeners) return notMeshBacked("mesh_listeners");
        return wasm.formatMeshListenersResult(store.listListeners());
      }}
      case "mesh_set_visibility": {{
        if (!store.setVisibility) return wasm.visibilityUnavailable();
        await store.setVisibility(action.visibility, action.adapter);
        return wasm.formatMeshSetVisibilityResult(action.visibility, action.adapter);
      }}
      case "mesh_get_visibility": {{
        if (!store.getVisibility) return wasm.visibilityUnavailable();
        return wasm.formatMeshGetVisibilityResult(store.getVisibility());
      }}
      case "mesh_graph": {{
        if (!store.meshGraph) return notMeshBacked("mesh_graph");
        const graph = store.meshGraph();
        if (graph.nodes.length === 0) return wasm.formatMeshGraphParts([], []);
        const namer = await resolveToolNamer(naming, ctx.agentId);
        const nodes = graph.nodes.map((node) =>
          wasm.idWithNames(node, namer(node, {{ besideFullId: true }})),
        );
        const edges = graph.edges.map((edge) => ({{
          kind: edge.kind,
          fromName: namer(edge.from),
          toName: namer(edge.to),
          ...(edge.kind === "relay" && edge.via !== undefined
            ? {{ viaName: namer(edge.via) }}
            : {{}}),
        }}));
        return wasm.formatMeshGraphParts(nodes, edges);
      }}
      case "mesh_trace": {{
        if (!store.meshTrace) return notMeshBacked("mesh_trace");
        return tryMeshAction(`trace ${{action.target}}`, async () => {{
          const result = await store.meshTrace(action.target, action.timeoutMs);
          const rendered = wasm.formatMeshTraceResult(action.target, result);
          if (!rendered.ok) throw new Error(rendered.error);
          return rendered.value;
        }});
      }}
      case "gateway_trust": {{
        const checked = wasm.validateGatewayTrustInput(
          action.device,
          action.principal,
          action.machine,
        );
        if (!checked.ok) return checked.result;
        if (checked.target === "machine") {{
          if (!store.addTrustedGatewayMachine) return wasm.gatewayTrustUnavailable();
          store.addTrustedGatewayMachine(action.device);
        }} else if (checked.target === "principal") {{
          if (!store.addTrustedGatewayPrincipal) return wasm.gatewayTrustUnavailable();
          store.addTrustedGatewayPrincipal(action.device);
        }} else {{
          if (!store.addTrustedGateway) return wasm.gatewayTrustUnavailable();
          store.addTrustedGateway(action.device);
        }}
        return wasm.formatGatewayTrustResult(checked.target, action.device);
      }}
      case "gateway_untrust": {{
        const listed =
          action.machine === true
            ? store.listTrustedGatewayMachines?.()
            : action.principal === true
              ? store.listTrustedGatewayPrincipals?.()
              : store.listTrustedGateways?.();
        const checked = wasm.validateGatewayUntrustInput(
          action.device,
          action.principal,
          action.machine,
          listed,
        );
        if (!checked.ok) return checked.result;
        if (checked.target === "machine") {{
          if (!store.removeTrustedGatewayMachine) return wasm.gatewayTrustUnavailable();
          store.removeTrustedGatewayMachine(action.device);
        }} else if (checked.target === "principal") {{
          if (!store.removeTrustedGatewayPrincipal) {{
            return wasm.gatewayTrustUnavailable();
          }}
          store.removeTrustedGatewayPrincipal(action.device);
        }} else {{
          if (!store.removeTrustedGateway) return wasm.gatewayTrustUnavailable();
          store.removeTrustedGateway(action.device);
        }}
        return wasm.formatGatewayUntrustResult(checked.target, action.device);
      }}
      case "gateway_list_trusted": {{
        if (!store.listTrustedGateways) return wasm.gatewayTrustUnavailable();
        const devices = store.listTrustedGateways();
        const principals = store.listTrustedGatewayPrincipals?.() ?? [];
        const machines = store.listTrustedGatewayMachines?.() ?? [];
        const members = store.listVerifiedMembers?.() ?? [];
        const namer = await resolveToolNamer(naming, ctx.agentId);
        const fmtEntry = (id) =>
          wasm.idWithNames(id, namer(id, {{ besideFullId: true }}));
        const principalMembers = members
          .filter((m) => m.kind === "principal")
          .map((m) => ({{ entry: fmtEntry(m.device), issuer: namer(m.issuer) }}));
        const machineMembers = members
          .filter((m) => m.kind === "machine")
          .map((m) => ({{ entry: fmtEntry(m.device), issuer: namer(m.issuer) }}));
        return wasm.formatGatewayListTrustedParts(
          devices.map(fmtEntry),
          principals.map(fmtEntry),
          machines.map(fmtEntry),
          principalMembers,
          machineMembers,
        );
      }}
      case "petname_set": {{
        if (naming === undefined) return wasm.namingUnavailable();
        const label = naming.setPetname(action.device, action.name);
        return wasm.formatPetnameSet(action.device, label);
      }}
      case "petname_clear": {{
        if (naming === undefined) return wasm.namingUnavailable();
        return wasm.formatPetnameClear(
          action.device,
          naming.clearPetname(action.device),
        );
      }}
      case "petname_list": {{
        if (naming === undefined) return wasm.namingUnavailable();
        const namer = await resolveToolNamer(naming, ctx.agentId);
        const entries = [...naming.listPetnames().keys()].map((id) => [
          id,
          namer(id, {{ besideFullId: true }}),
        ]);
        return wasm.formatPetnameList(entries);
      }}
      case "machine_name": {{
        if (naming === undefined) return wasm.namingUnavailable();
        return wasm.formatMachineName(await naming.setMachineName(action.name));
      }}
      case "principal_name": {{
        if (naming === undefined) return wasm.namingUnavailable();
        return wasm.formatPrincipalName(await naming.setPrincipalName(action.name));
      }}
      case "dm_admit": {{
        if (!store.admitAgentForDm) return dmGrantsUnavailable();
        const principal = action.principal === true;
        const grant = await store.admitAgentForDm(
          action.target,
          dmAdmitDelegationDepth(principal),
        );
        return formatDmAdmitResult(action.target, principal, ctx.agentId, grant);
      }}
      case "dm_use_grant": {{
        if (!store.presentDmGrant) return dmGrantsUnavailable();
        const grant = parseDmUseGrant(action.grant);
        await store.presentDmGrant(action.target, grant);
        return formatDmUseGrantResult(action.target);
      }}
      case "dm_revoke": {{
        if (!store.revokeAgentDmAccess) return dmGrantsUnavailable();
        const {{ unreadable }} = await store.revokeAgentDmAccess(action.target);
        return formatDmRevokeResult(action.target, unreadable);
      }}
      case "gateway_generate_connection_code": {{
        if (!store.generateConnectionCode) return wasm.connectionCodesUnavailable();
        return tryMeshAction("generate connection code", async () => {{
          const code = await store.generateConnectionCode({{
            ...(action.ttlMs !== undefined && {{ ttlMs: action.ttlMs }}),
            ...(action.privateKey !== undefined && {{
              privateKeyArmored: action.privateKey,
            }}),
            ...(action.passphrase !== undefined && {{
              passphrase: action.passphrase,
            }}),
          }});
          const rendered = wasm.formatGenerateConnectionCodeResult(code);
          if (!rendered.ok) throw new Error(rendered.error);
          return rendered.value;
        }});
      }}
      case "gateway_redeem_connection_code": {{
        if (!store.redeemConnectionCode) return wasm.connectionCodesUnavailable();
        const candidate = {{
          code: action.code,
          expiresAt: action.expiresAt,
          deviceId: action.device,
          ...(action.signature !== undefined && {{ signature: action.signature }}),
        }};
        let publicKeyArmored = action.publicKey;
        if (
          candidate.signature !== undefined &&
          publicKeyArmored === undefined &&
          action.fingerprint !== undefined
        ) {{
          try {{
            publicKeyArmored = await deps.fetchPgpPublicKeyByFingerprint(
              action.fingerprint,
            );
          }} catch (err) {{
            return wasm.formatPgpFetchError(
              action.fingerprint,
              err instanceof Error ? err.message : String(err),
            );
          }}
        }}
        return tryMeshAction("redeem connection code", async () => {{
          const result = await store.redeemConnectionCode(candidate, {{
            ...(publicKeyArmored !== undefined && {{ publicKeyArmored }}),
            ...(action.fingerprint !== undefined && {{
              expectedFingerprint: action.fingerprint,
            }}),
          }});
          return wasm.formatRedeemConnectionCodeResult(result);
        }});
      }}
      case "query_version": {{
        if (!store.queryVersion) {{
          return handleQueryVersionOutcome(false, undefined, undefined, action.device);
        }}
        const result = await store.queryVersion(action.device);
        return "error" in result
          ? handleQueryVersionOutcome(true, undefined, result.error, action.device)
          : handleQueryVersionOutcome(true, result.version, undefined, action.device);
      }}
      default:
        return wasm.formatUnknownActionError(JSON.stringify(action) ?? "");
    }}
  }} catch (err) {{
    if (err instanceof CommsError) {{
      return wasm.formatCommsToolError(err.code, err.message);
    }}
    return wasm.formatInternalToolError(
      err instanceof Error ? err.message : String(err),
    );
  }}
}}

// ---------------------------------------------------------------------------
// Wave 5A (#512) — Sans-IO MCP JSON-RPC handler wrapper
// ---------------------------------------------------------------------------

const _mcpConstants = wasm.mcpConstants();
export const MCP_JSONRPC_VERSION = _mcpConstants.JSONRPC_VERSION;
export const MCP_LATEST_PROTOCOL_VERSION = _mcpConstants.LATEST_PROTOCOL_VERSION;
export const MCP_SUPPORTED_PROTOCOL_VERSIONS = Object.freeze([
  ..._mcpConstants.SUPPORTED_PROTOCOL_VERSIONS,
]);
export const MCP_STDIO_DEFAULT_MAX_BUFFER_BYTES =
  _mcpConstants.STDIO_DEFAULT_MAX_BUFFER_BYTES;
export const MCP_ERROR_CODES = Object.freeze({{
  ParseError: _mcpConstants.ERR_PARSE_ERROR,
  InvalidRequest: _mcpConstants.ERR_INVALID_REQUEST,
  MethodNotFound: _mcpConstants.ERR_METHOD_NOT_FOUND,
  InvalidParams: _mcpConstants.ERR_INVALID_PARAMS,
  InternalError: _mcpConstants.ERR_INTERNAL_ERROR,
}});

export function createMcpHandler(config) {{
  const tools = new Map();
  const defs = [];
  for (const tool of config.tools ?? []) {{
    tools.set(tool.name, tool.handler);
    defs.push({{
      name: tool.name,
      ...(tool.title !== undefined && {{ title: tool.title }}),
      ...(tool.description !== undefined && {{ description: tool.description }}),
      inputSchema: tool.inputSchema,
    }});
  }}
  const wasmConfig = {{
    name: config.name,
    version: config.version,
    ...(config.instructions !== undefined && {{ instructions: config.instructions }}),
    ...(config.capabilities !== undefined && {{ capabilities: config.capabilities }}),
    tools: defs,
    ...(config.maxBufferBytes !== undefined && {{
      maxBufferBytes: config.maxBufferBytes,
    }}),
  }};
  const server = new wasm.WasmMcpServer(JSON.stringify(wasmConfig));
  const abortControllers = new Map();

  function applyEffects(rawJson) {{
    const effects = JSON.parse(rawJson);
    const pending = [];
    for (const effect of effects) {{
      if (effect.kind === "sendLine") {{
        config.writeLine(effect.line);
      }} else if (effect.kind === "cancelRequest") {{
        const key = JSON.stringify(effect.requestId);
        const controller = abortControllers.get(key);
        abortControllers.delete(key);
        if (controller !== undefined) {{
          controller.abort(effect.reason);
        }}
      }} else if (effect.kind === "callTool") {{
        const key = JSON.stringify(effect.requestId);
        const controller = new AbortController();
        abortControllers.set(key, controller);
        const handler = tools.get(effect.name);
        const promise = Promise.resolve()
          .then(async () => {{
            if (handler === undefined) {{
              throw new Error(`Unknown tool: ${{effect.name}}`);
            }}
            const res = await handler(effect.arguments ?? {{}}, {{
              signal: controller.signal,
              requestId: effect.requestId,
            }});
            const replyLine = server.completeToolCall(
              key,
              JSON.stringify({{
                content: res.content,
                isError: res.isError === true,
              }}),
            );
            if (replyLine !== undefined) {{
              config.writeLine(replyLine);
            }}
          }})
          .catch((err) => {{
            const msg = err instanceof Error ? err.message : String(err);
            const replyLine = server.failToolCall(key, msg);
            if (replyLine !== undefined) {{
              config.writeLine(replyLine);
            }}
          }})
          .finally(() => {{
            if (abortControllers.get(key) === controller) {{
              abortControllers.delete(key);
            }}
          }});
        pending.push(promise);
      }}
    }}
    return pending;
  }}

  return {{
    async feedChunk(chunk) {{
      const pending = applyEffects(server.feedChunk(chunk));
      await Promise.all(pending);
    }},
    async handleLine(line) {{
      const pending = applyEffects(server.handleLine(line));
      await Promise.all(pending);
    }},
    async finishStream() {{
      const pending = applyEffects(server.finishStream());
      await Promise.all(pending);
    }},
    sendNotification(method, params) {{
      const line = server.encodeNotification(
        method,
        params === undefined ? undefined : JSON.stringify(params),
      );
      config.writeLine(line);
    }},
    sendClaudeChannelNotification(content, meta) {{
      const line = server.encodeClaudeChannelNotification(
        content,
        JSON.stringify(meta ?? {{}}),
      );
      config.writeLine(line);
    }},
    isInitialized() {{
      return server.isInitialized();
    }},
    inFlightCount() {{
      return server.inFlightCount();
    }},
  }};
}}

// ---------------------------------------------------------------------------
// Wave 5B (#513, #542) — MeshNode orchestrator, quarantine gate & transport wiring
// ---------------------------------------------------------------------------

const _meshNodeConstants = wasm.meshNodeConstants();
export const DEFAULT_COORDINATOR_PORT =
  _meshNodeConstants.DEFAULT_COORDINATOR_PORT;
export const DEVICE_ID_BYTE_LENGTH = _meshNodeConstants.DEVICE_ID_BYTE_LENGTH;
export const DEFAULT_PENDING_CONNECTION_TIMEOUT_MS =
  _meshNodeConstants.DEFAULT_PENDING_CONNECTION_TIMEOUT_MS;

export function createMeshNode(host, options) {{
  const node = new wasm.WasmMeshNode(host, options);
  return {{
    peerId: () => node.peerId(),
    setPeerId: (peerId) => {{
      node.setPeerId(peerId);
    }},
    startedAt: () => node.startedAt(),
    coordinatorPort: () => node.coordinatorPort(),
    hubUrl: () => node.hubUrl(),
    roomJoinApprovalTimeoutMs: () => node.roomJoinApprovalTimeoutMs(),
    presenceStaleAfterMs: () => node.presenceStaleAfterMs(),
    firstContactPort: () => node.firstContactPort(),
    coordinatorClaimWaitMs: () => node.coordinatorClaimWaitMs(),
    pendingConnectionTimeoutMs: () => node.pendingConnectionTimeoutMs(),
    setTransportAttached: (attached) => {{
      node.setTransportAttached(attached);
    }},
    requireTransport: () => {{
      node.requireTransport();
    }},
    setIdentityAttached: (attached, userPrincipalId, machineId) => {{
      node.setIdentityAttached(attached, userPrincipalId, machineId);
    }},
    requireIdentity: () => {{
      node.requireIdentity();
    }},
    isConnected: (isCoordinator, hasCoordinatorConnection) =>
      node.isConnected(isCoordinator, hasCoordinatorConnection),
    wantsHubSession: (visibility, hasAnyTrust) =>
      node.wantsHubSession(visibility, hasAnyTrust),
    selfAgentAdvert: (agent, groupFields) =>
      node.selfAgentAdvert(agent, groupFields),
    beginInit: () => node.beginInit(),
    buildSelfPeerInfo: (dataPort) => node.buildSelfPeerInfo(dataPort),
    beginShutdown: (hasSelfAgent) => node.beginShutdown(hasSelfAgent),
    isShutDown: () => node.isShutDown(),
  }};
}}

export function parseListenerPolicy(policy) {{
  return unwrapComms(wasm.parseListenerPolicy(policy));
}}

export function requireMeshGraph(transport) {{
  const graph = transport.meshGraph?.();
  if (graph === undefined) {{
    unwrapComms(wasm.requireMeshGraphError());
  }}
  return graph;
}}

export async function requireMeshTrace(transport, target, timeoutMs) {{
  if (transport.meshTrace === undefined) {{
    unwrapComms(wasm.requireMeshTraceError());
  }}
  return transport.meshTrace(target, timeoutMs);
}}

export function decideQuarantinedFrame(
  shutDown,
  approved,
  command,
  timeoutMs,
) {{
  return wasm.decideQuarantinedFrame(shutDown, approved, command, timeoutMs);
}}

export const transportEventTarget = wasm.transportEventTarget;

export function createTransportEvents(store) {{
  const detach = (work) => {{
    work.catch(store.reportError);
  }};
  return {{
    onMessage: (handle, msg) => {{
      detach(store.peerLifecycle.handleDataMessage(handle, msg));
    }},
    onPeerConnected: (handle, info) => {{
      detach(store.peerLifecycle.handlePeerConnected(handle, info));
    }},
    onPeerDisconnected: (handle) => {{
      store.peerLifecycle.handlePeerDisconnected(handle);
    }},
    onIntroduction: (handle, msg) => {{
      detach(store.peerLifecycle.handleIntroduction(handle, msg));
    }},
    onPeerList: (peers) => {{
      store.peerLifecycle.handlePeerList(peers);
    }},
    onPeerJoined: (peer) => {{
      store.peerLifecycle.handlePeerJoined(peer);
    }},
    onBecomeCoordinator: (peerList) => {{
      void store.peerLifecycle
        .handleBecomeCoordinator(peerList)
        .catch(store.reportError);
    }},
    onConnectionRequest: (handle, request) => {{
      store.connectionApproval.handleConnectionRequest(handle, request);
    }},
    onError: store.reportError,
    onRevocationAnnounce: (entry) => {{
      detach(store.deliveryEngine.handleRevocationAnnounce(entry));
    }},
    onCoordinatorClaim: (handle, frame) => {{
      void store.coordinatorRole
        .handleClaim(handle, frame)
        .catch(store.reportError);
    }},
    onElectionSessionEnrolled: (handle) => {{
      void store.coordinatorRole.announceTo(handle).catch(store.reportError);
    }},
    onPresenceAdvert: (handle, status) => {{
      store.deliveryEngine.handlePresenceAdvert(handle.id, status);
    }},
    onPeerUnreachable: (peer) => {{
      store.peerLifecycle.handlePeerUnreachable(peer);
    }},
    onDeviceReachable: (deviceHex) => {{
      detach(store.roomProtocol.flushPendingRoomRequests(deviceHex));
    }},
  }};
}}
"##,
        domain = js_str(DOMAIN),
        frame_verb = js_str(FRAME_VERB),
        frame_scope_kind = js_str(FRAME_SCOPE_KIND),
        coord_host = js_str(COORDINATOR_HOST),
        default_hub = js_str(DEFAULT_HUB_URL),
        hub_env = js_str(HUB_URL_ENV_VAR),
        presence_key = js_str(PRESENCE_GOSSIP_KEY),
        hosted_key = js_str(HOSTED_ROOMS_GOSSIP_KEY),
        agent_self_key = js_str(AGENT_SELF_GOSSIP_KEY),
        room_state_key = js_str(ROOM_STATE_EXT_KEY),
        inviter_agent_key = js_str(INVITER_AGENT_EXT_KEY),
        web_host_env = js_str(WEB_HOST_ENV),
        loopback_host = js_str(LOOPBACK_HOST),
        cookie_prefix = js_str(ACCESS_COOKIE_PREFIX),
        query_param = js_str(ACCESS_QUERY_PARAM),
        hosted_origin = js_str(HOSTED_DASHBOARD_ORIGIN),
        data_dir_env_var = js_str(DATA_DIR_ENV_VAR),
        write_lock_timeout = js_str(WRITE_LOCK_TIMEOUT),
        identity_record_unusable = js_str(IDENTITY_RECORD_UNUSABLE),
        account_bundle_prefix = js_str(ACCOUNT_BUNDLE_PREFIX),
        max_message_bytes = MAX_MESSAGE_BYTES,
        message_too_large = js_str(CODE_MESSAGE_TOO_LARGE),
        default_mesh_coordinator_port = DEFAULT_MESH_COORDINATOR_PORT,
    )
}

fn core_dts() -> String {
    r#"import type {
  AgentIdentity,
  AgentStatus,
  CommsAction,
  ConnectionCode,
  DeliveryEvent,
  DmMessage,
  MeshMessage,
  MeshStatePatch,
  MeshVisibility,
  MessageDelivery,
  NetworkInterface,
  PeerInfo,
  Room,
  RoomMessage,
  RoomType,
  SerialisedState,
  StandardSchemaV1,
  StreamingBehavior,
  TransientSendFailure,
  Visibility,
} from "./schemas.js";

export declare const MAX_DISPLAY_NAME_LENGTH: number;
export declare const SHORT_ID_LENGTH: number;

export declare const DOMAIN: string;
export declare const FRAME_VERB: string;
export declare const FRAME_SCOPE_KIND: string;
export declare const FRAME_SCOPE: { readonly kind: string };
export declare const PROTOCOL_VERSION: number;

export declare const ROOM_TOKEN_LIFETIME_MS: number;
export declare const DM_SEND_GRANT_LIFETIME_MS: number;
export declare const MAX_QUEUED_DELIVERIES_PER_AGENT: number;
export declare const MAX_PENDING_ROOM_REQUESTS_PER_MEMBER: number;
export declare const PENDING_ROOM_REQUEST_TTL_MS: number;
export declare const COORDINATOR_HOST: string;
export declare const DEFAULT_HUB_URL: string;
export declare const HUB_URL_ENV_VAR: string;

export declare const ROOM_REQUEST_TIMEOUT_MS: number;
export declare const ROOM_JOIN_APPROVAL_TIMEOUT_MS: number;
export declare const APPROVAL_RESPONSE_GRACE_MS: number;

export declare const PRESENCE_READVERTISE_INTERVAL_MS: number;
export declare const DEFAULT_PRESENCE_STALE_AFTER_MS: number;
export declare const PRESENCE_GOSSIP_KEY: string;
export declare const HOSTED_ROOMS_GOSSIP_KEY: string;
export declare const AGENT_SELF_GOSSIP_KEY: string;

export declare const ROOM_STATE_EXT_KEY: string;
export declare const INVITER_AGENT_EXT_KEY: string;

export declare const BECOME_COORDINATOR_BIND_RETRIES: number;
export declare const BECOME_COORDINATOR_BIND_RETRY_DELAY_MS: number;

export declare const WEB_HOST_ENV: string;
export declare const LOOPBACK_HOST: string;
export declare const ACCESS_COOKIE_PREFIX: string;
export declare const ACCESS_QUERY_PARAM: string;
export declare const HOSTED_DASHBOARD_ORIGIN: string;

export declare const PROJECT_ROOM_PREFIX: string;

export declare class CommsError extends Error {
  readonly code: string;
  constructor(message: string, code: string);
}

export declare class InvalidToolParamsError extends Error {
  readonly issues: ReadonlyArray<StandardSchemaV1.Issue>;
  constructor(issues: ReadonlyArray<StandardSchemaV1.Issue>, message?: string);
}

export declare function compareCodeUnits(a: string, b: string): number;
export declare function compareDisplayNames(a: string, b: string): number;

export declare function parseDisplayName(raw: unknown): string | undefined;
export declare function requireDisplayName(raw: string, what: string): string;
export declare function requireAgentName(raw: string): string;
export declare function shortId(id: string): string;
export declare function formatNames(parts: {
  readonly petname?: string | undefined;
  readonly selfName?: string | undefined;
}): string;
export declare function formatDisplayName(parts: {
  readonly id: string;
  readonly petname?: string | undefined;
  readonly selfName?: string | undefined;
}): string;

export declare function isIsoTimestamp(text: string): boolean;
export declare function parseIsoTimestampMs(text: string): number | undefined;

export declare function isDeviceId(text: string): boolean;
export declare function isLocalRoomName(name: string): boolean;
export declare function ownerNamedRoomPath(owner: string, localName: string): string;
export declare function dmRoomPath(a: string, b: string): string;
export declare function parseRoomPath(
  path: string,
):
  | { readonly kind: "owner-named"; readonly owner: string; readonly localName: string }
  | { readonly kind: "dm"; readonly participants: readonly [string, string] };
export declare function slugRoomName(name: string): string;
export declare function resolveRoomId(
  rooms: ReadonlyArray<{ readonly id: string; readonly name: string }>,
  nameOrId: string,
): string;
export declare function isHostedRoomAdvert(value: unknown): boolean;

export declare function buildCommand(payload: MeshMessage): Record<string, unknown>;
export declare function encodeMessage(msg: MeshMessage): string;
export declare function isMeshMessage(value: unknown): value is MeshMessage;
export declare function extractMessage(command: unknown): MeshMessage | undefined;
export declare function normaliseWireState(value: unknown): SerialisedState;
export declare function resolveHubUrl(raw?: string | undefined): string;
export declare function mergeMessageHistories<
  T extends { readonly id: string; readonly readBy: readonly string[] },
>(local: readonly T[], remote: readonly T[]): T[];

export declare function buildAction(params: unknown): CommsAction;
export declare function extractStreamingBehavior(event: DeliveryEvent): StreamingBehavior | undefined;
export declare function formatDeliveryEvent(event: DeliveryEvent): string;
export declare function isActionableEvent(event: DeliveryEvent): boolean;

export declare function transientOutcomeCode(code: string): TransientSendFailure | undefined;
export declare function classifyManageOutcome(
  result: string,
  code?: string | undefined,
  message?: string | undefined,
):
  | { readonly kind: "delivered" }
  | { readonly kind: "undelivered"; readonly reason: TransientSendFailure }
  | { readonly kind: "refused"; readonly code: string; readonly message?: string | undefined };
export declare function describeRefusal(code: string, message?: string | undefined): string;
export declare function describeDeliveryFor(
  target: string,
  outcome:
    | { readonly kind: "delivered" }
    | { readonly kind: "undelivered"; readonly reason: TransientSendFailure }
    | { readonly kind: "refused"; readonly code: string; readonly message?: string | undefined },
): string;

export declare function resolveDefaultCommand(
  args: ReadonlyArray<string>,
  stdinIsTerminal: boolean,
): string[];
export declare function isClaudeCodeComm(comm: string): boolean;
export declare function resolveDelegationsRemaining(
  policy: {
    readonly nonDelegable?: ReadonlyArray<string> | undefined;
    readonly perAgentOverrides?: Readonly<Record<string, ReadonlyArray<string>>> | undefined;
  },
  capability: string,
  bearer: string,
  requested?: number | undefined,
): number | undefined;
export declare function manageRequestTimeoutMs(
  paramsVerb: string | undefined,
  approvalWindowMs: number,
): number;
export declare function selectRelay(input: unknown): {
  readonly url: string;
  readonly tier: "machine" | "lan" | "trusted" | "public";
  readonly deviceHex?: string | undefined;
};
export interface HostedRoomAdvert {
  path: string;
  name: string;
  type: "public" | "private";
  description: string;
}
export type HostedRoomSummary = Pick<HostedRoomAdvert, "path" | "name" | "type">;
export declare function hostedRoomAdverts(
  rooms: ReadonlyArray<Room>,
  owner: string,
): HostedRoomAdvert[];
export declare function summariseHostedRooms(
  adverts: ReadonlyArray<HostedRoomAdvert>,
): HostedRoomSummary[];
export declare function summariseAgentSelfAdvert(
  advert: unknown,
): Record<string, unknown> | undefined;
export declare function roomStateExtension(
  room: { readonly name: string; readonly description: string; readonly type: RoomType } | null | undefined,
): { "room-state"?: { name: string; description: string; type: RoomType } };
export declare function parseRoomStateExtension(
  value: unknown,
): { readonly name: string; readonly description: string; readonly type: RoomType } | undefined;
export declare function inviterAgentExtension(inviter: {
  readonly name: string;
  readonly cwd: string;
}): { "inviter-agent": { name: string; cwd: string } };
export declare function parseInviterAgentExtension(
  value: unknown,
): { readonly name: string; readonly cwd: string } | undefined;

export declare function describeMeshError(
  cause: unknown,
): { readonly key: string; readonly message: string } | undefined;
export declare function formatMeshError(message: string): string;
export declare function isAddrInUse(
  errnoCode: string | undefined,
  message: string,
): boolean;
export declare function isConnectionRefused(
  errnoCode: string | undefined,
  message: string,
): boolean;
export declare function agentTable(
  rows: ReadonlyArray<{
    readonly id: string;
    readonly name: string;
    readonly harness: string;
    readonly status: string;
    readonly visibility: string;
    readonly cwd: string;
  }>,
): { readonly header: string; readonly lines: string[] };
export declare function groupAgentsByMachine(
  agents: ReadonlyArray<string>,
  machines: ReadonlyMap<string, string> | Readonly<Record<string, string>> | ReadonlyArray<readonly [string, string]> | null | undefined,
  ownMachine: string | null | undefined,
  namer?: (id: string) => string,
): Array<{ readonly heading?: string | undefined; readonly agents: string[] }>;
export declare function formatSelfVersionLines(versions: {
  readonly agentComms?: string | undefined;
  readonly wireMeshCore?: string | undefined;
  readonly ccPeer?: string | undefined;
}): string[];
export declare function formatListedAgentVersions(versions: {
  readonly agentComms?: string | undefined;
  readonly wireMeshCore?: string | undefined;
  readonly ccPeer?: string | undefined;
}): string;
export declare function handleQueryVersionOutcome(
  hasQueryFn: boolean,
  version: string | undefined,
  errorMsg: string | undefined,
  device: string,
): { readonly content: string; readonly isError: boolean };

export declare function accessCookieName(port: number): string;
export declare function isHostedDashboardOrigin(origin: string): boolean;
export declare function canonicalAddress(address: string): string;
export declare function isLoopbackAddress(address: string): boolean;
export declare function isWildcardHost(host: string): boolean;
export declare function urlHost(address: string): string;
export declare function localWebUrl(bindHost: string, port: number): string;
export declare function resolveWebBindHost(
  explicit?: string | undefined,
  env?: Readonly<Record<string, string | undefined>> | undefined,
): string;
export declare function requiresAccessToken(bindHost: string): boolean;
export declare function wildcardAfterResolve(bindHost: string): {
  readonly wildcard: boolean;
  readonly requiresAccessToken: boolean;
};
export declare function tokensMatch(provided: string, expected: string): boolean;
export declare function isOwnClient(
  remoteAddress: string,
  localClientAddresses: ReadonlyArray<string>,
): boolean;
export declare function accessUrls(
  cfg: {
    readonly bindHost: string;
    readonly port: number;
    readonly token?: string | undefined;
    readonly localClientAddresses?: ReadonlyArray<string> | undefined;
  },
  interfaces: ReadonlyArray<NetworkInterface>,
): string[];
export declare function authorise(
  cfg: {
    readonly bindHost: string;
    readonly port: number;
    readonly token?: string | undefined;
    readonly acceptedTicket?: string | undefined;
    readonly acceptedSession?: string | undefined;
    readonly localClientAddresses?: ReadonlyArray<string> | undefined;
  },
  req: {
    readonly method?: string | undefined;
    readonly url?: string | undefined;
    readonly headers?: Readonly<Record<string, string | ReadonlyArray<string> | undefined>> | undefined;
    readonly remoteAddress?: string | undefined;
  },
):
  | { readonly kind: "allow" }
  | { readonly kind: "exchange"; readonly status: number; readonly location: string; readonly cookie: string }
  | { readonly kind: "deny"; readonly status: number; readonly message: string };

export declare function hasConnectedBefore(flag: string | null | undefined): boolean;
export declare function isServedByBridge(loc: { readonly host: string; readonly protocol: string }): boolean;
export declare function shouldAutoConnect(
  loc: { readonly host: string; readonly protocol: string },
  connectedFlag: string | null | undefined,
): boolean;
export type DashboardAction =
  | { action: "send"; target: string; content: string }
  | { action: "dm"; target: string; content: string }
  | { action: "join_room"; room: string }
  | { action: "leave_room"; room: string }
  | {
      action: "create_room";
      name: string;
      type: RoomType;
      description?: string;
    }
  | { action: "list_rooms" }
  | { action: "list_agents" }
  | { action: "destroy_room"; room: string }
  | { action: "rename_agent"; agent: string; name: string };
export declare function parseInput(
  raw: string,
  currentRoom: string | null | undefined,
  dmTarget: string | null | undefined,
):
  | { kind: "action"; action: DashboardAction }
  | { kind: "local"; result: { type: "help" | "unknown" | "error"; text: string } }
  | { kind: "ignored" };
export declare function routeParsedInput(
  raw: string,
  currentRoom: string | null | undefined,
  dmTarget: string | null | undefined,
): { readonly kind: "join_room"; readonly room: string } | { readonly kind: "leave_room" } | null;
export declare function routeActionOnly(
  action: unknown,
): { readonly kind: "join_room"; readonly room: string } | { readonly kind: "leave_room" } | null;
export declare function formatTime(timestamp: string): string;
export type DashboardDisplayMessage =
  | { type: "chat"; sender: string; content: string; timestamp: string }
  | { type: "dm"; sender: string; content: string; timestamp: string }
  | { type: "system"; text: string }
  | { type: "status"; text: string };
export declare function roomMessageToDisplay(msg: RoomMessage): DashboardDisplayMessage;
export declare function deliveryEventToMessage(
  event: DeliveryEvent,
  currentRoom: string | null | undefined,
): DashboardDisplayMessage | undefined;
export interface DashboardDirectoryNode {
  type: "directory";
  name: string;
  path: string;
  roomId?: string;
  children: DashboardTreeNode[];
}
export interface DashboardAgentNode {
  type: "agent";
  name: string;
  agentId: string;
  status: AgentStatus;
  cwd: string;
}
export type DashboardTreeNode = DashboardDirectoryNode | DashboardAgentNode;
export interface DashboardRoom {
  id: string;
  name: string;
  type: RoomType;
  owner: string;
  createdAt: string;
  description: string;
  members: string[];
  invited: string[];
}
export declare function buildProjectTree(
  agents: ReadonlyArray<{
    readonly id: string;
    readonly name?: string;
    readonly status?: string;
    readonly cwd: string;
  }>,
  rooms: ReadonlyArray<{
    readonly id: string;
    readonly name: string;
    readonly type: RoomType;
    readonly owner: string;
    readonly createdAt: string;
    readonly description: string;
    readonly members?: ReadonlyArray<string>;
    readonly invited?: ReadonlyArray<string>;
  }>,
): { roots: DashboardTreeNode[]; manualRooms: DashboardRoom[] };
export declare function parseDeepLink(search: string):
  | { readonly kind: "room"; readonly roomId: string }
  | { readonly kind: "dm"; readonly agentId: string }
  | { readonly kind: "cwd"; readonly path: string }
  | undefined;
export declare function resolveParsedDeepLink(
  search: string,
  rooms: ReadonlyArray<unknown>,
): { readonly kind: "room" | "dm"; readonly targetId: string } | undefined;
export declare function syncUrl(state: {
  readonly currentRoom?: string | null | undefined;
  readonly dmTarget?: string | null | undefined;
}): string;

export interface HostStat {
  readonly ino: number;
  readonly mtimeMs: number;
  readonly size: number;
  readonly isDir: boolean;
}

export interface HostAdapter {
  readonly pathStyle: () => "posix" | "windows";
  readonly homeDir: () => string;
  readonly envVar: (name: string) => string | undefined;
  readonly hostname: () => string;
  readonly pid: () => number;
  readonly isPidAlive: (pid: number) => boolean;
  readonly processStartMarker: (pid: number) => string | undefined;
  readonly nowMs: () => number;
  readonly fillRandom: (dest: Uint8Array) => void;
  readonly sleepMs: (ms: number) => void;
  readonly logStderr: (message: string) => void;
  readonly writeStderr?: ((chunk: string) => void) | undefined;
  readonly exists: (path: string) => boolean;
  readonly readText: (path: string) => string;
  readonly readDir: (dir: string) => string[];
  readonly writeText: (path: string, content: string, mode: number | undefined) => void;
  readonly rename: (from: string, to: string) => void;
  readonly link: (src: string, dst: string) => void;
  readonly unlink: (path: string) => void;
  readonly rmForce: (path: string) => void;
  readonly rmRecursive: (path: string) => void;
  readonly mkdirP: (dir: string, mode: number | undefined) => void;
  readonly stat: (path: string) => HostStat;
}

export declare const DATA_DIR_ENV_VAR: "AGENT_COMMS_DATA_DIR";
export interface CoreDataDirectoryLocation {
  dataDir?: string;
}
export declare function resolveDataDir(
  host: HostAdapter,
  options?: Readonly<{
    dir?: string | undefined;
    env?: Readonly<Record<string, string | undefined>>;
  }>,
): string;

export declare function writeFileAtomic(
  host: HostAdapter,
  filePath: string,
  content: string,
  mode: number,
): void;
export declare function createFileExclusive(
  host: HostAdapter,
  filePath: string,
  content: string,
  mode: number,
): boolean;

export declare const WRITE_LOCK_WAIT_MS: number;
export declare const WRITE_LOCK_TIMEOUT: "WRITE_LOCK_TIMEOUT";
export declare class WriteLockTimeoutError extends CommsError {
  readonly file: string;
  constructor(file: string);
}
export declare function isPidAlive(host: HostAdapter, pid: number): boolean;
export declare function liveLockHolder(host: HostAdapter, lockFile: string): number | undefined;
export declare function tryAcquireLock(
  host: HostAdapter,
  lockFile: string,
): { acquired: true } | { acquired: false; heldBy: number | undefined };
export declare function releaseLockFile(host: HostAdapter, lockFile: string): void;
export declare function writeLockFor(file: string): string;
export declare function sleepSync(host: HostAdapter, ms: number): void;
export declare function withWriteLock<T>(host: HostAdapter, file: string, action: () => T): T;
export declare function withWriteLockAsync<T>(
  host: HostAdapter,
  file: string,
  action: () => T,
): Promise<T>;
export declare function claimLedgerLock(host: HostAdapter, lockFile: string): Promise<void>;

export declare const CERTIFICATE_VALIDITY_MS: number;
export interface CorePeerIdentity {
  privateKey: string;
  certificate: string;
  fingerprint: string;
  deviceId: Uint8Array<ArrayBuffer>;
}
export declare function generateIdentity(host: HostAdapter): CorePeerIdentity;
export declare function certifyKeyPair(
  host: HostAdapter,
  privateKeyPem: string,
): CorePeerIdentity;
export declare function getCertificateFingerprint(certificate: string): string;
export declare function fingerprintDer(der: Uint8Array): string;
export declare function rawPublicKeyFromPrivateKey(privateKeyPem: string): Uint8Array<ArrayBuffer>;
export declare function pkcs8DerFromPrivateKey(privateKeyPem: string): Uint8Array<ArrayBuffer>;
export declare function deriveDeviceId(privateKeyPem: string): Uint8Array<ArrayBuffer>;

export declare const IDENTITY_RECORD_UNUSABLE: "IDENTITY_RECORD_UNUSABLE";
export interface CoreStoredIssuerKey {
  privateKey: string;
  certificate: string;
  expiresAt: string;
}
export declare class UnusableIdentityRecordError extends CommsError {
  readonly file: string;
  readonly reason: string;
  constructor(file: string, reason: string);
}
export declare function isStoredIssuerKey(value: unknown): value is CoreStoredIssuerKey;
export declare function readIssuerRecord<T>(
  host: HostAdapter,
  file: string,
  guard: (value: unknown) => value is T,
): T | undefined;
export declare function writeIssuerRecord(
  host: HostAdapter,
  file: string,
  record: Readonly<CoreStoredIssuerKey>,
): void;
export declare function issuerPeerIdentity(stored: Readonly<CoreStoredIssuerKey>): CorePeerIdentity;
export declare function issuerKeyRecord(
  host: HostAdapter,
  identity: Readonly<{ privateKey: string; certificate: string }>,
): CoreStoredIssuerKey;
export declare function loadOrCreateIssuerIdentity(
  host: HostAdapter,
  file: string,
  guard: (value: unknown) => value is CoreStoredIssuerKey,
): CorePeerIdentity;

export interface CoreIdentitySlot extends CoreDataDirectoryLocation {
  harness: string;
  cwd: string;
  dir?: string;
}
export type CoreSerializedCapabilityToken = [
  string,
  { "1"?: number; "4"?: string; [key: string]: unknown },
  string | null,
  string,
];
export type CoreCapabilityToken = [
  Uint8Array<ArrayBuffer>,
  { "1"?: number; "4"?: Uint8Array<ArrayBuffer>; [key: string]: unknown },
  Uint8Array<ArrayBuffer> | null,
  Uint8Array<ArrayBuffer>,
];
export type CoreCapabilityTokenInput = [
  Uint8Array,
  { "1"?: number | undefined; "4"?: Uint8Array | undefined; [key: string]: unknown },
  Uint8Array | null,
  Uint8Array,
];
export declare function isSerializedCapabilityToken(
  value: unknown,
): value is CoreSerializedCapabilityToken;
export declare function serializeToken(token: CoreCapabilityTokenInput): CoreSerializedCapabilityToken;
export declare function deserializeToken(
  serialized: CoreSerializedCapabilityToken,
): CoreCapabilityToken;
export declare function oplogDirFor(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): string;
export declare function loadOrCreateIdentity(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): CorePeerIdentity;
export declare function probeSlotOwner(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): number | undefined;
export declare function loadIdentityForFront(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): CorePeerIdentity;
export declare function releaseIdentityLock(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): void;
export declare function loadRoomTokens(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): Record<string, CoreCapabilityToken>;
export declare function saveRoomToken(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  roomPath: string,
  token: CoreCapabilityTokenInput,
): Promise<void>;
export declare function deleteRoomToken(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  roomPath: string,
): Promise<void>;
export declare function loadGroupTokens(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): Record<string, CoreCapabilityToken>;
export declare function saveGroupToken(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  groupPath: string,
  token: CoreCapabilityTokenInput,
): Promise<void>;
export declare function deleteGroupToken(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  groupPath: string,
): Promise<void>;
export declare function loadIssuedRoomGrant(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  roomPath: string,
  memberDeviceHex: string,
): Uint8Array<ArrayBuffer> | undefined;
export declare function saveIssuedRoomGrant(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  roomPath: string,
  memberDeviceHex: string,
  tokenId: Uint8Array,
): Promise<void>;
export declare function deleteIssuedRoomGrant(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  roomPath: string,
  memberDeviceHex: string,
): Promise<void>;
export interface CoreLoadedGatewayTrust {
  devices: string[];
  principals: string[];
  machines: string[];
}
export declare function loadGatewayTrust(
  host: HostAdapter,
  location: Readonly<Pick<CoreIdentitySlot, "dir" | "dataDir">>,
): CoreLoadedGatewayTrust;
export declare function saveGatewayTrust(
  host: HostAdapter,
  location: Readonly<Pick<CoreIdentitySlot, "dir" | "dataDir">>,
  trust: Readonly<CoreLoadedGatewayTrust>,
): void;
export declare function gatewayTrustStamp(
  host: HostAdapter,
  location: Readonly<Pick<CoreIdentitySlot, "dir" | "dataDir">>,
): string;
export interface CoreStoredConnectionCode {
  expiresAt: string;
  deviceId: string;
  signature?: string;
}
export interface CoreConnectionCodeLedgerData {
  issued: Record<string, CoreStoredConnectionCode>;
  redeemed: Record<string, string>;
}
export declare function loadConnectionCodeLedger(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
): CoreConnectionCodeLedgerData;
export declare function saveConnectionCodeLedger(
  host: HostAdapter,
  slot: Readonly<CoreIdentitySlot>,
  ledger: Readonly<CoreConnectionCodeLedgerData>,
): void;

export interface CoreUserIdentityOptions {
  dir?: string;
}
export interface CoreLegacyIssuedGrant {
  kind: "device" | "dm";
  subject: string;
  tokenId: Uint8Array<ArrayBuffer>;
}
export interface CoreAccountContents {
  privateKey: string;
  displayName?: string;
}
export declare function userIdentityDir(
  host: HostAdapter,
  options?: Readonly<CoreUserIdentityOptions>,
): string;
export declare function loadOrCreateUserIdentity(
  host: HostAdapter,
  options?: Readonly<CoreUserIdentityOptions>,
): CorePeerIdentity;
export declare function loadOrCreateLedgerWriterNonce(
  host: HostAdapter,
  options: Readonly<CoreUserIdentityOptions> | undefined,
  generate: () => Uint8Array,
): Promise<Uint8Array<ArrayBuffer>>;
export declare function readLegacyIssuedGrants(
  host: HostAdapter,
  options: Readonly<CoreUserIdentityOptions> | undefined,
): CoreLegacyIssuedGrant[];
export declare function clearLegacyIssuedGrants(
  host: HostAdapter,
  options: Readonly<CoreUserIdentityOptions> | undefined,
  migrated: readonly Readonly<{
    kind: "device" | "dm";
    subject: string;
    tokenId: Uint8Array;
  }>[],
): Promise<void>;
export declare function loadUserDisplayName(
  host: HostAdapter,
  options?: Readonly<CoreUserIdentityOptions>,
): string | undefined;
export declare function saveUserDisplayName(
  host: HostAdapter,
  options: Readonly<CoreUserIdentityOptions> | undefined,
  displayName: string | undefined,
): Promise<void>;
export declare function readAccountContents(
  host: HostAdapter,
  options: Readonly<CoreUserIdentityOptions> | undefined,
): CoreAccountContents;
export declare function replacedUserIdentityFile(
  host: HostAdapter,
  options: Readonly<CoreUserIdentityOptions> | undefined,
  replaced: Readonly<{ deviceId: Uint8Array }>,
): string;
export declare function importAccountKey(
  host: HostAdapter,
  options: Readonly<CoreUserIdentityOptions> | undefined,
  contents: Readonly<CoreAccountContents>,
): Promise<{ identity: CorePeerIdentity; replacedFile?: string }>;

export interface CoreMachineIdentityOptions {
  dir?: string;
}
export declare function machineIdentityFile(
  host: HostAdapter,
  options?: Readonly<CoreMachineIdentityOptions>,
): string;
export declare function loadOrCreateMachineIdentity(
  host: HostAdapter,
  options?: Readonly<CoreMachineIdentityOptions>,
): CorePeerIdentity;
export declare function loadMachineDisplayName(
  host: HostAdapter,
  options?: Readonly<CoreMachineIdentityOptions>,
): string | undefined;
export declare function saveMachineDisplayName(
  host: HostAdapter,
  options: Readonly<CoreMachineIdentityOptions> | undefined,
  displayName: string | undefined,
): Promise<void>;

export interface CorePetnamesLocation extends CoreDataDirectoryLocation {
  dir?: string | undefined;
}
export interface CorePetnamesStore {
  list: () => Map<string, string>;
  set: (deviceHex: string, name: string) => string;
  clear: (deviceHex: string) => boolean;
}
export declare function createPetnames(
  host: HostAdapter,
  location?: Readonly<CorePetnamesLocation>,
): CorePetnamesStore;

export declare const ACCOUNT_BUNDLE_PREFIX: string;
export declare const MIN_ACCOUNT_PASSPHRASE_LENGTH: number;
export interface CoreAccountInviteSecret {
  code: string;
  expiresAt: string;
  deviceId: string;
}
export declare function sealAccountBundle(
  host: HostAdapter,
  contents: Readonly<CoreAccountContents>,
  passphrase: string,
): string;
export declare function openAccountBundle(
  bundle: string,
  passphrase: string,
): CoreAccountContents;
export declare function sealAccountKeyForInvite(
  host: HostAdapter,
  contents: Readonly<CoreAccountContents>,
  invite: Readonly<CoreAccountInviteSecret>,
): string;
export declare function openAccountKeyFromInvite(
  sealed: string,
  invite: Readonly<CoreAccountInviteSecret>,
): CoreAccountContents;

export type CoreFetchLike = (url: string) => Promise<Response>;
export declare function fetchPgpPublicKeyByFingerprint(
  fingerprint: string,
  fetchImpl?: CoreFetchLike,
): Promise<string>;

export declare const TRUST_FILE_RECHECK_INTERVAL_MS: number;
export type CoreGroupKind = "principal" | "machine";
export interface CoreVoucher {
  kind: CoreGroupKind;
  issuer: string;
}
export interface CoreVerifiedMember extends CoreVoucher {
  device: string;
}
export interface CoreGatewayTrustBackend {
  readonly stamp: () => string;
  readonly load: () => CoreLoadedGatewayTrust;
  readonly save: (trust: Readonly<CoreLoadedGatewayTrust>) => void;
}
export interface CoreGatewayTrustOptions {
  host?: HostAdapter | undefined;
  location?: Readonly<Pick<CoreIdentitySlot, "dir" | "dataDir">> | undefined;
  clock?: { readonly now: () => number } | undefined;
  backend?: CoreGatewayTrustBackend | undefined;
}
export declare class GatewayTrust {
  constructor(options?: Readonly<CoreGatewayTrustOptions>);
  add(deviceHex: string): void;
  remove(deviceHex: string): void;
  list(): string[];
  isTrusted(deviceHex: string): boolean;
  isReachable(deviceHex: string): boolean;
  isVouchedBy(deviceHex: string, kind: CoreGroupKind): boolean;
  noteVerifiedMember(
    deviceHex: string,
    voucher: Readonly<CoreVoucher>,
    expiresAt: number,
  ): void;
  listVerifiedMembers(): CoreVerifiedMember[];
  addPrincipal(deviceHex: string): void;
  removePrincipal(deviceHex: string): void;
  listPrincipals(): string[];
  isTrustedPrincipal(deviceHex: string): boolean;
  addMachine(deviceHex: string): void;
  removeMachine(deviceHex: string): void;
  listMachines(): string[];
  isTrustedFor(bearerHex: string, rootIssuerHex: string): boolean;
  hasAny(): boolean;
}

export declare const DEFAULT_CONNECTION_CODE_TTL_MS: number;
export type CoreConnectionCodeInvalidReason =
  | "expired"
  | "already_redeemed"
  | "invalid_expiry"
  | "signature_required"
  | "signature_missing"
  | "signature_invalid"
  | "fingerprint_mismatch";
export declare class ConnectionCodeError extends Error {
  readonly reason: CoreConnectionCodeInvalidReason;
  constructor(reason: CoreConnectionCodeInvalidReason, message: string);
}
export interface CoreOpenPgpVerifyResult {
  valid: boolean;
  fingerprint?: string | undefined;
}
export interface CoreOpenPgpSigner {
  readonly signDetached: (
    message: string,
    privateKeyArmored: string,
    passphrase?: string,
  ) => Promise<string>;
  readonly verifyDetached: (
    message: string,
    signatureArmored: string,
    publicKeyArmored: string,
  ) => Promise<CoreOpenPgpVerifyResult>;
}
export interface CoreGenerateConnectionCodeOptions {
  ttlMs?: number;
  privateKeyArmored?: string;
  passphrase?: string;
  now?: number;
}
export interface CoreRedeemConnectionCodeOptions {
  publicKeyArmored?: string;
  expectedFingerprint?: string;
  now?: number;
}
export interface CoreRedeemConnectionCodeResult {
  deviceId: string;
  fingerprint?: string;
}
export declare class ConnectionCodeLedger {
  constructor(
    host: HostAdapter,
    slot?: Readonly<CoreIdentitySlot>,
    signer?: CoreOpenPgpSigner,
  );
  generate(
    deviceId: string,
    options?: Readonly<CoreGenerateConnectionCodeOptions>,
  ): Promise<ConnectionCode>;
  redeem(
    candidate: Readonly<ConnectionCode>,
    options?: Readonly<CoreRedeemConnectionCodeOptions>,
  ): Promise<CoreRedeemConnectionCodeResult>;
}

export interface CoreSendRoomMessageOptions {
  replyTo?: string | undefined;
  streamingBehavior?: StreamingBehavior | undefined;
  durable?: boolean | undefined;
}
export interface CoreMemberDelivery {
  member: string;
  delivery: MessageDelivery;
}
export interface CoreSentRoomMessage {
  message: RoomMessage;
  deliveries: CoreMemberDelivery[];
}
export interface CoreSentDm {
  message: DmMessage;
  delivery: MessageDelivery;
}
export declare class FileStore {
  readonly root: string;
  constructor(root?: string, host?: HostAdapter);
  agentPath(id: string): string;
  roomPath(id: string): string;
  roomMessagesDir(id: string): string;
  dmDir(a: string, b: string): string;
  deliveryDir(id: string): string;
  identityPath(harness: string, cwd: string): string;
  readIdentity(harness: string, cwd: string): Promise<{ id: string } | undefined>;
  writeIdentity(harness: string, cwd: string, id: string): Promise<void>;
  registerAgent(
    opts: Readonly<{
      name: string;
      harness: string;
      cwd: string;
      pid: number;
      visibility: Visibility;
      tags: string[];
    }>,
  ): Promise<AgentIdentity>;
  getAgent(id: string): Promise<AgentIdentity | undefined>;
  updateAgent(
    id: string,
    patch: Partial<
      Pick<AgentIdentity, "name" | "visibility" | "status" | "tags" | "pid">
    >,
  ): Promise<AgentIdentity>;
  listAgents(requesterId: string): Promise<AgentIdentity[]>;
  setAgentOffline(id: string): Promise<void>;
  createRoom(
    opts: Readonly<{
      name: string;
      type: RoomType;
      owner: string;
      description: string;
    }>,
  ): Promise<Room>;
  getRoom(id: string): Promise<Room | undefined>;
  listRooms(requesterId: string): Promise<Room[]>;
  joinRoom(roomId: string, agentId: string): Promise<Room>;
  leaveRoom(roomId: string, agentId: string): Promise<void>;
  inviteToRoom(roomId: string, targetId: string, inviterId: string): Promise<void>;
  declineInvite(roomId: string, agentId: string, reason: string): Promise<void>;
  kickFromRoom(roomId: string, targetId: string, kickerId: string): Promise<void>;
  destroyRoom(roomId: string, agentId: string): Promise<void>;
  sendRoomMessage(
    roomId: string,
    from: string,
    content: string,
    options?: CoreSendRoomMessageOptions,
  ): Promise<CoreSentRoomMessage>;
  readRoomMessages(roomId: string, since?: string): Promise<RoomMessage[]>;
  sendDm(
    from: string,
    to: string,
    content: string,
    streamingBehavior?: StreamingBehavior,
  ): Promise<CoreSentDm>;
  deliver(agentId: string, event: DeliveryEvent): Promise<void>;
  drainDelivery(agentId: string): Promise<DeliveryEvent[]>;
  init(): Promise<void>;
}

export declare const ROOM_MEMBER_CAPABILITY: string;
export declare const DM_SEND_CAPABILITY: string;
export declare const DM_SEND_SCOPE_KIND: string;
export declare const DEVICE_MEMBER_CAPABILITY: string;
export declare const MAX_MEMBERSHIP_PROOF_LENGTH: number;
export declare const MEMBERSHIP_PROOF_LIFETIME_MS: number;
export declare const PROOF_REFRESH_INTERVAL_MS: number;
export declare const MAX_NAME_CLAIM_LENGTH: number;
export declare const VERDICT_CACHE_LIMIT: number;

export interface CoreIdentityKey {
  alg: number;
  "public-key": Uint8Array<ArrayBuffer>;
}

export interface CoreIdentityKeyInput {
  alg: number;
  "public-key": Uint8Array;
}

export interface CoreCapabilityScope {
  kind: string;
  path?: string | undefined;
}

export interface CoreTokenClaims {
  "token-id": Uint8Array<ArrayBuffer>;
  issuer: Uint8Array<ArrayBuffer>;
  "issuer-key": CoreIdentityKey;
  bearer: Uint8Array<ArrayBuffer>;
  capability: string;
  scope: CoreCapabilityScope;
  expires: number;
  "not-before"?: number | undefined;
  parent?: Uint8Array<ArrayBuffer> | undefined;
  "authorised-by"?: Uint8Array<ArrayBuffer> | undefined;
  "delegations-remaining"?: number | undefined;
  "valid-until"?: number | undefined;
  conditions?: Uint8Array<ArrayBuffer> | undefined;
  "grants-capability"?: string | undefined;
  "requests-capability"?: string | undefined;
  [key: string]: unknown;
}

export interface CoreRevocationClaimsInput {
  "token-id": Uint8Array;
  issuer: Uint8Array;
  "issuer-key": CoreIdentityKeyInput;
  "revoked-at": number;
  authorization?: Uint8Array | undefined;
}

export interface CoreClock {
  now: () => number;
}

export interface CoreIdentityPort {
  readonly deviceId: Uint8Array<ArrayBuffer>;
  readonly identityKey: CoreIdentityKey;
  readonly sign: (message: Uint8Array) => Promise<Uint8Array<ArrayBuffer>>;
  readonly verify: (
    key: CoreIdentityKey,
    message: Uint8Array,
    signature: Uint8Array,
  ) => Promise<boolean>;
  readonly deriveDeviceId: (
    publicKey: Uint8Array,
  ) => Promise<Uint8Array<ArrayBuffer>>;
  readonly deriveSharedSecret?: (
    peerKey: CoreIdentityKey,
  ) => Promise<Uint8Array<ArrayBuffer>>;
}

export interface CoreRevocationCheck {
  entriesFor: (
    tokenId: Uint8Array,
  ) => Promise<readonly CoreRevocationClaimsInput[]>;
}

export interface CoreRevocationView extends CoreRevocationCheck {
  record: (
    entry: CoreCapabilityToken,
    options: { identity: CoreIdentityPort },
  ) => Promise<unknown>;
}

export interface CoreGrantLedger {
  recordGrant: (
    kind: "device" | "dm",
    subject: string,
    tokenId: Uint8Array<ArrayBuffer>,
  ) => Promise<void>;
  outstandingGrantsChecked: (
    kind: "device" | "dm",
    subject: string,
  ) => Promise<{
    grants: readonly { tokenId: Uint8Array<ArrayBuffer> }[];
    unreadable: number;
  }>;
  recordRevocation: (
    kind: "device" | "dm",
    subject: string,
    tokenId: Uint8Array<ArrayBuffer>,
    entry: CoreCapabilityToken,
  ) => Promise<void>;
}

export type CoreTokenVerdictReason =
  | "malformed"
  | "bad_signature"
  | "wrong_issuer"
  | "bearer_mismatch"
  | "expired"
  | "not_yet_valid"
  | "content_expired"
  | "revoked"
  | "delegation_exceeds_parent"
  | "parent_invalid"
  | "authorisation_invalid"
  | "chain_too_deep"
  | "chain_cycle"
  | "conditions_invalid"
  | "conditions_not_satisfied";

export type CoreScopedTokenVerdictReason =
  | CoreTokenVerdictReason
  | "wrong_capability"
  | "wrong_scope_kind"
  | "wrong_scope_path"
  | "wrong_chain_root";

export type CoreScopedTokenVerdict =
  | { ok: true; claims: CoreTokenClaims }
  | { ok: false; reason: CoreScopedTokenVerdictReason };

export type CoreDeviceMembershipVerdict =
  | { ok: true; claims: CoreTokenClaims; depth: number }
  | { ok: false; reason: CoreScopedTokenVerdictReason };

export type CoreGroupIssuerVerdict =
  | { ok: true; issuerHex: string; claims: CoreTokenClaims; depth: number }
  | { ok: false; reason: CoreScopedTokenVerdictReason };

export type CoreMintRefusalReason =
  | "already_expired"
  | "invalid_capability"
  | "parent_malformed"
  | "parent_bearer_mismatch"
  | "expires_exceeds_parent"
  | "scope_does_not_narrow"
  | "capability_mismatch"
  | "delegation_exceeds_parent"
  | "links_exclusive"
  | "authorisation_malformed"
  | "authorisation_parent_forbidden"
  | "authorisation_bearer_mismatch"
  | "authorisation_capability_mismatch"
  | "authorisation_scope_does_not_narrow"
  | "authorisation_exceeds_authoriser"
  | "authorisation_delegation_exceeds"
  | "authorisation_conditions_not_satisfied";

export type CoreMintVerdict =
  | { ok: true; token: CoreCapabilityToken }
  | { ok: false; reason: CoreMintRefusalReason };

export declare function encodeTokenText(token: CoreCapabilityTokenInput): string;
export declare function decodeTokenText(text: string): CoreCapabilityToken;
export declare function groupPath(issuerDeviceId: Uint8Array): string;

export declare function verifyRoomToken(
  token: CoreCapabilityTokenInput,
  options: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    revocation: CoreRevocationCheck;
    expectedBearer: Uint8Array;
    roomPath: string;
  }>,
): Promise<CoreScopedTokenVerdict>;

export declare function verifyDmSendToken(
  token: CoreCapabilityTokenInput,
  options: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    revocation: CoreRevocationCheck;
    expectedBearer: Uint8Array;
    userPrincipalDeviceId: Uint8Array;
  }>,
): Promise<CoreScopedTokenVerdict>;

export declare function verifyDeviceMembership(
  token: CoreCapabilityTokenInput,
  options: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    revocation: CoreRevocationCheck;
    expectedBearer: Uint8Array;
    groupIssuerId: Uint8Array;
  }>,
): Promise<CoreDeviceMembershipVerdict>;

export declare function identifyGroupIssuer(
  token: CoreCapabilityTokenInput,
  options: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    revocation: CoreRevocationCheck;
    expectedBearer: Uint8Array;
  }>,
): Promise<CoreGroupIssuerVerdict>;

export declare function mintGroupMembership(
  options: Readonly<{
    issuer: CoreIdentityPort;
    clock: CoreClock;
    tokenId: Uint8Array;
    deviceId: Uint8Array;
    expires: number;
  }>,
): Promise<CoreMintVerdict>;

export declare function admitDevice(
  options: Readonly<{
    userIdentity: CoreIdentityPort;
    accountLedger: CoreGrantLedger;
    clock: CoreClock;
    tokenId: Uint8Array<ArrayBuffer>;
    deviceId: Uint8Array;
    expires: number;
  }>,
): Promise<CoreMintVerdict>;

export declare function removeDevice(
  options: Readonly<{
    userIdentity: CoreIdentityPort;
    accountLedger: CoreGrantLedger;
    clock: CoreClock;
    revocation: CoreRevocationView;
    deviceId: Uint8Array;
  }>,
): Promise<{ entries: CoreCapabilityToken[]; unreadable: number }>;

export declare function delegateDmSendToDevice(
  options: Readonly<{
    userIdentity: CoreIdentityPort;
    accountLedger: CoreGrantLedger;
    clock: CoreClock;
    tokenId: Uint8Array<ArrayBuffer>;
    parent: CoreCapabilityTokenInput;
    deviceId: Uint8Array;
    remoteUserPrincipalDeviceId: Uint8Array;
    expires: number;
    delegationsRemaining?: number | undefined;
  }>,
): Promise<CoreMintVerdict>;

export declare function mintMembershipProof(
  options: Readonly<{
    issuer: CoreIdentityPort;
    clock: CoreClock;
    deviceId: Uint8Array;
    tokenId?: Uint8Array;
    host?: HostAdapter;
  }>,
): Promise<string>;

export type CoreMembershipProofVerdict =
  | { ok: true; expires: number }
  | { ok: false; reason: string };

export type CoreIdentifiedMembershipProof =
  | { ok: true; issuerHex: string; expires: number }
  | { ok: false; reason: string };

export declare function verifyMembershipProof(
  options: Readonly<{
    proof: string;
    deviceId: Uint8Array;
    issuerId: Uint8Array;
    identity: CoreIdentityPort;
    clock: CoreClock;
    revocation: CoreRevocationCheck;
  }>,
): Promise<CoreMembershipProofVerdict>;

export declare function identifyMembershipProofIssuer(
  options: Readonly<{
    proof: string;
    deviceId: Uint8Array;
    identity: CoreIdentityPort;
    clock: CoreClock;
    revocation: CoreRevocationCheck;
  }>,
): Promise<CoreIdentifiedMembershipProof>;

export type CoreNameClaimVerdict =
  | { ok: true; name: string; expires: number }
  | { ok: false; reason: string };

export declare function mintNameClaim(
  options: Readonly<{
    issuer: CoreIdentityPort;
    clock: CoreClock;
    name: string;
    lifetimeMs: number;
  }>,
): Promise<string>;

export declare function verifyNameClaim(
  options: Readonly<{
    claim: string;
    subject: string;
    identity: CoreIdentityPort;
    clock: CoreClock;
  }>,
): Promise<CoreNameClaimVerdict>;

export declare class WasmMembershipProofs {
  constructor();
  current(): string | undefined;
  beginRefresh(): boolean;
  finishRefreshOk(proof: string): void;
  finishRefreshErr(): void;
  checkAccountMemberCache(
    deviceHex: string,
    proof: string,
    principal: string,
    nowMs: number,
  ): boolean | undefined;
  recordAccountMemberVerdict(
    deviceHex: string,
    proof: string,
    principal: string,
    expiresMs?: number | undefined,
  ): void;
}

export declare class WasmSelfNameClaim {
  constructor();
  current(): string | undefined;
  setClaim(claim?: string | undefined): void;
}

export declare class WasmIssuerGrouping {
  constructor(field: "membership" | "machine");
  lookupVerdict(
    proof: string,
    deviceHex: string,
    nowMs: number,
  ): { hit: true; issuer?: string } | { hit: false };
  rememberVerdict(
    proof: string,
    deviceHex: string,
    issuer: string | undefined,
    untilMs: number,
  ): void;
  lookupName(
    claim: string,
    subject: string,
    nowMs: number,
  ): { hit: true; name?: string } | { hit: false };
  rememberName(
    claim: string,
    subject: string,
    name: string | undefined,
    untilMs: number,
  ): void;
  errorMessageFor(deviceHex: string): string;
}

export declare class WasmOfflineOrderTracker {
  constructor();
  setStatus(agentId: string, offline: boolean): void;
  delete(agentId: string): void;
  clear(): void;
  oldestFirst(): string[];
}

export declare class WasmReceiverSetIndex {
  constructor();
  add(): number;
  remove(tokenId: number): boolean;
  hasAny(hasPrimary: boolean): boolean;
  isEmpty(): boolean;
  snapshot(): number[];
}

export declare function detailsShared(agent: Readonly<AgentIdentity>): boolean;
export declare function identityCacheKey(harness: string, cwd: string): string;
export declare function planRegisterAgent(
  opts: Readonly<{
    name: string;
    harness: string;
    cwd: string;
    pid: number;
    visibility: Visibility;
    tags: readonly string[];
  }>,
  existingCachedId: string | undefined,
  peerId: string,
  startedAt: string,
):
  | {
      readonly kind: "create";
      readonly validatedName: string;
      readonly identityKey: string;
      readonly agent: AgentIdentity;
    }
  | {
      readonly kind: "update";
      readonly existingId: string;
      readonly validatedName: string;
    };
export declare function planUpdateAgent(
  existing: Readonly<AgentIdentity> | undefined,
  id: string,
  patch: Readonly<{
    name?: string | undefined;
    visibility?: Visibility | undefined;
    status?: AgentStatus | undefined;
    tags?: readonly string[] | undefined;
    pid?: number | undefined;
  }>,
): {
  readonly updatedAgent: AgentIdentity;
  readonly nameChange?: { readonly oldName: string; readonly newName: string } | undefined;
  readonly statusChange?: AgentStatus | undefined;
};
export declare function selectAgent(
  local: Readonly<AgentIdentity> | undefined,
  knownDevices: ReadonlyArray<Readonly<{ deviceId: string; advert: object }>>,
  nowMs: number,
  presenceStaleAfterMs: number,
  id: string,
): AgentIdentity | undefined;
export declare function selectVisibleAgents(
  localAgents: ReadonlyArray<Readonly<AgentIdentity>>,
  knownDevices: ReadonlyArray<Readonly<{ deviceId: string; advert: object }>>,
  nowMs: number,
  presenceStaleAfterMs: number,
  requesterId: string,
): AgentIdentity[];
export declare function planSetAgentOffline(
  existing: Readonly<AgentIdentity> | undefined,
  id: string,
  ownerPeerId: string,
): { readonly apply: boolean; readonly broadcast: boolean };

export declare const PROBE_INTERVAL_MS: number;
export declare const OFFLINE_PURGE_THRESHOLD_MS: number;
export declare function findDeadActiveAgents(
  agents: ReadonlyArray<Readonly<AgentIdentity>>,
  isAliveFn: (pid: number) => boolean,
): string[];
export declare function findPurgeableOfflineAgents(
  agents: ReadonlyArray<Readonly<AgentIdentity>>,
  nowMs: number,
): string[];

export interface CorePendingInboundConnection {
  connectionId: string;
  peerId: string;
  dataPort: number;
  name: string;
  fingerprint: string;
}

export declare class WasmConnectionApproval {
  constructor();
  handleConnectionRequest(
    connectionId: string,
    req: Readonly<{ peerId: string; dataPort: number; name: string; fingerprint: string }>,
  ): DeliveryEvent;
  acceptConnection(connectionId: string): CorePendingInboundConnection;
  rejectConnection(connectionId: string): CorePendingInboundConnection;
  listPendingConnections(): CorePendingInboundConnection[];
}

export declare function buildConnectToRemote(
  host: string,
  port: number,
  peerId: string,
  dataPort: number,
  localAgentName: string | undefined,
): {
  readonly host: string;
  readonly port: number;
  readonly peerId: string;
  readonly dataPort: number;
  readonly name: string;
  readonly fingerprint: string;
};
export declare function buildSelfPeerInfo(
  peerId: string,
  dataPort: number,
  startedAt: string,
): PeerInfo;

export interface CoreDisplayNameParts {
  id: string;
  petname?: string | undefined;
  selfName?: string | undefined;
}

export declare function formatNameFor(
  parts: Readonly<CoreDisplayNameParts>,
  besideFullId?: boolean | undefined,
): string;
export declare function plainNamer(
  id: string,
  options?: Readonly<{ selfName?: string | undefined; besideFullId?: boolean | undefined }> | undefined,
): string;
export declare function idWithNames(id: string, namesBesideFullId: string): string;
export declare function validateMachineName(name: string | undefined): string | undefined;
export declare function validatePrincipalName(name: string | undefined): string | undefined;
export declare function mergeSelfNames(
  issuerNames: ReadonlyArray<readonly [string, string]>,
  agents: ReadonlyArray<Readonly<{ id: string; name: string }>>,
): Array<[string, string]>;
export declare function collectNameParts(
  petnames: ReadonlyArray<readonly [string, string]>,
  selfNames: ReadonlyArray<readonly [string, string]>,
): CoreDisplayNameParts[];

export declare class WasmResolvedNamer {
  constructor(
    petnames: ReadonlyArray<readonly [string, string]>,
    selfNames: ReadonlyArray<readonly [string, string]>,
  );
  format(
    id: string,
    options?: Readonly<{ selfName?: string | undefined; besideFullId?: boolean | undefined }> | undefined,
  ): string;
}

export interface CoreToolActionResult {
  content: string;
  isError: boolean;
}

export declare function namingUnavailable(): CoreToolActionResult;
export declare function formatPetnameSet(device: string, label: string): CoreToolActionResult;
export declare function formatPetnameClear(device: string, cleared: boolean): CoreToolActionResult;
export declare function formatPetnameList(
  entries: ReadonlyArray<readonly [string, string]>,
): CoreToolActionResult;
export declare function formatMachineName(name: string | undefined): CoreToolActionResult;
export declare function formatPrincipalName(name: string | undefined): CoreToolActionResult;

export declare const LAN_WEB_UI_STALE_AFTER_MS: number;
export interface CoreLanWebUiEntry {
  peerId: string;
  host: string;
  webPort: number;
  heardAtMs: number;
}

export declare class WasmLanWebUis {
  constructor();
  record(peerId: string, host: string, webPort: number, nowMs: number): CoreLanWebUiEntry;
  list(nowMs: number): CoreLanWebUiEntry[];
}

export declare function formatLanWebUisAction(
  entries: ReadonlyArray<readonly [Readonly<CoreLanWebUiEntry>, string]> | undefined,
): CoreToolActionResult;

export declare function abbreviateCwd(cwd: string, homeDir: string): string;
export declare function renderAgentList(
  input: Readonly<{
    agents: ReadonlyArray<Readonly<AgentIdentity>>;
    selfId: string;
    homeDir: string;
    agentNamesBesideId: Readonly<Record<string, string>>;
    cachedDetails: Readonly<
      Record<string, Readonly<{ cwd: string; roomPaths: readonly string[] }>>
    >;
    versions: Readonly<
      Record<
        string,
        Readonly<{
          agentComms?: string | undefined;
          wireMeshCore?: string | undefined;
          ccPeer?: string | undefined;
        }>
      >
    >;
    machines?: Readonly<Record<string, string>> | undefined;
    ownMachine?: string | undefined;
    machineLabels: Readonly<Record<string, string>>;
  }>,
): CoreToolActionResult;

export declare const MAX_LOCAL_DELIVERY_DEDUP_KEYS: number;
export declare function deliveryQueueEvictCount(queueLen: number): number;
export declare function canonicalEventKey(event: Readonly<DeliveryEvent>): string;
export declare function mergeRoomRecords(
  existing: Readonly<Room> | undefined,
  incoming: Readonly<Room>,
): Room;
export declare function refreshRoomMembership(room: Readonly<Room>): Room;
export declare function recordRoomMemberOp(
  room: Readonly<Room>,
  isInvited: boolean,
  isJoin: boolean,
  agentId: string,
): Room;
export declare function planPresenceAdvert(
  existing: Readonly<AgentIdentity> | undefined,
  status: AgentStatus,
): AgentIdentity | undefined;
export declare function planAgentUpsert(
  existing: Readonly<AgentIdentity> | undefined,
  incoming: Readonly<AgentIdentity>,
): AgentIdentity | undefined;
export declare function planAgentOffline(
  peerId: string,
  existing: Readonly<AgentIdentity> | undefined,
  agentId: string,
):
  | { readonly kind: "not_found" }
  | { readonly kind: "mark_offline"; readonly agent: AgentIdentity }
  | { readonly kind: "reassert_own"; readonly agent: AgentIdentity };
export declare function planRoomUpsert(
  existing: Readonly<Room> | undefined,
  incoming: Readonly<Room>,
): Room | undefined;

export interface CoreDedupDecision {
  readonly fire: boolean;
  readonly eventKey?: string | undefined;
  readonly evictKey?: string | undefined;
  readonly scheduleMarkRead: boolean;
}

export declare function planApplyPatchDelivery(
  peerId: string,
  agentId: string,
  hasOnDelivery: boolean,
  event: Readonly<DeliveryEvent>,
  localKeys: readonly string[],
  isShutDown: boolean,
): CoreDedupDecision;

export interface CoreFireLocalDeliveryDecision {
  readonly fire: boolean;
  readonly eventKey?: string | undefined;
  readonly evictKey?: string | undefined;
  readonly removeQueueIndex?: number | undefined;
  readonly scheduleMarkRead: boolean;
}

export declare function planFireLocalDelivery(
  peerId: string,
  agentId: string,
  hasOnDelivery: boolean,
  event: Readonly<DeliveryEvent>,
  queued: ReadonlyArray<Readonly<DeliveryEvent>> | undefined,
  localKeys: readonly string[],
  isShutDown: boolean,
): CoreFireLocalDeliveryDecision;

export declare function planDeliverToMemberRoute(
  peerId: string,
  memberId: string,
  queueLen: number,
): { readonly isLocal: boolean; readonly evictCount: number };

export type CoreDeliverToMemberPlan =
  | { readonly kind: "local"; readonly agentId: string; readonly event: DeliveryEvent }
  | {
      readonly kind: "remote_notify";
      readonly memberId: string;
      readonly roomPath: string;
      readonly event: DeliveryEvent;
    };

export declare function planDeliverToRoom(
  peerId: string,
  roomId: string,
  members: readonly string[],
  event: Readonly<DeliveryEvent>,
  excludeAgent: string | undefined,
): CoreDeliverToMemberPlan[];

export declare function planNotifyRoomsOfStatus(
  peerId: string,
  agentId: string,
  status: AgentStatus,
  subscribedRooms: ReadonlyArray<readonly [string, readonly string[]]>,
): CoreDeliverToMemberPlan[];

export declare function planNotifyRoomsOfNameChange(
  peerId: string,
  agentId: string,
  oldName: string,
  newName: string,
  subscribedRooms: ReadonlyArray<readonly [string, readonly string[]]>,
): CoreDeliverToMemberPlan[];

export declare function planEmitDeliveryStatus(
  peerId: string,
  messageId: string,
  agentId: string,
  delivery: Readonly<MessageDelivery>,
  room: string | undefined,
  roomPath: string | undefined,
  senderId: string | undefined,
): CoreDeliverToMemberPlan | undefined;

export declare function planMarkRead(
  messageId: string,
  readBy: string,
  roomPath: string,
  senderId: string,
  alreadyRead: boolean,
  hasToken: boolean,
  nowMs: number,
): {
  readonly appendReadBy: boolean;
  readonly sendRemote: boolean;
  readonly memberId?: string | undefined;
  readonly roomPath?: string | undefined;
  readonly messageIdBytes?: Uint8Array | undefined;
  readonly at?: number | undefined;
};

export declare function planDrainDelivery(
  events: ReadonlyArray<Readonly<DeliveryEvent>>,
): Array<{ readonly messageId: string; readonly room?: string | undefined }>;

export declare function planStateSync(
  peerId: string,
  local: Readonly<{
    agents: Readonly<Record<string, AgentIdentity>>;
    rooms: Readonly<Record<string, Room>>;
    messages: Readonly<Record<string, ReadonlyArray<RoomMessage>>>;
    dms: Readonly<Record<string, ReadonlyArray<DmMessage>>>;
    deliveryQueues: Readonly<Record<string, ReadonlyArray<DeliveryEvent>>>;
  }>,
  incoming: Readonly<SerialisedState>,
): {
  readonly updatedAgents: Record<string, AgentIdentity>;
  readonly reassertOwn?: AgentIdentity | undefined;
  readonly updatedRooms: Record<string, Room>;
  readonly updatedMessages: Record<string, RoomMessage[]>;
  readonly updatedDms: Record<string, DmMessage[]>;
  readonly updatedQueues: Record<string, DeliveryEvent[]>;
  readonly replays: Array<{ readonly agentId: string; readonly event: DeliveryEvent }>;
};

export declare function deviceIdFromHex(hex: string): Uint8Array<ArrayBuffer>;
export declare function deviceIdToHex(bytes: Uint8Array): string;

export interface CoreDiscoveredRoom {
  readonly path: string;
  readonly name: string;
  readonly type: "public" | "private";
  description?: string;
  readonly ownerDeviceId: string;
}

export declare function extractDiscoveredRooms(
  knownDevices: ReadonlyArray<
    Readonly<{
      deviceId: string;
      advert: Readonly<Record<string, unknown>>;
    }>
  >,
): CoreDiscoveredRoom[];

export type CoreCapabilityTokenVerdict =
  | {
      ok: true;
      claims: CoreTokenClaims;
      rootIssuer: Uint8Array<ArrayBuffer>;
      rootIssuerKey: CoreIdentityKey;
      effectiveExpires: number;
    }
  | { ok: false; reason: CoreTokenVerdictReason };

export declare function verifyCapabilityToken(
  token: CoreCapabilityTokenInput,
  options: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    revocation: CoreRevocationCheck;
    expectedBearer?: Uint8Array | undefined;
  }>,
): Promise<CoreCapabilityTokenVerdict>;

export declare function mintRoomMemberGrant(
  options: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    tokenId: Uint8Array;
    bearerHex: string;
    roomPath: string;
  }>,
): Promise<CoreMintVerdict>;

export declare function mintDmSendGrant(
  options: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    tokenId: Uint8Array;
    bearerHex: string;
    delegationsRemaining?: number | undefined;
  }>,
): Promise<CoreMintVerdict>;

export declare function mintRevocationEntry(
  options: Readonly<{
    identity: CoreIdentityPort;
    tokenId: Uint8Array;
    revokedAt: number;
  }>,
): Promise<CoreCapabilityToken>;

export interface CoreKeyValueStorage {
  readonly get: (key: string) => Promise<Uint8Array | undefined>;
  readonly set: (key: string, value: Uint8Array<ArrayBuffer>) => Promise<void>;
}

export interface CoreMessageRef {
  readonly id: Uint8Array;
  readonly relation: string;
}

export interface CoreDataHaveFrame {
  type: "data-have";
  peer: Uint8Array<ArrayBuffer>;
  "head-seq": number;
}

export declare function recordRoomSendNotice(
  deps: Readonly<{
    identity: CoreIdentityPort;
    clock: CoreClock;
    storage: CoreKeyValueStorage;
  }>,
  options: Readonly<{
    room: string;
    token: CoreCapabilityTokenInput;
    noticeId: Uint8Array;
    contentType: string;
    content: Uint8Array;
    refs?: readonly CoreMessageRef[] | undefined;
    validUntil?: number | undefined;
  }>,
): Promise<{ seq: number; haveFrame: CoreDataHaveFrame }>;

export declare function extractRouterMessage(
  command: Readonly<{ readonly verb: string; readonly params?: unknown }>,
): MeshMessage | undefined;

export type CoreLegacyRouteAction =
  | { readonly kind: "onIntroduction"; readonly peerId: string; readonly dataPort: number }
  | { readonly kind: "onPeerList"; readonly peers: PeerInfo[] }
  | { readonly kind: "onPeerJoined"; readonly peer: PeerInfo }
  | { readonly kind: "onBecomeCoordinator"; readonly peerList: PeerInfo[] }
  | { readonly kind: "ignoreConnectRequest" }
  | { readonly kind: "onMessage"; readonly message: MeshMessage };

export type CoreIncomingRouterDecision =
  | { readonly kind: "unsupportedVerb" }
  | { readonly kind: "legacyNoopOk" }
  | { readonly kind: "legacyRoute"; readonly action: CoreLegacyRouteAction }
  | { readonly kind: "dispatchRoomVerb"; readonly verb: string };

export declare function planIncomingRouterRequest(
  isRelayed: boolean,
  handleId: string,
  command: Readonly<{ readonly verb: string; readonly params?: unknown }>,
  registeredVerbs: readonly string[],
): CoreIncomingRouterDecision;

export declare function resolveLifecycleRoomId(
  localRooms: ReadonlyArray<Readonly<Room>>,
  discoveredRooms: ReadonlyArray<Readonly<CoreDiscoveredRoom>>,
  roomIdOrName: string,
): string;

export declare function planCreateRoom(
  name: string,
  roomType: RoomType,
  owner: string,
  description: string,
  createdAt: string,
  existingRoomIds: readonly string[],
): { readonly roomId: string; readonly room: Room };

export declare function planListRooms(
  requesterId: string,
  localRooms: ReadonlyArray<Readonly<Room>>,
  discoveredRooms: ReadonlyArray<Readonly<CoreDiscoveredRoom>>,
): Room[];

export type CoreJoinRoomStartPlan =
  | {
      readonly kind: "remote";
      readonly roomId: string;
      readonly owner: string;
      readonly localName: string;
    }
  | {
      readonly kind: "local";
      readonly roomId: string;
      readonly recordInvitedLeave: boolean;
    };

export declare function planJoinRoomStart(
  roomIdOrName: string,
  agentId: string,
  peerId: string,
  localRooms: ReadonlyArray<Readonly<Room>>,
  discoveredRooms: ReadonlyArray<Readonly<CoreDiscoveredRoom>>,
  hasRoomToken: boolean,
): CoreJoinRoomStartPlan;

export declare function parseJoinRemoteRoomOutcome(
  roomPath: string,
  owner: string,
  localName: string,
  outcome: unknown,
  createdAt: string,
): { readonly grantedToken: CoreCapabilityToken; readonly room: Room };

export declare function planRefreshRoomMembersStart(
  roomPath: string,
  hasToken: boolean,
): { readonly owner: string; readonly localName: string };

export declare function parseRefreshRoomMembersOutcome(
  roomPath: string,
  owner: string,
  localName: string,
  existingRoom: Readonly<Room> | undefined,
  outcome: unknown,
  createdAt: string,
): Room;

export declare function planRequestDmAccessStart(
  peerId: string,
  counterpart: string,
): string;

export declare function parseRequestDmAccessOutcome(
  counterpart: string,
  outcome: unknown,
): { readonly grantedToken: CoreCapabilityToken };

export type CoreLeaveRoomPlan =
  | { readonly kind: "remote"; readonly roomId: string; readonly owner: string }
  | {
      readonly kind: "local";
      readonly roomId: string;
      readonly broadcastAgentUpsert: boolean;
      readonly isOwner: boolean;
    };

export declare function planLeaveRoom(
  roomIdOrName: string,
  agentId: string,
  peerId: string,
  localRooms: ReadonlyArray<Readonly<Room>>,
  discoveredRooms: ReadonlyArray<Readonly<CoreDiscoveredRoom>>,
): CoreLeaveRoomPlan;

export declare function planLeaveRemoteRoom(
  roomPath: string,
  hasToken: boolean,
  reason?: string | undefined,
): { readonly roomPath: string; readonly reason?: string | undefined };

export declare function planInviteToRoom(
  roomIdOrName: string,
  targetId: string,
  inviterId: string,
  localRooms: ReadonlyArray<Readonly<Room>>,
  discoveredRooms: ReadonlyArray<Readonly<CoreDiscoveredRoom>>,
): { readonly roomId: string; readonly recordInvitedJoin: boolean };

export declare function buildRoomInviteParams(
  targetHex: string,
  token: CoreCapabilityTokenInput,
  room: Readonly<Room>,
  inviterName?: string | undefined,
  inviterCwd?: string | undefined,
): Record<string, unknown>;

export declare function planDeclineInvite(
  roomId: string,
  agentId: string,
  peerId: string,
): string;

export declare function planKickFromRoom(
  roomIdOrName: string,
  kickerId: string,
  localRooms: ReadonlyArray<Readonly<Room>>,
  discoveredRooms: ReadonlyArray<Readonly<CoreDiscoveredRoom>>,
): string;

export declare function planDestroyRoom(
  roomIdOrName: string,
  agentId: string,
  localRooms: ReadonlyArray<Readonly<Room>>,
  discoveredRooms: ReadonlyArray<Readonly<CoreDiscoveredRoom>>,
): { readonly roomId: string; readonly memberIds: string[] };

export type CorePresentDmGrantPlan =
  | { readonly kind: "useDirect" }
  | {
      readonly kind: "delegateToDevice";
      readonly rootIssuerHex: string;
      readonly expires: number;
    };

export declare function classifyPresentDmGrant(
  deviceVerdictOk: boolean,
  deviceReason: string | undefined,
  userVerdictOk: boolean,
  userReason: string | undefined,
  userRootIssuerHex: string | undefined,
  userExpiresMs: number | undefined,
): CorePresentDmGrantPlan;

export interface CoreEvictedPendingRequest {
  readonly memberId: string;
  readonly params: number;
  deliveryEvent?: DeliveryEvent;
}

export interface CorePendingRoomRequestItem {
  readonly roomPath: string;
  readonly paramsHandle: number;
  readonly queuedAt: number;
  readonly reason: TransientSendFailure;
  messageId?: string;
}

export declare class WasmPendingRoomRequestQueue {
  constructor();
  isEmpty(): boolean;
  allocHandle(): number;
  enqueue(
    memberId: string,
    roomPath: string,
    paramsHandle: number,
    queuedAtMs: number,
    reason: TransientSendFailure,
    messageId?: string | undefined,
  ): CoreEvictedPendingRequest[];
  expire(nowMs: number): CoreEvictedPendingRequest[];
  takeMemberQueue(memberId: string): CorePendingRoomRequestItem[];
}

export interface CorePendingRoomJoinEntry {
  roomPath: string;
  requesterId: string;
}

export declare class WasmPendingRoomJoinTable {
  constructor();
  insert(roomPath: string, requesterId: string): string;
  remove(key: string): boolean;
  list(): CorePendingRoomJoinEntry[];
  requireKey(roomPath: string, requesterId: string): unknown;
}

export declare function requirePendingRoomJoinKey(
  table: WasmPendingRoomJoinTable,
  roomPath: string,
  requesterId: string,
): string;

export declare function extractRoomSendMessageId(
  params: Readonly<Record<string, unknown>>,
): string | undefined;

export type CoreHandleRoomSendPlan =
  | {
      readonly kind: "dm";
      readonly roomPath: string;
      readonly message: DmMessage;
      readonly event: DeliveryEvent;
    }
  | {
      readonly kind: "room";
      readonly roomPath: string;
      readonly message: RoomMessage;
      readonly event: DeliveryEvent;
    };

export declare function planHandleRoomSend(
  peerId: string,
  handleId: string,
  roomPath: string,
  rawParams: unknown,
):
  | { readonly ok: true; readonly plan: CoreHandleRoomSendPlan }
  | { readonly ok: false; readonly code: string };

/** Every event is one agent's to report, or the owner's of the room, so without `senderId`, the authenticated sender, it is refused. */
export declare function planHandleRoomNotify(
  roomPath: string,
  rawParams: unknown,
  senderId?: string,
):
  | { readonly ok: true; readonly event: DeliveryEvent }
  | { readonly ok: false; readonly code: string };

export interface CoreHandleRoomReadPlan {
  readonly isDm: boolean;
  readonly updates: Array<{
    readonly index: number;
    readonly appendReader: boolean;
    readonly event: DeliveryEvent;
  }>;
}

export declare function planHandleRoomRead(
  roomPath: string,
  handleId: string,
  rawParams: unknown,
  existingIdsAndReaders: ReadonlyArray<readonly [string, readonly string[]]>,
):
  | { readonly ok: true; readonly plan: CoreHandleRoomReadPlan }
  | { readonly ok: false; readonly code: string };

export interface CoreRoomStateExtension {
  name: string;
  description: string;
  type: RoomType;
}

export declare function planHandleRoomMembers(
  roomPath: string,
  localRoom: Readonly<Room> | undefined,
): {
  result: "ok";
  members: Array<{ device: Uint8Array<ArrayBuffer> }>;
  "room-state"?: CoreRoomStateExtension;
};

export declare function buildRoomJoinOkResponse(
  grantedToken: CoreCapabilityTokenInput,
  memberHexes: readonly string[],
  localRoom: Readonly<Room> | undefined,
): {
  result: "ok";
  "granted-token": CoreCapabilityToken;
  members: Array<{ device: Uint8Array<ArrayBuffer> }>;
  "room-state"?: CoreRoomStateExtension;
};

export type CoreRoomJoinGate =
  | { readonly kind: "error"; readonly code: string }
  | { readonly kind: "verifyDmSendToken" }
  | { readonly kind: "autoApprove" }
  | { readonly kind: "awaitDecision" };

export declare function planHandleRoomJoinGate(
  peerId: string,
  roomPath: string,
  hasToken: boolean,
  dmInitiatedByMe: boolean,
): CoreRoomJoinGate;

export declare function planHandleRoomJoinDecision(
  kind: string,
  reason?: string | undefined,
):
  | {
      result: "error";
      code: "timeout" | "denied";
      message?: string;
    }
  | undefined;

export declare function planHandleRoomInvite(
  peerId: string,
  roomPath: string,
  rawParams: unknown,
):
  | {
      readonly ok: true;
      readonly token: CoreCapabilityToken;
      readonly event: DeliveryEvent;
    }
  | { readonly ok: false; readonly code: string };

export type CoreRoomLeavePlan =
  | { readonly kind: "error"; readonly code: string }
  | { readonly kind: "noopOk" }
  | {
      readonly kind: "apply";
      readonly recordMemberLeave: boolean;
      readonly recordInvitedLeave: boolean;
      readonly notifyMembers: boolean;
      readonly event: DeliveryEvent;
    };

export declare function planHandleRoomLeave(
  roomPath: string,
  handleId: string,
  rawParams: unknown,
  roomExists: boolean,
  wasMember: boolean,
  wasInvited: boolean,
  declinerName?: string | undefined,
):
  | { readonly ok: true; readonly plan: CoreRoomLeavePlan }
  | { readonly ok: false; readonly code: string };

export type CoreRoomRequestOutcome =
  | { readonly kind: "delivered" }
  | { readonly kind: "undelivered"; readonly reason: TransientSendFailure }
  | { readonly kind: "refused"; readonly code: string; readonly message?: string | undefined };

export type CoreFlushRetryDecision =
  | { readonly kind: "deliverStatus"; readonly event?: DeliveryEvent | undefined }
  | { readonly kind: "requeue"; readonly reason: TransientSendFailure };

export declare function finishFlushedRequest(
  memberId: string,
  roomPath: string,
  messageId: string | undefined,
  outcome: CoreRoomRequestOutcome,
): CoreFlushRetryDecision;

export declare function planSendRoomMessage(
  roomId: string,
  roomExists: boolean,
  isMember: boolean,
  hasToken: boolean,
  from: string,
  content: string,
  messageIdBytes: Uint8Array,
  timestamp: string,
  replyTo: string | undefined,
  streamingBehavior: StreamingBehavior | undefined,
  roomMembers: readonly string[],
): {
  readonly message: RoomMessage;
  readonly replyToBytes?: Uint8Array<ArrayBuffer> | undefined;
  readonly recipients: string[];
};

export declare function buildRoomSendParams(
  messageIdBytes: Uint8Array,
  sentAtMs: number,
  text: string,
  replyToBytes?: Uint8Array | undefined,
  streamingBehavior?: StreamingBehavior | undefined,
): Record<string, unknown>;

export declare function filterRoomMessages(
  messages: ReadonlyArray<Readonly<RoomMessage>>,
  since?: string | undefined,
): RoomMessage[];

export type CoreSendDmRoute =
  | { readonly kind: "selfDm"; readonly key: string }
  | { readonly kind: "remoteDm"; readonly key: string };

export declare function planSendDmRecipient(
  from: string,
  to: string,
  recipientExists: boolean,
  recipientVisibility?: Visibility | undefined,
): CoreSendDmRoute;

export declare function buildDmMessage(
  from: string,
  to: string,
  content: string,
  messageIdBytes: Uint8Array,
  timestamp: string,
  streamingBehavior?: StreamingBehavior | undefined,
): DmMessage;

export declare function memberDeliveryFromOutcome(
  member: string,
  outcome: CoreRoomRequestOutcome,
): { member: string; delivery: MessageDelivery };

export declare function finishSendDmOutcome(
  to: string,
  outcome: CoreRoomRequestOutcome,
): MessageDelivery;

export declare function bytesToHex(bytes: Uint8Array): string;

export declare const MAX_SNAPSHOT_ENTRIES: number;
export declare const MAX_KNOWN_AGENTS: number;
export declare const MAX_AGENTS_PER_SOURCE: number;
export declare const MAX_HELD_SENDERS: number;
export declare const MAX_HELD_AGENTS_PER_SENDER: number;
export declare const MAX_HELD_DEPARTURES_PER_SENDER: number;
export declare const COORDINATOR_TAKEOVER_ROUNDS: number;
export declare const MAX_VERIFICATIONS_PER_BATCH: number;
export declare const NEGATIVE_VERDICT_TTL_MS: number;
export declare const AGENT_COMMS_VERSION_GOSSIP_KEY: string;
export declare const AGENT_DETAILS_VERB: string;
export declare const AGENT_DETAILS_CAPABILITY_VERB: string;
export declare const DETAILS_ROUTE_WAIT_MS: number;
export declare const DETAILS_ROUTE_RETRY_MS: number;

export interface CoreCoordinatorFrame {
  type: "coordinator";
  term: number;
  coordinator: Uint8Array<ArrayBuffer>;
  "capacity-hint"?: number | undefined;
}

export interface CoreCoordinatorClaimView {
  term: number;
  holder: string;
}

export type CoreHandleClaimPlan =
  | { readonly kind: "noop" }
  | {
      readonly kind: "setAside";
      readonly schedulePendingId?: number | undefined;
      readonly cancelledPendingIds: number[];
      readonly waitMs: number;
    }
  | {
      readonly kind: "accepted";
      readonly holderHex: string;
      readonly broadcastFrame: CoreCoordinatorFrame;
    }
  | {
      readonly kind: "retainedReply";
      readonly replyFrame: CoreCoordinatorFrame;
    };

export type CoreDeparturePlan =
  | { readonly kind: "ignore" }
  | { readonly kind: "claimNow"; readonly frame: CoreCoordinatorFrame }
  | {
      readonly kind: "waitForTakeover";
      readonly generation: number;
      readonly waitMs: number;
    };

export declare class WasmCoordinatorRole {
  constructor(claimWaitMs: number);
  isHolder(): boolean;
  current(): CoreCoordinatorClaimView | undefined;
  claimIfVacant(ownPeerId: string): CoreCoordinatorFrame | undefined;
  claimIfVacantAfterWait(
    ownPeerId: string,
  ): { readonly generation: number; readonly waitMs: number } | undefined;
  announceToBegin(
    handleId: string,
    electionPeers: readonly string[],
  ): {
    readonly currentFrame?: CoreCoordinatorFrame | undefined;
    readonly cancelledPendingIds: number[];
    readonly released: Array<{
      readonly senderId: string;
      readonly frame: CoreCoordinatorFrame;
    }>;
  };
  handleClaim(
    ownPeerId: string,
    senderId: string,
    frame: Readonly<CoreCoordinatorFrame>,
    electionPeers: readonly string[],
  ): CoreHandleClaimPlan;
  expirePending(pendingId: number): void;
  handleDeparture(
    ownPeerId: string,
    departedPeerId: string,
    electionPeers: readonly string[],
  ): CoreDeparturePlan;
  onClaimWaitFired(
    ownPeerId: string,
    generation: number,
    electionPeers: readonly string[],
  ): CoreCoordinatorFrame | undefined;
  applyHoldingTransition(): "gained" | "lost" | undefined;
  stop(): { readonly cancelledPendingIds: number[] };
}

export declare class WasmElectionSessions {
  constructor();
  enrol(sessionId: number, peerId: string): void;
  isEnrolled(sessionId: number): boolean;
  delete(sessionId: number): void;
  clear(): void;
  hasPeer(deviceHex: string): boolean;
  peerIds(): string[];
  beginBroadcast(frame: Readonly<CoreCoordinatorFrame>): number[];
  beginSendTo(peerId: string, frame: Readonly<CoreCoordinatorFrame>): number[];
  finishSend(sessionId: number): CoreCoordinatorFrame | undefined;
}

export interface CoreAgentSlotsBackend {
  has: (agentId: string) => boolean;
  size: () => number;
  statusOf: (agentId: string) => string | undefined;
  ownId: () => string;
  offlineOldestFirst: () => Iterable<string>;
  forget: (agentId: string) => void;
}

export declare class WasmAgentSlots {
  constructor();
  onAgentDeleted(agentId: string): void;
  sourceOf(agentId: string): string | undefined;
  heldFrom(source: string, keep: readonly string[], backend: CoreAgentSlotsBackend): number;
  release(source: string, backend: CoreAgentSlotsBackend): void;
  tag(agentId: string, source: string): void;
  evictOne(
    keep: readonly string[],
    source: string | undefined,
    backend: CoreAgentSlotsBackend,
  ): boolean;
  claim(
    source: string,
    claimed: readonly string[],
    agentId: string,
    backend: CoreAgentSlotsBackend,
  ): { readonly admitted: boolean; readonly added: boolean };
  admitSnapshot(
    state: Readonly<SerialisedState>,
    sender: Readonly<{ id: string; isCoordinator: boolean }>,
    ownId: string,
    source: string,
    claimed: readonly string[],
    backend: CoreAgentSlotsBackend,
  ): {
    readonly value: SerialisedState;
    readonly refused: number;
    readonly awaitingAuthority: AgentIdentity[];
    readonly addedClaims: string[];
  };
  admitPatch(
    patch: unknown,
    sender: Readonly<{ id: string; isCoordinator: boolean }>,
    ownId: string,
    source: string,
    claimed: readonly string[],
    backend: CoreAgentSlotsBackend,
  ): { readonly admitted: boolean; readonly addedId?: string | undefined };
}

export declare function isWellFormedAgent(key: string, agent: Readonly<AgentIdentity>): boolean;
export declare function isAwaitingAuthority(
  patch: unknown,
  sender: Readonly<{ id: string; isCoordinator: boolean }>,
): boolean;

export declare class WasmDeferredIntake {
  constructor(ttlMs: number);
  holdAgent(nowMs: number, senderId: string, agent: Readonly<AgentIdentity>): void;
  holdDeparture(
    nowMs: number,
    senderId: string,
    agentId: string,
    currentVersion: number | undefined,
  ): void;
  release(
    nowMs: number,
    holderId: string,
    versionOf: (agentId: string) => number | undefined,
  ): { readonly agents: AgentIdentity[]; readonly departures: string[] };
  drop(senderId: string): void;
}

export type CoreJoinBindErrorPlan =
  | { readonly kind: "rethrow" }
  | { readonly kind: "reportAndClaim"; readonly message: string };

export type CoreContestStepPlan =
  | { readonly kind: "done" }
  | { readonly kind: "reportError"; readonly message: string }
  | { readonly kind: "rejoin" }
  | { readonly kind: "nextRoundBind" };

export declare class WasmContestCoordinator {
  constructor(selfId: string, lostCoordinatorId: string);
  hasNextRound(): boolean;
  onBindFailed(
    errnoCode: string | undefined,
    errorMessage: string,
    isNowCoordinator: boolean,
  ): CoreContestStepPlan;
  onRejoinOutcome(
    dialErrnoCode: string | undefined,
    dialErrorMessage: string | undefined,
    reachedPeerId: string | undefined,
  ): CoreContestStepPlan;
}

export type CoreHandleDataMessagePlan =
  | { readonly kind: "noop" }
  | {
      readonly kind: "applyStateSync";
      readonly value: SerialisedState;
      readonly refusalWarning?: string | undefined;
    }
  | { readonly kind: "applyPatch" }
  | {
      readonly kind: "refusedPatch";
      readonly refusalWarning?: string | undefined;
    };

export declare class WasmPeerLifecycle {
  constructor();
  onAgentDeleted(agentId: string): void;
  forgetSource(peerId: string, backend: CoreAgentSlotsBackend): void;
  tryBeginContest(): boolean;
  endContest(): void;
  recordRefused(peerId: string, refused: number): string | undefined;
  handleDataMessage(
    nowMs: number,
    senderId: string,
    isCoordinator: boolean,
    ownId: string,
    msg: unknown,
    backend: CoreAgentSlotsBackend,
    versionOf: (agentId: string) => number | undefined,
  ): CoreHandleDataMessagePlan;
  handleHolderAccepted(
    nowMs: number,
    holderId: string,
    ownId: string,
    backend: CoreAgentSlotsBackend,
    versionOf: (agentId: string) => number | undefined,
  ): { readonly stateSync?: SerialisedState | undefined; readonly departures: string[] };
}

export declare function planPeerListDials(
  ownId: string,
  peers: readonly PeerInfo[],
): PeerInfo[];
export declare function shouldDialJoinedPeer(ownId: string, peerId: string): boolean;
export declare function buildIntroducedPeer(
  peerId: string,
  dataPort: number,
  startedAt: string,
): PeerInfo;
export declare function stateToShare(
  state: Readonly<SerialisedState>,
  ownId: string,
  isCoordinatorOrHolder: boolean,
): SerialisedState;
export declare function planJoinBindError(
  port: number,
  errnoCode: string | undefined,
  errorMessage: string,
): CoreJoinBindErrorPlan;
export declare function planClaimWhileAlone(
  hasFirstContact: boolean,
): "claimNow" | "claimAfterWait";
export declare function planCoordinatorHandover(
  isCoordinator: boolean,
  ownId: string,
  peers: readonly PeerInfo[],
): { readonly successorId: string; readonly handoffList: PeerInfo[] } | undefined;
export declare function shouldRetireDepartedAgent(
  isHolder: boolean,
  agentStatus: string | undefined,
): boolean;

export declare function mergeKnownDevicesDecisions(
  existingSnapshots: ReadonlyArray<readonly [string, number]>,
  incomingEntries: ReadonlyArray<
    Readonly<{ device: Uint8Array; advert: Readonly<Record<string, unknown>> }>
  >,
): { readonly deviceHexes: string[]; readonly acceptedIndices: number[] };

export declare class WasmKnownDevicesIndex {
  constructor();
  mergeDirectory(
    incomingEntries: ReadonlyArray<
      Readonly<{ device: Uint8Array; advert: Readonly<Record<string, unknown>> }>
    >,
    isLocal: boolean,
  ): { readonly deviceHexes: string[]; readonly acceptedIndices: number[] };
  pruneUnadmitted(admitted: (deviceHex: string) => boolean): string[];
}

export declare function findPresenceAdvert(
  deviceIdHex: string,
  directory: ReadonlyArray<
    Readonly<{ device: Uint8Array; advert: Readonly<Record<string, unknown>> }>
  >,
): AgentStatus | undefined;
export declare function readMembershipProof(
  advert: Readonly<Record<string, unknown>>,
  field: "membership" | "machine",
): string | undefined;
export declare function readNameClaim(
  advert: Readonly<Record<string, unknown>>,
  field: "machineName" | "principalName",
): string | undefined;
export declare function buildReadvertiseGossipPayloads(input: {
  readonly hasAnyTrustedGateway: boolean;
  readonly status?: AgentStatus | undefined;
  readonly selfAgentAdvert?: unknown;
  readonly hostedRooms?: readonly HostedRoomAdvert[] | undefined;
  readonly agentCommsVersion: string;
  readonly ccPeerVersion?: string | undefined;
  readonly relayOffer?: readonly string[] | undefined;
}): {
  readonly hubExtensions?: Record<string, unknown> | undefined;
  readonly peerExtensions: Record<string, unknown>;
};
export declare function shouldStartGossipInterval(
  hasCurrentPresence: boolean,
  hasHostedRooms: boolean,
  hasSelfAgentAdvert: boolean,
): boolean;

export declare function staysAdmitted(
  isReachable: boolean,
  isTrustedPrincipal: boolean,
): boolean;

export interface CoreDirectoryCandidate {
  readonly deviceHex: string;
  readonly membershipProof?: string | undefined;
  readonly machineProof?: string | undefined;
}

export declare function prepareDirectoryAdmissionEntries(
  entries: ReadonlyArray<
    Readonly<{ device: Uint8Array; advert: Readonly<Record<string, unknown>> }>
  >,
): CoreDirectoryCandidate[];

export type CoreProofCheckDecision =
  | { readonly kind: "cachedAdmitted"; readonly budget: number }
  | { readonly kind: "cachedRefused"; readonly budget: number }
  | { readonly kind: "budgetExhausted"; readonly budget: number }
  | { readonly kind: "verify"; readonly key: string; readonly budget: number };

export declare class WasmDirectoryAdmission {
  constructor();
  checkProof(
    kind: "principal" | "machine",
    deviceHex: string,
    proof: string,
    isVouchedBy: boolean,
    nowMs: number,
    budget: number,
  ): CoreProofCheckDecision;
  recordVerdict(key: string, ok: boolean, nowMs: number): void;
}

export declare function extractPeerWireMeshCoreVersion(
  devices: ReadonlyArray<
    Readonly<{ deviceId: string; advert: Readonly<Record<string, unknown>> }>
  >,
  deviceId: string,
): string | undefined;

export declare function extractPeerAgentCommsVersions(
  devices: ReadonlyArray<
    Readonly<{ deviceId: string; advert: Readonly<Record<string, unknown>> }>
  >,
  deviceId: string,
): { agentComms: string; ccPeer?: string } | undefined;

export declare function parseQueryVersionOutcome(
  outcome: unknown,
): { readonly version: string } | { readonly error: string };

export interface CoreAgentDetailsRoom {
  path: string;
  name: string;
  description: string;
}

export interface CoreAgentDetails {
  cwd: string;
  tags: readonly string[];
  rooms: readonly CoreAgentDetailsRoom[];
}

export type CoreManageOutcome =
  | { result: "ok"; [key: string]: unknown }
  | { result: "error"; code: string; message?: string | undefined };

export declare function handleAgentDetailsRequest(
  isTrusted: boolean,
  details: Readonly<CoreAgentDetails> | undefined,
): CoreManageOutcome;

export declare function parseAgentDetails(
  outcome: Readonly<CoreManageOutcome>,
): CoreAgentDetails | undefined;

export declare function ownAgentDetailsOf(
  cwd: string,
  tags: readonly string[],
  hostedRooms: ReadonlyArray<Readonly<{ path: string; name: string; description: string }>>,
): CoreAgentDetails;

export declare function planAgentDetailsRefresh(
  agents: ReadonlyArray<Readonly<AgentIdentity>>,
  selfPeerId: string,
  isTrusted: (deviceHex: string) => boolean,
): { readonly shown: string[]; readonly toFetch: string[] };

export declare function isTransientDetailsOutcome(outcome: Readonly<CoreManageOutcome>): boolean;

export declare class WasmAgentDetailsCache {
  constructor();
  set(agentId: string, details: Readonly<CoreAgentDetails>): void;
  get(agentId: string): Readonly<CoreAgentDetails> | undefined;
  retain(agentIds: readonly string[]): void;
}

export interface CoreMeshGraphEdge {
  kind: "direct" | "relay";
  from: string;
  to: string;
  via?: string;
}

export interface CoreMeshGraph {
  nodes: string[];
  edges: CoreMeshGraphEdge[];
}

export declare function computeMeshGraph(
  adverts: ReadonlyArray<Readonly<Record<string, unknown>>>,
): CoreMeshGraph;

export declare function handlePathTraceRequest(
  relayed: boolean,
  relayHubAddress?: string | undefined,
): CoreManageOutcome;

export declare function planTraceMeshPath(
  hasDirectSession: boolean,
  hubConnected: boolean,
): "direct" | "hub" | "notConnected";

export declare function notConnectedTraceResult(): {
  rttMs: number;
  local: { relayed: boolean };
  outcome: CoreManageOutcome;
};

export declare function planHubForwarding(
  hubConnected: boolean,
): "sendViaHub" | "notConnected";

export declare function notConnectedManageOutcome(): CoreManageOutcome;

export declare const WRITER_LOG_ID_BYTES: number;
export declare const WRITER_NONCE_BYTES: number;
export declare const UNDECODABLE_REASON: string;
export declare const LEDGER_STALL_ROUNDS: number;
export declare const LEDGER_REPORT_REPEAT_ROUNDS: number;
export declare const MAX_TRACKED_LEDGER_LOGS: number;
export declare const MAX_ANNOUNCED_HEAD_DISTANCE: number;
export declare const DATA_ENTRIES_RESPONSE_LIMIT: number;
export declare const PRINCIPAL_DELEGATION_DEPTH: number;
export declare const ACCOUNT_JOIN_VERB: string;
export declare const ACCOUNT_JOIN_CAPABILITY_VERB: string;
export declare const NO_ROUTE_CODES: readonly string[];
export declare const JOIN_ROUTE_WAIT_MS: number;
export declare const JOIN_ROUTE_RETRY_MS: number;

export interface CoreAccountLedgerKeys {
  readonly entryKey: Uint8Array<ArrayBuffer>;
  readonly writerKey: Uint8Array<ArrayBuffer>;
}

export declare function deriveAccountLedgerKeys(
  accountPrivateKeyPem: string,
): CoreAccountLedgerKeys;

export declare function generateLedgerWriterNonce(
  host: HostAdapter,
): Uint8Array<ArrayBuffer>;

export declare function writerLogId(
  entryKey: Uint8Array,
  writerKey: Uint8Array,
  nonce: Uint8Array,
): Uint8Array<ArrayBuffer>;

export declare function isWriterLogId(
  entryKey: Uint8Array,
  writerKey: Uint8Array,
  logId: Uint8Array,
): boolean;

export declare function sealLedgerEntry(
  host: HostAdapter,
  entryKey: Uint8Array,
  writerKey: Uint8Array,
  logId: Uint8Array,
  seq: number,
  plaintext: Uint8Array,
): Uint8Array<ArrayBuffer>;

export declare function openLedgerEntry(
  entryKey: Uint8Array,
  writerKey: Uint8Array,
  logId: Uint8Array,
  seq: number,
  sealed: Uint8Array,
): Uint8Array<ArrayBuffer> | undefined;

export interface CoreDamagedLedgerEntry {
  log: string;
  seq: number;
  reason: string;
  message: string;
}

export interface CoreLedgerAppendRecord {
  op: "grant" | "revoke";
  kind: "device" | "dm";
  subject: string;
  tokenId: Uint8Array;
  at: number;
  revocation?: CoreCapabilityTokenInput | undefined;
}

export interface CoreHeldLogSlots {
  log: Uint8Array;
  entries: readonly (Uint8Array | undefined)[];
}

export declare function formatDamagedEntryMessage(
  log: string,
  seq: number,
  reason: string,
): string;

export declare function formatUnreadableRevocationsMessage(unreadable: number): string;

export declare function formatUnverifiedRevocationMessage(reason: string): string;

export declare class WasmAccountLedgerState {
  constructor(accountPrivateKeyPem: string, writerNonce: Uint8Array);
  writerLog(): Uint8Array<ArrayBuffer>;
  ownsLog(peer: Uint8Array): boolean;
  filterHeldLogKeys(keys: readonly string[]): Uint8Array<ArrayBuffer>[];
  sealAppendRecords(
    host: HostAdapter,
    headSeq: number,
    records: readonly Readonly<CoreLedgerAppendRecord>[],
  ): Uint8Array<ArrayBuffer>[];
  verifyDataEntries(
    peer: Uint8Array,
    fromSeq: number,
    entries: readonly Uint8Array[],
  ): Uint8Array<ArrayBuffer>[] | undefined;
  decodeReplicatedPlaintexts(
    peer: Uint8Array,
    fromSeq: number,
    plaintexts: readonly Uint8Array[],
  ): {
    revocations: CoreCapabilityToken[];
    newlyDamaged: CoreDamagedLedgerEntry[];
  };
  scanHeldLogsForOutstanding(
    heldLogs: readonly Readonly<CoreHeldLogSlots>[],
    kind: "device" | "dm",
    subject: string,
  ): {
    grants: { tokenId: Uint8Array<ArrayBuffer>; at: number }[];
    unreadable: number;
    newlyDamaged: CoreDamagedLedgerEntry[];
  };
  scanHeldLogsForRevocations(
    heldLogs: readonly Readonly<CoreHeldLogSlots>[],
  ): {
    entries: CoreCapabilityToken[];
    unreadable: number;
    newlyDamaged: CoreDamagedLedgerEntry[];
  };
  verifyRepairCandidate(
    log: Uint8Array,
    seq: number,
    candidate: Uint8Array,
  ): boolean;
  clearDamaged(logHex: string, seq: number): void;
  unreadableEntries(): CoreDamagedLedgerEntry[];
}

export declare function accountLedgerDir(
  host: HostAdapter,
  userIdentityOptions: Readonly<CoreUserIdentityOptions> | undefined,
  principalDeviceId: Uint8Array,
): string;

export declare function accountLedgerLockFile(ledgerDir: string): string;

export interface CoreLedgerGapRequest {
  source: string;
  peer: Uint8Array<ArrayBuffer>;
  fromSeq: number;
}

export interface CoreStalledLedgerLog {
  log: string;
  localHead: number;
  announcedHead: number;
  rounds: number;
}

export declare class WasmLedgerGapTracker {
  constructor();
  noteHave(source: string, log: Uint8Array, head: number): string[];
  round(
    localHeadEntries: readonly (readonly [string, number])[],
    offline: boolean,
    isLive: (source: string) => boolean,
  ): {
    errors: string[];
    requests: CoreLedgerGapRequest[];
  };
  stalled(): CoreStalledLedgerLog[];
}

export declare class WasmDataConnectionRegistry {
  constructor();
  admitConnection(connId: number): void;
  forgetConnection(connId: number): boolean;
  bind(sessionId: number, connId: number, peerHex?: string | undefined): void;
  release(sessionId: number, peerHex: string): number | undefined;
  isAdmitted(connId: number): boolean;
  recordIncomingConnection(connId: number, peerHex: string): boolean;
  activeConnection(peerHex: string): number | undefined;
  activePeers(): [string, number][];
  heldConnections(): number;
}

export declare function decideDirectDataRoute(
  hasPeerSession: boolean,
  isDataFrame: boolean,
  ledgerOwnsLog: boolean,
  hasDataStorage: boolean,
): "drop" | "accountLedger" | "dataStorage";

export declare function decideRelayedDataRoute(
  hasAccount: boolean,
  hasHub: boolean,
  ledgerOwnsLog: boolean,
): boolean;

export declare function ledgerOfferRoundReached(
  sentCount: number,
  frameCount: number,
  deviceCount: number,
): boolean;

export declare function planRequestFrom(
  hasDirectConnection: boolean,
  hasPeerSession: boolean,
  hasHub: boolean,
  source: string,
): "direct" | "hub";

export declare function noLiveConnectionError(peerDeviceHex: string): string;

export interface CorePendingCapabilityRequest {
  requestId: string;
  capability: string;
  scopeKind: string;
  scopePath?: string;
  requesterDevice: string;
}

export declare class CapabilityAskState {
  constructor();
  register(
    host: HostAdapter,
    capability: string,
    scopeKind: string,
    scopePath: string | undefined,
    requesterDeviceHex: string,
  ): { requestId: string; deliveryEvent: DeliveryEvent };
  expire(requestId: string): boolean;
  listPending(): CorePendingCapabilityRequest[];
  takeAccept(
    requestId: string,
    expires: number,
    delegationsRemaining?: number | undefined,
    capability?: string | undefined,
  ): {
    kind: "accept";
    capability: string;
    expires: number;
    delegationsRemaining?: number;
  };
  takeReject(
    requestId: string,
    reason?: string | undefined,
  ): { kind: "reject"; reason?: string };
}

export interface CoreDmGrantActionResult {
  content: string;
  isError: boolean;
}

export declare function dmGrantsUnavailable(): CoreDmGrantActionResult;
export declare function dmAdmitDelegationDepth(principal: boolean): number;
export declare function formatDmAdmitResult(
  target: string,
  principal: boolean,
  receiverId: string,
  grant: CoreCapabilityTokenInput,
): CoreDmGrantActionResult;
export declare function parseDmUseGrant(grantText: string): CoreCapabilityToken;
export declare function formatDmUseGrantResult(target: string): CoreDmGrantActionResult;
export declare function formatDmRevokeResult(
  target: string,
  unreadable: number,
): CoreDmGrantActionResult;

export declare function validateInviteTtl(ttlMs?: number | undefined): number;
export declare function validateJoinLabel(label?: string | undefined): string | undefined;
export declare function shouldRetryJoinRoute(
  result: string,
  code: string | undefined,
  nowMs: number,
  deadlineMs: number,
): boolean;
export declare function extractSealedInviteReply(
  result: string,
  sealed: string | undefined,
  errorCode: string | undefined,
  errorMessage: string | undefined,
): string;

export type CoreRedeemStep =
  | { kind: "error"; code: "invalid_invite" | "invalid_label" }
  | { kind: "ready"; code: string; petname?: { machine: string; label: string } };

export declare class AccountInviteTable {
  constructor();
  register(code: string, expiresAt: string, deviceId: string): void;
  pruneExpired(nowMs: number): string[];
  beginRedeem(
    params: Readonly<{ code?: unknown; label?: unknown; machine?: unknown }>,
  ): CoreRedeemStep;
  commitRedeem(
    host: HostAdapter,
    code: string,
    privateKey: string,
    displayName?: string | undefined,
  ): string;
}

export declare const MAX_MESSAGE_BYTES: number;
export declare const MESSAGE_TOO_LARGE: string;
export declare function requireMessageWithinLimit(content: string): void;
export declare function describeMessageDeliveryFor(
  delivery: Readonly<MessageDelivery>,
  agent: string,
): string;
export declare function formatWhoamiVersionLines(
  wireMeshCore: string,
  ccPeer: string | undefined,
): string[];
export declare function formatUpdateVersionSuffix(
  wireMeshCore: string,
  ccPeer: string | undefined,
): string;

export interface CoreProjectRoomPlan {
  readonly localName: string;
  readonly roomId: string;
  readonly description: string;
}

export declare function planProjectRoom(
  pathStyle: "posix" | "windows",
  agentId: string,
  cwd: string,
): CoreProjectRoomPlan;

export declare function drainAndFormatEvents(
  events: readonly Readonly<DeliveryEvent>[],
): string[];

export interface CoreBridgeStoreAdapter {
  readIdentity(harness: string, cwd: string): Promise<{ id: string } | undefined>;
  registerAgent(
    opts: Readonly<{
      name: string;
      harness: string;
      cwd: string;
      pid: number;
      visibility: Visibility;
      tags: string[];
    }>,
  ): Promise<AgentIdentity>;
  updateAgent(
    id: string,
    patch: Partial<
      Pick<AgentIdentity, "name" | "visibility" | "status" | "tags" | "pid">
    >,
  ): Promise<AgentIdentity>;
  getRoom(id: string): Promise<Room | undefined>;
  joinRoom(roomId: string, agentId: string): Promise<Room>;
  createRoom(
    opts: Readonly<{
      name: string;
      type: RoomType;
      owner: string;
      description: string;
    }>,
  ): Promise<Room>;
  drainDelivery(agentId: string): Promise<DeliveryEvent[]>;
  init(): Promise<void>;
}

export declare function ensureProjectRoom(
  store: Readonly<CoreBridgeStoreAdapter>,
  agentId: string,
  cwd: string,
  pathStyle?: "posix" | "windows" | undefined,
): Promise<string>;

export declare function ensureRegistered<S extends CoreBridgeStoreAdapter>(
  opts: Readonly<{
    store: S;
    harness: string;
    cwd: string;
    defaultName: string;
    visibility?: Visibility | undefined;
    tags?: string[] | undefined;
    pid?: number | undefined;
    pathStyle?: "posix" | "windows" | undefined;
  }>,
): Promise<{ agentId: string; store: S; isNew: boolean }>;

export declare function drainAndFormat(
  store: Readonly<CoreBridgeStoreAdapter>,
  agentId: string,
): Promise<string[]>;

export interface CoreToolContext {
  readonly agentId: string;
  readonly harness: string;
  readonly cwd: string;
  readonly pid: number;
}

export type CoreWebUrlStatus =
  | { kind: "not_running" }
  | { kind: "pending" }
  | { kind: "ready"; url: string };

export declare function notMeshBacked(action: string): CoreToolActionResult;
export declare function tryMeshAction(
  verb: string,
  action: () => Promise<string>,
): Promise<CoreToolActionResult>;

export interface CoreToolDiscoveryAdapter {
  discover(options?: {
    backendName?: string | undefined;
    timeout?: number | undefined;
  }): Promise<
    readonly Readonly<{
      host: string;
      port: number;
      name: string;
      agentCount?: number | undefined;
    }>[]
  >;
  advertise(
    backendName: string,
    opts: Readonly<{
      name: string;
      port: number;
      adapter?: string;
      policy?: "full" | "name-only";
    }>,
  ): Promise<string>;
  stopAdvertising(id: string): Promise<void>;
}

export interface CoreToolNamingAdapter {
  setPetname(deviceHex: string, name: string): string;
  clearPetname(deviceHex: string): boolean;
  listPetnames(): Map<string, string>;
  setMachineName(name: string | undefined): Promise<string | undefined>;
  setPrincipalName(name: string | undefined): Promise<string | undefined>;
  namer(
    requesterId: string,
  ): Promise<
    (
      id: string,
      options?: Readonly<{
        selfName?: string | undefined;
        besideFullId?: boolean | undefined;
      }>,
    ) => string
  >;
}

export interface CoreToolStoreAdapter extends CoreBridgeStoreAdapter {
  getAgent(id: string): Promise<AgentIdentity | undefined>;
  listAgents(requesterId: string): Promise<AgentIdentity[]>;
  listRooms(requesterId: string): Promise<Room[]>;
  leaveRoom(roomId: string, agentId: string): Promise<void>;
  inviteToRoom(roomId: string, targetId: string, inviterId: string): Promise<void>;
  declineInvite(roomId: string, agentId: string, reason: string): Promise<void>;
  kickFromRoom(roomId: string, targetId: string, kickerId: string): Promise<void>;
  destroyRoom(roomId: string, agentId: string): Promise<void>;
  sendRoomMessage(
    roomId: string,
    from: string,
    content: string,
    options?: Readonly<CoreSendRoomMessageOptions>,
  ): Promise<CoreSentRoomMessage>;
  readRoomMessages(roomId: string, since?: string): Promise<RoomMessage[]>;
  sendDm(
    from: string,
    to: string,
    content: string,
    streamingBehavior?: StreamingBehavior,
  ): Promise<CoreSentDm>;

  addListener?: ((host: string, port: number, policy: string) => Promise<string>) | undefined;
  removeListener?: ((id: string) => Promise<void>) | undefined;
  listListeners?:
    | (() => readonly Readonly<{
        id: string;
        host: string;
        port: number;
        policy: string;
        isDefault: boolean;
      }>[])
    | undefined;
  getNetworkInterfaces?: (() => readonly NetworkInterface[]) | undefined;
  acceptConnection?: ((connectionId: string) => Promise<void>) | undefined;
  rejectConnection?: ((connectionId: string, reason: string) => Promise<void>) | undefined;
  listPendingConnections?:
    | (() => readonly Readonly<{
        connectionId: string;
        peerId: string;
        dataPort: number;
        name: string;
        fingerprint: string;
      }>[])
    | undefined;
  acceptRoomJoin?: ((roomPath: string, requesterId: string) => void) | undefined;
  rejectRoomJoin?:
    | ((roomPath: string, requesterId: string, reason?: string) => void)
    | undefined;
  listPendingRoomJoins?:
    | (() => readonly Readonly<{ roomPath: string; requesterId: string }>[])
    | undefined;
  acceptCapabilityRequest?:
    | ((
        requestId: string,
        options: Readonly<{
          expires: number;
          delegationsRemaining?: number;
          capability?: string;
        }>,
      ) => Promise<void>)
    | undefined;
  rejectCapabilityRequest?:
    | ((requestId: string, reason?: string) => Promise<void>)
    | undefined;
  listPendingCapabilityRequests?:
    | (() => readonly Readonly<CorePendingCapabilityRequest>[])
    | undefined;
  connectToRemote?: ((host: string, port: number) => Promise<void>) | undefined;
  setVisibility?:
    | ((level: MeshVisibility, adapter?: string) => Promise<void>)
    | undefined;
  getVisibility?: ((adapter?: string) => MeshVisibility) | undefined;
  addTrustedGateway?: ((deviceHex: string) => void) | undefined;
  removeTrustedGateway?: ((deviceHex: string) => void) | undefined;
  listTrustedGateways?: (() => readonly string[]) | undefined;
  addTrustedGatewayPrincipal?: ((deviceHex: string) => void) | undefined;
  removeTrustedGatewayPrincipal?: ((deviceHex: string) => void) | undefined;
  listTrustedGatewayPrincipals?: (() => readonly string[]) | undefined;
  addTrustedGatewayMachine?: ((deviceHex: string) => void) | undefined;
  removeTrustedGatewayMachine?: ((deviceHex: string) => void) | undefined;
  listTrustedGatewayMachines?: (() => readonly string[]) | undefined;
  listVerifiedMembers?: (() => readonly Readonly<CoreVerifiedMember>[]) | undefined;
  generateConnectionCode?:
    | ((options: Readonly<CoreGenerateConnectionCodeOptions>) => Promise<ConnectionCode>)
    | undefined;
  redeemConnectionCode?:
    | ((
        candidate: Readonly<ConnectionCode>,
        options: Readonly<CoreRedeemConnectionCodeOptions>,
      ) => Promise<CoreRedeemConnectionCodeResult>)
    | undefined;
  admitAgentForDm?:
    | ((bearerId: string, delegationsRemaining?: number) => Promise<CoreCapabilityTokenInput>)
    | undefined;
  presentDmGrant?:
    | ((counterpart: string, grant: CoreCapabilityToken) => Promise<void>)
    | undefined;
  revokeAgentDmAccess?:
    | ((bearerId: string) => Promise<{ readonly unreadable: number }>)
    | undefined;
  getUserPrincipalId?: (() => string | undefined) | undefined;
  getMachineId?: (() => string | undefined) | undefined;
  listAgentMachines?: (() => Promise<Map<string, string>>) | undefined;
  getPeerAgentCommsVersion?: ((deviceId: string) => string | undefined) | undefined;
  getPeerCcPeerVersion?: ((deviceId: string) => string | undefined) | undefined;
  getPeerWireMeshCoreVersion?: ((deviceId: string) => string | undefined) | undefined;
  getCcPeerVersion?: (() => string | undefined) | undefined;
  queryVersion?:
    | ((deviceId: string) => Promise<{ version: string } | { error: string }>)
    | undefined;
  lanWebUis?:
    | Readonly<{ list: () => readonly Readonly<CoreLanWebUiEntry>[] }>
    | undefined;
  agentDetailsExchange?:
    | Readonly<{
        refresh: (
          agents: readonly Readonly<AgentIdentity>[],
          requesterId: string,
        ) => void;
        cached: (
          agentId: string,
        ) =>
          | Readonly<{ cwd: string; rooms: readonly Readonly<{ path: string }>[] }>
          | undefined;
      }>
    | undefined;
  meshGraph?: (() => CoreMeshGraph) | undefined;
  meshTrace?:
    | ((
        target: string,
        timeoutMs?: number,
      ) => Promise<
        Readonly<{
          rttMs: number;
          local: Readonly<{ relayed: boolean; hubAddress?: string | undefined }>;
          remote?:
            | Readonly<{ relayed: boolean; hubAddress?: string | undefined }>
            | undefined;
          outcome: Readonly<CoreManageOutcome>;
        }>
      >)
    | undefined;
}

export interface CoreCommsToolDeps {
  readonly store: CoreToolStoreAdapter;
  readonly discovery: CoreToolDiscoveryAdapter | undefined;
  readonly naming: CoreToolNamingAdapter | undefined;
  readonly getWebUrlStatus: (() => CoreWebUrlStatus) | undefined;
  readonly getNewerVersionIfAny: (() => string | undefined) | undefined;
  readonly getUnreadableLedgerEntries: (() => number) | undefined;
  readonly getStalledLedgerLogs:
    | (() => readonly Readonly<CoreStalledLedgerLog>[])
    | undefined;
  readonly fetchPgpPublicKeyByFingerprint: (fingerprint: string) => Promise<string>;
  readonly ownVersion: string;
  readonly wireMeshCoreVersion: string;
  readonly homeDir: string;
}

export declare function handleCommsToolAction(
  deps: Readonly<CoreCommsToolDeps>,
  ctx: Readonly<CoreToolContext>,
  action: CommsAction,
): Promise<CoreToolActionResult>;

// ---------------------------------------------------------------------------
// Wave 5A (#512) — MCP JSON-RPC handler declarations
// ---------------------------------------------------------------------------

export interface McpToolContent {
  readonly type: "text";
  readonly text: string;
}

export interface McpToolCallResult {
  readonly content: readonly McpToolContent[];
  readonly isError?: boolean | undefined;
}

export interface McpToolExtra {
  readonly signal: AbortSignal;
  readonly requestId: string | number;
}

export interface McpToolRegistration {
  readonly name: string;
  readonly title?: string | undefined;
  readonly description?: string | undefined;
  readonly inputSchema: Record<string, unknown>;
  readonly handler: (
    arguments_: Record<string, unknown>,
    extra: McpToolExtra,
  ) => McpToolCallResult | Promise<McpToolCallResult>;
}

export interface McpServerCapabilities {
  readonly tools?: { readonly listChanged?: boolean | undefined } | undefined;
  readonly experimental?: Readonly<Record<string, unknown>> | undefined;
}

export interface McpServerConfig {
  readonly name: string;
  readonly version: string;
  readonly instructions?: string | undefined;
  readonly capabilities?: McpServerCapabilities | undefined;
  readonly tools: readonly McpToolRegistration[];
  readonly maxBufferBytes?: number | undefined;
  readonly writeLine: (line: string) => void;
}

export interface McpHandler {
  feedChunk(chunk: Uint8Array): Promise<void>;
  handleLine(line: string): Promise<void>;
  finishStream(): Promise<void>;
  sendNotification(method: string, params?: unknown): void;
  sendClaudeChannelNotification(
    content: string,
    meta?: Readonly<Record<string, unknown>>,
  ): void;
  isInitialized(): boolean;
  inFlightCount(): number;
}

export interface McpErrorCodes {
  readonly ParseError: number;
  readonly InvalidRequest: number;
  readonly MethodNotFound: number;
  readonly InvalidParams: number;
  readonly InternalError: number;
}

export declare const MCP_JSONRPC_VERSION: string;
export declare const MCP_LATEST_PROTOCOL_VERSION: string;
export declare const MCP_SUPPORTED_PROTOCOL_VERSIONS: readonly string[];
export declare const MCP_STDIO_DEFAULT_MAX_BUFFER_BYTES: number;
export declare const MCP_ERROR_CODES: McpErrorCodes;

export declare function createMcpHandler(
  config: Readonly<McpServerConfig>,
): McpHandler;

export type CoreListenerPolicy = "full" | "observe" | "rooms-only" | "gateway";

export interface CoreConnectionHandle {
  readonly id: string;
  readonly policy?: CoreListenerPolicy | undefined;
}

export interface MeshNodeOptionsInput {
  readonly coordinatorPort?: number | undefined;
  readonly hubUrl?: string | undefined;
  readonly roomJoinApprovalTimeoutMs?: number | undefined;
  readonly presenceStaleAfterMs?: number | undefined;
  readonly firstContactPort?: number | undefined;
  readonly coordinatorClaimWaitMs?: number | undefined;
  readonly pendingConnectionTimeoutMs?: number | undefined;
}

export interface CoreAgentSelfAdvert {
  name: string;
  harness: string;
  cwd: string;
  pid: number;
  startedAt: string;
  tags: string[];
  subscribedRooms: string[];
  membership?: string;
  machine?: string;
  machineName?: string;
  principalName?: string;
}

export interface InitStartPlan {
  readonly run: boolean;
  readonly hubUrl?: string | undefined;
}

export interface ShutdownStartPlan {
  readonly run: boolean;
  readonly farewellPatch?: MeshStatePatch | undefined;
}

export interface WasmMeshNodeHandle {
  peerId(): string;
  setPeerId(peerId: string): void;
  startedAt(): string;
  coordinatorPort(): number;
  hubUrl(): string | undefined;
  roomJoinApprovalTimeoutMs(): number;
  presenceStaleAfterMs(): number;
  firstContactPort(): number | undefined;
  coordinatorClaimWaitMs(): number;
  pendingConnectionTimeoutMs(): number;
  setTransportAttached(attached: boolean): void;
  requireTransport(): void;
  setIdentityAttached(
    attached: boolean,
    userPrincipalId?: string,
    machineId?: string,
  ): void;
  requireIdentity(): void;
  isConnected(isCoordinator: boolean, hasCoordinatorConnection: boolean): boolean;
  wantsHubSession(
    visibility: Visibility | undefined,
    hasAnyTrust: boolean,
  ): boolean;
  selfAgentAdvert(
    agent: Readonly<AgentIdentity> | undefined,
    groupFields: Readonly<{
      membership?: string | undefined;
      machine?: string | undefined;
      machineName?: string | undefined;
      principalName?: string | undefined;
    }>,
  ): CoreAgentSelfAdvert | undefined;
  beginInit(): InitStartPlan;
  buildSelfPeerInfo(dataPort: number): PeerInfo;
  beginShutdown(hasSelfAgent: boolean): ShutdownStartPlan;
  isShutDown(): boolean;
}

export type QuarantineDecision =
  | { readonly kind: "stop" }
  | { readonly kind: "routeLocalRequest" }
  | { readonly kind: "respondOkAndContinue" }
  | { readonly kind: "promoteAndIntroduce"; readonly dataPort: number }
  | {
      readonly kind: "holdForApproval";
      readonly dataPort: number;
      readonly name: string;
      readonly fingerprint: string;
      readonly timeoutMs: number;
    }
  | { readonly kind: "refuseNotApprovedAndClose" };

export interface TransportEventTargets<
  THandle = CoreConnectionHandle,
  TRevocation = unknown,
  TFrame = CoreCoordinatorFrame,
> {
  peerLifecycle: Readonly<{
    handleDataMessage: (
      handle: Readonly<THandle>,
      msg: MeshMessage,
    ) => Promise<void>;
    handlePeerConnected: (
      handle: Readonly<THandle>,
      info: Readonly<PeerInfo>,
    ) => Promise<void>;
    handlePeerDisconnected: (handle: Readonly<THandle>) => void;
    handleIntroduction: (
      handle: Readonly<THandle>,
      msg: Readonly<{ peerId: string; dataPort: number }>,
    ) => Promise<void>;
    handlePeerList: (peers: readonly PeerInfo[]) => void;
    handlePeerJoined: (peer: Readonly<PeerInfo>) => void;
    handleBecomeCoordinator: (peerList: readonly PeerInfo[]) => Promise<void>;
    handlePeerUnreachable: (peer: Readonly<PeerInfo>) => void;
  }>;
  connectionApproval: Readonly<{
    handleConnectionRequest: (
      handle: Readonly<THandle>,
      info: Readonly<{
        peerId: string;
        dataPort: number;
        name: string;
        fingerprint: string;
      }>,
    ) => void;
  }>;
  deliveryEngine: Readonly<{
    handleRevocationAnnounce: (entry: TRevocation) => Promise<void>;
    handlePresenceAdvert: (agentId: string, status: AgentStatus) => void;
  }>;
  roomProtocol: Readonly<{
    flushPendingRoomRequests: (deviceHex: string) => Promise<void>;
  }>;
  coordinatorRole: Readonly<{
    handleClaim: (
      handle: Readonly<THandle>,
      frame: Readonly<TFrame>,
    ) => Promise<void>;
    announceTo: (handle: Readonly<THandle>) => Promise<void>;
  }>;
  reportError: (error: unknown) => void;
}

export interface TransportEventsDispatch<
  THandle = CoreConnectionHandle,
  TRevocation = unknown,
  TFrame = CoreCoordinatorFrame,
> {
  onMessage: (handle: Readonly<THandle>, message: MeshMessage) => void;
  onPeerConnected: (
    handle: Readonly<THandle>,
    info: Readonly<PeerInfo>,
  ) => void;
  onPeerDisconnected: (handle: Readonly<THandle>) => void;
  onError: (error: unknown) => void;
  onIntroduction: (
    handle: Readonly<THandle>,
    msg: Readonly<{ peerId: string; dataPort: number }>,
  ) => void;
  onConnectionRequest: (
    handle: Readonly<THandle>,
    info: Readonly<{
      peerId: string;
      dataPort: number;
      name: string;
      fingerprint: string;
    }>,
  ) => void;
  onPeerList: (peers: readonly PeerInfo[]) => void;
  onPeerJoined: (peer: Readonly<PeerInfo>) => void;
  onBecomeCoordinator: (peerList: readonly PeerInfo[]) => void;
  onRevocationAnnounce: (entry: TRevocation) => void;
  onCoordinatorClaim: (
    handle: Readonly<THandle>,
    frame: Readonly<TFrame>,
  ) => void;
  onElectionSessionEnrolled: (handle: Readonly<THandle>) => void;
  onPeerUnreachable: (peer: Readonly<PeerInfo>) => void;
  onDeviceReachable: (deviceHex: string) => void;
  onPresenceAdvert: (handle: Readonly<THandle>, status: AgentStatus) => void;
}

export declare const DEFAULT_COORDINATOR_PORT: number;
export declare const DEVICE_ID_BYTE_LENGTH: number;
export declare const DEFAULT_PENDING_CONNECTION_TIMEOUT_MS: number;

export declare function createMeshNode(
  host: Readonly<HostAdapter>,
  options?: Readonly<MeshNodeOptionsInput>,
): WasmMeshNodeHandle;

export declare function parseListenerPolicy(
  policy: string,
): CoreListenerPolicy;

export declare function requireMeshGraph<TGraph>(
  transport: Readonly<{ readonly meshGraph?: (() => TGraph) | undefined }>,
): TGraph;

export declare function requireMeshTrace<TTrace>(
  transport: Readonly<{
    readonly meshTrace?:
      | ((target: string, timeoutMs?: number) => Promise<TTrace>)
      | undefined;
  }>,
  target: string,
  timeoutMs?: number,
): Promise<TTrace>;

export declare function decideQuarantinedFrame(
  shutDown: boolean,
  approved: boolean,
  command: unknown,
  timeoutMs: number,
): QuarantineDecision;

export declare function transportEventTarget(
  eventName: string,
): string | undefined;

export declare function createTransportEvents<
  THandle = CoreConnectionHandle,
  TRevocation = unknown,
  TFrame = CoreCoordinatorFrame,
>(
  store: Readonly<TransportEventTargets<THandle, TRevocation, TFrame>>,
): TransportEventsDispatch<THandle, TRevocation, TFrame>;
"#
        .to_owned()
}

fn protocol_js(package: &Package<'_>) -> String {
    let glue = package.glue;
    format!(
        r##"import "#init";
import * as wasm from "./{glue}.js";

export * from "./schemas.js";
export * from "./core.js";

export function protocolConstants() {{
  return wasm.protocolConstants();
}}

export function parseRoomMessageEnvelope(value) {{
  return wasm.parseRoomMessageEnvelope(value);
}}

export function parseDmMessageEnvelope(value) {{
  return wasm.parseDmMessageEnvelope(value);
}}

export function parseSessionHandoffPointer(value) {{
  return wasm.parseSessionHandoffPointer(value);
}}

export function parseIdentitySlotRef(value) {{
  return wasm.parseIdentitySlotRef(value);
}}

export function parseDeliveryEventEnvelope(value) {{
  return wasm.parseDeliveryEventEnvelope(value);
}}

export function roomMessageToProjection(msg, read = false) {{
  return wasm.roomMessageToProjection(msg, read);
}}

export function projectionToRoomMessage(projection) {{
  return wasm.projectionToRoomMessage(projection);
}}

export function dmMessageToProjection(msg, read = false) {{
  return wasm.dmMessageToProjection(msg, read);
}}

export function projectionToDmMessage(projection) {{
  return wasm.projectionToDmMessage(projection);
}}

export function redactionRuleBundle() {{
  return wasm.redactionRuleBundle();
}}
"##
    )
}

fn protocol_dts() -> String {
    r#"import type { MessageDelivery, StreamingBehavior } from "./schemas.js";

export * from "./schemas.js";
export * from "./core.js";

export interface ProtocolConstants {
  readonly extensionSchemaUrl: string;
  readonly harnessExtensionId: string;
  readonly deliveryEventCustomType: string;
  readonly handoffPointerCustomType: string;
}

export interface SessionHandoffPointer {
  agent_session_id: string;
  stream_id?: string | undefined;
  harness?: string | undefined;
  target_peer_id?: string | undefined;
  room?: string | undefined;
  created_at: string;
}

export interface IdentitySlotRef {
  harness: string;
  cwd: string;
  agent_session_id?: string | undefined;
  stream_id?: string | undefined;
}

export interface RoomMessageEnvelope {
  id: string;
  from: string;
  room: string;
  content: string;
  timestamp: string;
  replyTo?: string | undefined;
  readBy: string[];
  streamingBehavior?: StreamingBehavior | undefined;
  agentSessionId?: string | undefined;
  streamId?: string | undefined;
}

export interface DmMessageEnvelope {
  id: string;
  from: string;
  to: string;
  content: string;
  timestamp: string;
  readBy: string[];
  streamingBehavior?: StreamingBehavior | undefined;
  agentSessionId?: string | undefined;
  streamId?: string | undefined;
}

export interface DeliveryEventEnvelope {
  type: string;
  message_id: string;
  agent: string;
  room?: string | undefined;
  delivery: MessageDelivery;
  agent_session_id?: string | undefined;
  stream_id?: string | undefined;
}

export interface InterAgentMessageProjection {
  kind: string;
  from_stream_id: string | null;
  to_stream_id: string | null;
  priority: string | null;
  trigger_turn: boolean;
  content: string;
  read: boolean;
  annotations: Record<string, string>;
}

export interface RedactionRuleSpec {
  id: string;
  description: string;
  pattern: string;
  replacement: string;
  target_fields: string[];
}

export declare function protocolConstants(): ProtocolConstants;
export declare function parseRoomMessageEnvelope(value: unknown): RoomMessageEnvelope;
export declare function parseDmMessageEnvelope(value: unknown): DmMessageEnvelope;
export declare function parseSessionHandoffPointer(value: unknown): SessionHandoffPointer;
export declare function parseIdentitySlotRef(value: unknown): IdentitySlotRef;
export declare function parseDeliveryEventEnvelope(value: unknown): DeliveryEventEnvelope;
export declare function roomMessageToProjection(
  msg: Readonly<RoomMessageEnvelope>,
  read?: boolean,
): InterAgentMessageProjection;
export declare function projectionToRoomMessage(
  projection: Readonly<InterAgentMessageProjection>,
): RoomMessageEnvelope;
export declare function dmMessageToProjection(
  msg: Readonly<DmMessageEnvelope>,
  read?: boolean,
): InterAgentMessageProjection;
export declare function projectionToDmMessage(
  projection: Readonly<InterAgentMessageProjection>,
): DmMessageEnvelope;
export declare function redactionRuleBundle(): RedactionRuleSpec[];
"#
    .to_owned()
}
