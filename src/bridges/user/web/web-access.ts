/**
 * Network exposure policy for the bridge web server (agent-comms#346).
 * Pure address/URL/header classification and request authorisation delegate to
 * the Rust/Wasm core module (`generated/`); OS interface reading, ticket
 * consumption and the hosted dashboard's session lookup stay at the Node boundary.
 */

import * as crypto from "node:crypto";
import * as net from "node:net";
import * as os from "node:os";
import * as generatedCore from "../../../../generated/core.js";
import type { NetworkInterface } from "../../../../generated/schemas.js";
import { HOSTED_DASHBOARD_ORIGIN } from "./hosted-dashboard.js";
import { EVENTS_PATH } from "./event-stream.js";
import { presentedSession, presentedTicket } from "./web-pairing.js";

export const ACCESS_QUERY_PARAM = generatedCore.ACCESS_QUERY_PARAM;
export const accessCookieName = generatedCore.accessCookieName;
export const canonicalAddress = generatedCore.canonicalAddress;
export const isLoopbackAddress = generatedCore.isLoopbackAddress;
export const isWildcardHost = generatedCore.isWildcardHost;
export const localWebUrl = generatedCore.localWebUrl;
export const LOOPBACK_HOST = generatedCore.LOOPBACK_HOST;
export const requiresAccessToken = generatedCore.requiresAccessToken;
export const tokensMatch = generatedCore.tokensMatch;
export const urlHost = generatedCore.urlHost;
export const WEB_HOST_ENV = generatedCore.WEB_HOST_ENV;

/** Cookie prefix without the trailing `_<port>` suffix. */
export const ACCESS_COOKIE_PREFIX = "agent_comms_web_token";

const ACCESS_TOKEN_BYTES = 32;
const HTTP_DEFAULT_PORT = 80;
const HTTP_FORBIDDEN = 403;
const INTERFACE_CACHE_MS = 5000;
const LOOPBACK_HOSTNAMES = ["localhost", LOOPBACK_HOST, "::1"];

/** Whether an Origin header names the hosted dashboard's origin. */
export function isHostedDashboardOrigin(origin: string | undefined): boolean {
  if (origin === undefined) return false;
  try {
    return generatedCore.isHostedDashboardOrigin(new URL(origin).origin);
  } catch {
    return false;
  }
}

/**
 * Resolves the address the web server binds: explicit flag, then env, else loopback.
 */
export function resolveWebBindHost(
  explicit: string | undefined,
  env: NodeJS.ProcessEnv,
): string {
  const envHost = env[WEB_HOST_ENV];
  return generatedCore.resolveWebBindHost(
    explicit,
    envHost === undefined ? undefined : { [WEB_HOST_ENV]: envHost },
  );
}

export function generateAccessToken(): string {
  return crypto.randomBytes(ACCESS_TOKEN_BYTES).toString("hex");
}

function cachedFor<T>(compute: () => T): () => T {
  let cached: { readonly value: T; readonly expires: number } | undefined;
  return () => {
    const now = Date.now();
    if (cached === undefined || now >= cached.expires) {
      cached = { value: compute(), expires: now + INTERFACE_CACHE_MS };
    }
    return cached.value;
  };
}

function readInterfaceAddresses(): ReadonlySet<string> {
  const addresses = new Set<string>();
  for (const entries of Object.values(os.networkInterfaces())) {
    for (const entry of entries ?? []) {
      addresses.add(canonicalAddress(entry.address));
    }
  }
  return addresses;
}

/** The addresses of this machine's own network interfaces. */
export const ownInterfaceAddresses: () => ReadonlySet<string> = cachedFor(
  readInterfaceAddresses,
);

export interface AccessPolicy {
  readonly token: string | undefined;
  readonly bindHost: string;
  port: number;
  readonly localClientAddresses: () => ReadonlySet<string>;
  /** The tickets the pairing exchange issued; one admits one hosted event stream. */
  readonly tickets?:
    | Readonly<{ consume: (presented: string | undefined) => boolean }>
    | undefined;
  /** The sessions of the open hosted event streams; one admits the hosted dashboard's actions and reads. */
  readonly sessions?:
    Readonly<{ check: (presented: string | undefined) => boolean }> | undefined;
}

export interface AccessRequest {
  readonly method: string;
  readonly url: string;
  readonly remoteAddress: string | undefined;
  readonly headers: Readonly<Record<string, string | string[] | undefined>>;
}

export type AccessDecision =
  | { readonly kind: "allow" }
  | { readonly kind: "deny"; readonly status: number; readonly message: string }
  | {
      readonly kind: "exchange";
      readonly status: number;
      readonly cookie: string;
      readonly location: string;
    };

function normaliseHeaders(
  headers: AccessRequest["headers"],
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(headers)) {
    const lower = k.toLowerCase();
    if (typeof v === "string") out[lower] = v;
    else if (Array.isArray(v) && v[0] !== undefined) out[lower] = v[0];
  }
  return out;
}

function readAllowedHostnames(bindHost: string): Set<string> {
  const names = new Set<string>(LOOPBACK_HOSTNAMES);
  if (isWildcardHost(bindHost)) {
    for (const address of ownInterfaceAddresses()) names.add(address);
  } else {
    names.add(bindHost.toLowerCase());
  }
  const machine = os
    .hostname()
    .toLowerCase()
    .replace(/\.local$/, "");
  names.add(machine);
  names.add(`${machine}.local`);
  return names;
}

const hostnameSets = new Map<string, () => ReadonlySet<string>>();

function allowedHostnames(bindHost: string): ReadonlySet<string> {
  let read = hostnameSets.get(bindHost);
  if (read === undefined) {
    read = cachedFor(() => readAllowedHostnames(bindHost));
    hostnameSets.set(bindHost, read);
  }
  return read();
}

function canonicalAddressOrName(hostname: string): string {
  return net.isIP(hostname) === 0 ? hostname : canonicalAddress(hostname);
}

function parseAuthority(
  authority: string,
): { hostname: string; port: number } | undefined {
  let parsed: URL;
  try {
    parsed = new URL(`http://${authority}`);
  } catch {
    return undefined;
  }
  const hostname = canonicalAddressOrName(
    parsed.hostname.replace(/^\[|\]$/g, "").toLowerCase(),
  );
  const port = parsed.port === "" ? HTTP_DEFAULT_PORT : Number(parsed.port);
  return { hostname, port };
}

function hostHeaderAllowed(
  policy: Readonly<AccessPolicy>,
  headers: Readonly<Record<string, string>>,
): boolean {
  const host = headers.host;
  if (host === undefined) return false;
  const authority = parseAuthority(host);
  if (authority === undefined) return false;
  if (authority.port !== policy.port) return false;
  return allowedHostnames(policy.bindHost).has(authority.hostname);
}

/** True for a client on this machine: loopback or one of its own interfaces. */
export function isOwnClient(
  policy: Readonly<AccessPolicy>,
  remoteAddress: string | undefined,
): boolean {
  if (remoteAddress === undefined) return false;
  return generatedCore.isOwnClient(
    remoteAddress,
    Array.from(policy.localClientAddresses()),
  );
}

/**
 * Decides whether an incoming HTTP or WebSocket upgrade request may proceed.
 */
export function authorise(
  policy: Readonly<AccessPolicy>,
  request: AccessRequest,
): AccessDecision {
  const headers = normaliseHeaders(request.headers);
  const forwardedHeaders: Record<string, string> = { ...headers };
  const allowedHosts = allowedHostnames(policy.bindHost);
  const fallbackAuthorityHost = urlHost(
    isWildcardHost(policy.bindHost)
      ? LOOPBACK_HOST
      : canonicalAddress(policy.bindHost),
  );

  if (forwardedHeaders.host !== undefined) {
    const auth = parseAuthority(forwardedHeaders.host);
    if (auth !== undefined) {
      if (
        auth.port === policy.port &&
        net.isIP(auth.hostname) === 0 &&
        auth.hostname !== "localhost" &&
        allowedHosts.has(auth.hostname)
      ) {
        forwardedHeaders.host = `${fallbackAuthorityHost}:${String(auth.port)}`;
      }
    }
  }

  if (forwardedHeaders.origin !== undefined) {
    try {
      const originUrl = new URL(forwardedHeaders.origin);
      const auth = parseAuthority(originUrl.host);
      if (originUrl.protocol === "http:" && auth !== undefined) {
        if (
          auth.port === policy.port &&
          net.isIP(auth.hostname) === 0 &&
          auth.hostname !== "localhost" &&
          allowedHosts.has(auth.hostname)
        ) {
          forwardedHeaders.origin = `http://${fallbackAuthorityHost}:${String(auth.port)}`;
        }
      }
    } catch {
      /* leave malformed origin for wasmAuthorise to deny */
    }
  }

  const ownClient = isOwnClient(policy, request.remoteAddress);
  let acceptedTicket: string | undefined;
  let acceptedSession: string | undefined;
  const originHeader = headers.origin;
  if (
    originHeader !== undefined &&
    isHostedDashboardOrigin(originHeader) &&
    ownClient &&
    hostHeaderAllowed(policy, headers) &&
    headers.upgrade === undefined
  ) {
    // A ticket is spent only by the one request it admits: a hosted event stream.
    const method = request.method.toUpperCase();
    if (method === "GET" && pathOf(request.url) === EVENTS_PATH) {
      const candidate = presentedTicket(request.headers);
      if (policy.tickets?.consume(candidate) === true) {
        acceptedTicket = candidate;
      }
    } else if (method !== "OPTIONS") {
      const candidate = presentedSession(request.headers);
      if (policy.sessions?.check(candidate) === true) {
        acceptedSession = candidate;
      }
    }
  }

  // Hosted origin check inside wasmAuthorise expects exact HOSTED_DASHBOARD_ORIGIN; normalize canonical origin if valid.
  if (originHeader !== undefined && isHostedDashboardOrigin(originHeader)) {
    forwardedHeaders.origin = HOSTED_DASHBOARD_ORIGIN;
  }

  const decision = generatedCore.authorise(
    {
      bindHost: policy.bindHost,
      port: policy.port,
      token: policy.token,
      acceptedTicket,
      acceptedSession,
      localClientAddresses: Array.from(policy.localClientAddresses()),
    },
    {
      method: request.method,
      url: request.url,
      headers: forwardedHeaders,
      remoteAddress: request.remoteAddress ?? "",
    },
  );

  if (decision.kind === "deny" && decision.status === HTTP_FORBIDDEN) {
    return {
      kind: "deny",
      status: HTTP_FORBIDDEN,
      message: !hostHeaderAllowed(policy, headers)
        ? "Forbidden host"
        : "Forbidden origin",
    };
  }
  return decision;
}

/** The path of a request target, without its query. */
function pathOf(url: string): string {
  const query = url.indexOf("?");
  return query === -1 ? url : url.slice(0, query);
}

/** Builds clickable LAN URLs (with `?token=...`), backed by `generated/core.js`. */
export function accessUrls(
  policy: Readonly<AccessPolicy> & { readonly token: string },
  interfaces: () => NodeJS.Dict<
    os.NetworkInterfaceInfo[]
  > = os.networkInterfaces,
): string[] {
  const flattened: NetworkInterface[] = [];
  for (const [name, entries] of Object.entries(interfaces())) {
    for (const entry of entries ?? []) {
      flattened.push({
        name,
        address: entry.address,
        family: entry.family,
        internal: entry.internal,
      });
    }
  }
  return generatedCore.accessUrls(
    {
      bindHost: policy.bindHost,
      port: policy.port,
      token: policy.token,
    },
    flattened,
  );
}
