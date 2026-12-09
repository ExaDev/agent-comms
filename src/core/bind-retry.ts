/**
 * Bind-retry backoff and pure errno classification for WireMeshTransport,
 * delegated to the Rust/Wasm core module (`generated/`).
 */

import * as generatedCore from "../../generated/core.js";

export const BECOME_COORDINATOR_BIND_RETRIES =
  generatedCore.BECOME_COORDINATOR_BIND_RETRIES;
export const BECOME_COORDINATOR_BIND_RETRY_DELAY_MS =
  generatedCore.BECOME_COORDINATOR_BIND_RETRY_DELAY_MS;

function errorDetails(error: unknown): {
  code: string | undefined;
  message: string;
} {
  const code =
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    typeof error.code === "string"
      ? error.code
      : undefined;
  const message = error instanceof Error ? error.message : String(error);
  return { code, message };
}

/** Whether an error is a port-already-bound failure. */
export function isAddrInUse(error: unknown): boolean {
  const { code, message } = errorDetails(error);
  return generatedCore.isAddrInUse(code, message);
}

/** Whether an error is a nothing-is-listening dial failure. */
export function isConnectionRefused(error: unknown): boolean {
  const { code, message } = errorDetails(error);
  return generatedCore.isConnectionRefused(code, message);
}

/** Retries `attempt` while it keeps rejecting with an EADDRINUSE-shaped error. */
export async function retryOnAddrInUse<T>(
  attempt: () => Promise<T>,
  retries: number,
  delayMs: number,
): Promise<T> {
  for (let tryNumber = 0; ; tryNumber++) {
    try {
      return await attempt();
    } catch (error) {
      if (!isAddrInUse(error) || tryNumber >= retries) throw error;
      await new Promise<void>((resolve) => {
        setTimeout(resolve, delayMs);
      });
    }
  }
}
