import * as generatedCore from "../../generated/core.js";
import { nodeHost } from "./node-host.js";

/** The environment default for the mesh's persistent keys, trust and ledgers. */
export const DATA_DIR_ENV_VAR = generatedCore.DATA_DIR_ENV_VAR;

export interface DataDirectoryLocation {
  /** Absolute base directory for all persistent mesh data, including the shared account and machine keys. Overrides the environment default and any legacy slot-only dir. */
  dataDir?: string;
}

/** Explicit directory first, then the environment setting, then the existing home-directory default. Blank environment values are treated as unset. Non-absolute directories are rejected. */
export function resolveDataDir(
  options: Readonly<{
    dir?: string | undefined;
    env?: Readonly<Record<string, string | undefined>>;
  }> = {},
): string {
  return generatedCore.resolveDataDir(nodeHost, options);
}
