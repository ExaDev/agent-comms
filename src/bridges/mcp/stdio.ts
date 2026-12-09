/**
 * Thin Node.js stdio line connector over the Rust/Wasm MCP JSON-RPC handler (`generated/core.js`).
 */

import * as generatedCore from "../../../generated/core.js";
import type {
  McpHandler,
  McpServerCapabilities,
  McpToolRegistration,
} from "../../../generated/core.js";

export const MCP_LATEST_PROTOCOL_VERSION =
  generatedCore.MCP_LATEST_PROTOCOL_VERSION;

export interface StdioMcpServerOptions {
  readonly name: string;
  readonly version: string;
  readonly instructions?: string | undefined;
  readonly capabilities?: McpServerCapabilities | undefined;
  readonly tools: readonly McpToolRegistration[];
  readonly maxBufferBytes?: number | undefined;
  readonly input?: NodeJS.ReadableStream | undefined;
  readonly output?: NodeJS.WritableStream | undefined;
  readonly onError?: ((error: Error) => void) | undefined;
}

export interface StdioMcpConnection {
  readonly handler: McpHandler;
  readonly start: () => void;
  readonly close: () => void;
}

/**
 * Connects a Rust-backed sans-IO MCP handler to newline-delimited stdio streams.
 */
export function createStdioMcpServer(
  options: Readonly<StdioMcpServerOptions>,
): StdioMcpConnection {
  const input: NodeJS.ReadableStream = options.input ?? process.stdin;
  const output: NodeJS.WritableStream = options.output ?? process.stdout;
  const handler = generatedCore.createMcpHandler({
    name: options.name,
    version: options.version,
    instructions: options.instructions,
    capabilities: options.capabilities,
    tools: options.tools,
    maxBufferBytes: options.maxBufferBytes,
    writeLine: (line) => {
      output.write(`${line}\n`);
    },
  });

  let started = false;
  let close: () => void = () => undefined;

  const onData = (chunk: Buffer | string): void => {
    const bytes =
      typeof chunk === "string" ? Buffer.from(chunk, "utf8") : chunk;
    void handler.feedChunk(bytes);
  };

  const onEnd = (): void => {
    void handler.finishStream().finally(() => {
      close();
    });
  };

  const onError = (error: Error): void => {
    if (options.onError !== undefined) {
      options.onError(error);
    }
    close();
  };

  const start = (): void => {
    if (started) return;
    started = true;
    input.on("data", onData);
    input.on("end", onEnd);
    input.on("error", onError);
  };

  close = (): void => {
    if (!started) return;
    started = false;
    input.removeListener("data", onData);
    input.removeListener("end", onEnd);
    input.removeListener("error", onError);
  };

  return { handler, start, close };
}
