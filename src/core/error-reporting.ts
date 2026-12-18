/**
 * Default sink for a mesh store's error channel. Classification and formatting
 * delegate to the Rust/Wasm core module (`generated/`); createMeshErrorReporter
 * preserves deduplication and stderr emission here.
 */

import {
  describeMeshError as wasmDescribeMeshError,
  formatMeshError as wasmFormatMeshError,
} from "../../generated/core.js";
import { UnusableIdentityRecordError } from "./issuer-identity-file.js";
import { errnoCode, PeerLinkError } from "./peer-link-error.js";

/** A mesh error as a person should read it. */
export interface DescribedMeshError {
  key: string;
  message: string;
}

function toMeshErrorCause(error: Readonly<Error>): unknown {
  if (error instanceof PeerLinkError) {
    const causeError = error.cause;
    const causeMsg =
      causeError instanceof Error ? causeError.message : String(causeError);
    const code = errnoCode(error);
    const inner =
      code !== undefined
        ? { kind: "errno", code, message: causeMsg }
        : { kind: "error", message: causeMsg };
    return {
      kind: "peer-link",
      action: error.action,
      peerId: error.peerId,
      ...(error.port !== undefined && { port: error.port }),
      cause: inner,
    };
  }
  if (error instanceof UnusableIdentityRecordError) {
    return {
      kind: "identity-unusable",
      path: error.file,
      message: error.message,
    };
  }
  const code = errnoCode(error);
  if (code !== undefined) {
    return { kind: "errno", code, message: error.message };
  }
  return { kind: "error", message: error.message };
}

/** Recognises mesh failures with a known meaning and usual remedy. */
export function describeMeshError(
  error: Readonly<Error>,
): DescribedMeshError | undefined {
  return wasmDescribeMeshError(toMeshErrorCause(error));
}

/** The single line a mesh error is reported as. */
export function formatMeshError(error: Readonly<Error>): string {
  return wasmFormatMeshError(
    describeMeshError(error)?.message ?? error.message,
  );
}

/** Builds the handler a bridge assigns to `store.onError`. */
export function createMeshErrorReporter(
  write: (line: string) => void = (line) => {
    process.stderr.write(line);
  },
): (error: Error) => void {
  const reported = new Set<string>();
  return (error) => {
    const described = describeMeshError(error);
    if (described !== undefined) {
      if (reported.has(described.key)) return;
      reported.add(described.key);
    }
    write(formatMeshError(error));
  };
}
