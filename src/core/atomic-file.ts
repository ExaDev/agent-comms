/**
 * Whole-file writes that a concurrent reader never observes half done, shared by the per-slot identity store (identity-store.ts), the grouping-issuer identity files (issuer-identity-file.ts) and the petnames file (petnames.ts). Every bridge on the machine may read these files while another bridge is writing them, so a reader must see either the complete previous content or the complete new content, never an empty or partial file.
 */

import * as generatedCore from "../../generated/core.js";
import { nodeHost } from "./node-host.js";

/**
 * Writes content to filePath atomically: the full content is written to a temporary sibling file first, then renamed into place.
 */
export function writeFileAtomic(
  filePath: string,
  content: string,
  mode: number,
): void {
  generatedCore.writeFileAtomic(nodeHost, filePath, content, mode);
}

/**
 * Creates filePath with content only if nothing exists there yet, atomically. Returns false when another writer created filePath first.
 */
export function createFileExclusive(
  filePath: string,
  content: string,
  mode: number,
): boolean {
  return generatedCore.createFileExclusive(nodeHost, filePath, content, mode);
}
