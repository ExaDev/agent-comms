/**
 * list_agents' aligned table (agent-comms#345), delegated to the Rust/Wasm
 * core module (`generated/`).
 */

import { agentTable as wasmAgentTable } from "../../generated/core.js";

/** One agent's cells, in column order. cwd is last and so never padded. */
export interface AgentTableRow {
  id: string;
  name: string;
  harness: string;
  status: string;
  visibility: string;
  cwd: string;
}

function rowKey(row: Readonly<AgentTableRow>): string {
  return JSON.stringify([
    row.id,
    row.name,
    row.harness,
    row.status,
    row.visibility,
    row.cwd,
  ]);
}

/** The table over rows: its header line, and a row formatter aligned across every row. */
export function agentTable(rows: readonly Readonly<AgentTableRow>[]): {
  header: string;
  line: (row: Readonly<AgentTableRow>) => string;
} {
  const rendered = wasmAgentTable(rows);
  const byKey = new Map<string, string>();
  rows.forEach((row, idx) => {
    const formatted = rendered.lines[idx];
    if (formatted !== undefined) {
      byKey.set(rowKey(row), formatted);
    }
  });
  const line = (row: Readonly<AgentTableRow>): string => {
    const cached = byKey.get(rowKey(row));
    if (cached !== undefined) return cached;
    const extended = wasmAgentTable([...rows, row]);
    return extended.lines[rows.length] ?? "";
  };
  return { header: rendered.header, line };
}
