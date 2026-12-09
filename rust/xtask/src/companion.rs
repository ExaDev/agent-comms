//! Companion generator writing `generated/schemas.{js,d.ts}` and `generated/core.{js,d.ts}`.

use std::fs;
use std::path::Path;

use agent_comms_core::bind_retry::{
    BECOME_COORDINATOR_BIND_RETRIES, BECOME_COORDINATOR_BIND_RETRY_DELAY_MS,
};
use agent_comms_core::display_name::SHORT_ID_LENGTH;
use agent_comms_core::gossip_extensions::{
    AGENT_SELF_GOSSIP_KEY, DEFAULT_PRESENCE_STALE_AFTER_MS, HOSTED_ROOMS_GOSSIP_KEY,
    PRESENCE_GOSSIP_KEY, PRESENCE_READVERTISE_INTERVAL_MS,
};
use agent_comms_core::mesh_store_shared::{
    COORDINATOR_HOST, DEFAULT_HUB_URL, DM_SEND_GRANT_LIFETIME_MS, HUB_URL_ENV_VAR,
    MAX_PENDING_ROOM_REQUESTS_PER_MEMBER, MAX_QUEUED_DELIVERIES_PER_AGENT,
    PENDING_ROOM_REQUEST_TTL_MS, ROOM_TOKEN_LIFETIME_MS,
};
use agent_comms_core::request_timeouts::{
    APPROVAL_RESPONSE_GRACE_MS, ROOM_JOIN_APPROVAL_TIMEOUT_MS, ROOM_REQUEST_TIMEOUT_MS,
};
use agent_comms_core::room_wire_extensions::{INVITER_AGENT_EXT_KEY, ROOM_STATE_EXT_KEY};
use agent_comms_core::web_access::{
    ACCESS_COOKIE_PREFIX, ACCESS_QUERY_PARAM, HOSTED_DASHBOARD_ORIGIN, LOOPBACK_HOST, WEB_HOST_ENV,
};
use agent_comms_core::wire_protocol::{DOMAIN, FRAME_SCOPE_KIND, FRAME_VERB, PROTOCOL_VERSION};
use agent_comms_types::MAX_DISPLAY_NAME_LENGTH;
use agent_comms_types::schemas::{
    SCHEMAS, definitions_schema, enumerations, json_schema_of, options_of, typescript,
};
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
    )
}

fn core_dts() -> String {
    r#"import type {
  AgentStatus,
  CommsAction,
  DeliveryEvent,
  MeshMessage,
  NetworkInterface,
  Room,
  RoomMessage,
  RoomType,
  SerialisedState,
  StandardSchemaV1,
  StreamingBehavior,
  TransientSendFailure,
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
"#
    .to_owned()
}
