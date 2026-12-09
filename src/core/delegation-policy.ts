/**
 * Issuer-side delegation policy (agent-comms#163), delegated to the Rust/Wasm
 * core module (`generated/`).
 */

import { resolveDelegationsRemaining as wasmResolveDelegationsRemaining } from "../../generated/core.js";

/**
 * One issuer's non-delegable policy: `nonDelegable` is the default set of
 * capability verbs never redelegated; `perAgentOverrides` replaces that default
 * per bearer (device-id hex).
 */
export interface DelegationPolicy {
  readonly nonDelegable: ReadonlySet<string>;
  readonly perAgentOverrides?: ReadonlyMap<string, ReadonlySet<string>>;
}

export function resolveDelegationsRemaining(
  policy: Readonly<DelegationPolicy>,
  capability: string,
  bearer: string,
  requested: number,
): number;
export function resolveDelegationsRemaining(
  policy: Readonly<DelegationPolicy>,
  capability: string,
  bearer: string,
  requested: undefined,
): undefined;
export function resolveDelegationsRemaining(
  policy: Readonly<DelegationPolicy>,
  capability: string,
  bearer: string,
  requested: number | undefined,
): number | undefined {
  const perAgentOverrides =
    policy.perAgentOverrides === undefined
      ? undefined
      : Object.fromEntries(
          Array.from(policy.perAgentOverrides.entries(), ([id, verbs]) => [
            id,
            Array.from(verbs),
          ]),
        );
  return wasmResolveDelegationsRemaining(
    {
      nonDelegable: Array.from(policy.nonDelegable),
      ...(perAgentOverrides !== undefined && { perAgentOverrides }),
    },
    capability,
    bearer,
    requested,
  );
}
