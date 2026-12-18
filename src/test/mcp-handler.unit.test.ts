/**
 * Unit tests for the Wasm-backed sans-IO MCP JSON-RPC handler (`generated/core.js`, `agent-comms-mcp`).
 */

import { PassThrough } from "node:stream";
import { describe, expect, it } from "vitest";
import {
  createMcpHandler,
  MCP_ERROR_CODES,
  MCP_LATEST_PROTOCOL_VERSION,
} from "../../generated/core.js";
import { MCP_TOOL_PARAMS } from "../../generated/schemas.js";
import { createStdioMcpServer } from "../bridges/mcp/stdio.js";

const EXPECTED_LIFECYCLE_REPLIES = 5;
const TEST_MAX_BUFFER_BYTES = 64;
const OVERFLOW_CHUNK_BYTES = 65;
const FILL_BYTE_X = 0x78;

function parseSentLines(lines: readonly string[]): unknown[] {
  return lines.map((line) => JSON.parse(line));
}

describe("createMcpHandler", () => {
  it("negotiates initialize, handles ping, initialized notification, and tools/list", async () => {
    const sent: string[] = [];
    const handler = createMcpHandler({
      name: "agent-comms",
      version: "10.0.21",
      instructions: "Test instructions",
      capabilities: {
        experimental: { "claude/channel": {} },
      },
      tools: [
        {
          name: "agent_comms",
          description: "Test tool",
          inputSchema: MCP_TOOL_PARAMS.jsonSchema,
          handler: () => ({ content: [{ type: "text", text: "ok" }] }),
        },
      ],
      writeLine: (line) => {
        sent.push(line);
      },
    });

    await handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          protocolVersion: "2025-06-18",
          capabilities: {},
          clientInfo: { name: "test", version: "0.1.0" },
        },
      }),
    );
    await handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        id: 2,
        method: "initialize",
        params: {
          protocolVersion: "1999-01-01",
          capabilities: {},
          clientInfo: { name: "legacy", version: "0.0.1" },
        },
      }),
    );
    await handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        id: 3,
        method: "initialize",
        params: {},
      }),
    );
    expect(handler.isInitialized()).toBe(false);
    await handler.handleLine(
      JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }),
    );
    expect(handler.isInitialized()).toBe(true);
    await handler.handleLine(
      JSON.stringify({ jsonrpc: "2.0", id: 4, method: "ping" }),
    );
    await handler.handleLine(
      JSON.stringify({ jsonrpc: "2.0", id: 5, method: "tools/list" }),
    );

    const messages = parseSentLines(sent);
    expect(messages).toHaveLength(EXPECTED_LIFECYCLE_REPLIES);
    expect(messages[0]).toEqual({
      jsonrpc: "2.0",
      id: 1,
      result: {
        protocolVersion: "2025-06-18",
        capabilities: {
          tools: {},
          experimental: { "claude/channel": {} },
        },
        serverInfo: { name: "agent-comms", version: "10.0.21" },
        instructions: "Test instructions",
      },
    });
    expect(messages[1]).toMatchObject({
      jsonrpc: "2.0",
      id: 2,
      result: { protocolVersion: MCP_LATEST_PROTOCOL_VERSION },
    });
    expect(messages[2]).toMatchObject({
      jsonrpc: "2.0",
      id: 3,
      error: { code: MCP_ERROR_CODES.InvalidParams },
    });
    expect(messages[3]).toEqual({
      jsonrpc: "2.0",
      id: 4,
      result: {},
    });
    expect(messages[4]).toEqual({
      jsonrpc: "2.0",
      id: 5,
      result: {
        tools: [
          {
            name: "agent_comms",
            description: "Test tool",
            inputSchema: MCP_TOOL_PARAMS.jsonSchema,
          },
        ],
      },
    });
  });

  it("handles tools/call results, default arguments, unknown tools, errors, and subsequent ping", async () => {
    const sent: string[] = [];
    const seenArgs: Record<string, unknown>[] = [];
    const handler = createMcpHandler({
      name: "agent-comms",
      version: "10.0.21",
      tools: [
        {
          name: "echo",
          inputSchema: { type: "object", properties: {} },
          handler: (args) => {
            seenArgs.push(args);
            if (args.fail === true) {
              throw new Error("boom");
            }
            return {
              content: [{ type: "text", text: `got:${String(args.value)}` }],
              isError: false,
            };
          },
        },
      ],
      writeLine: (line) => {
        sent.push(line);
      },
    });

    await handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        id: "call-1",
        method: "tools/call",
        params: { name: "echo" },
      }),
    );
    await handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        id: "call-err",
        method: "tools/call",
        params: { name: "echo", arguments: { fail: true } },
      }),
    );
    await handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        id: "call-missing",
        method: "tools/call",
        params: { name: "missing" },
      }),
    );
    await handler.handleLine(
      JSON.stringify({ jsonrpc: "2.0", id: "ping-after", method: "ping" }),
    );

    expect(seenArgs).toEqual([{}, { fail: true }]);
    expect(parseSentLines(sent)).toEqual([
      {
        jsonrpc: "2.0",
        id: "call-1",
        result: {
          content: [{ type: "text", text: "got:undefined" }],
          isError: false,
        },
      },
      {
        jsonrpc: "2.0",
        id: "call-err",
        result: {
          content: [{ type: "text", text: "boom" }],
          isError: true,
        },
      },
      {
        jsonrpc: "2.0",
        id: "call-missing",
        error: {
          code: MCP_ERROR_CODES.InvalidParams,
          message: "Unknown tool: missing",
        },
      },
      {
        jsonrpc: "2.0",
        id: "ping-after",
        result: {},
      },
    ]);
    expect(handler.inFlightCount()).toBe(0);
  });

  it("aborts and suppresses replies when notifications/cancelled cancels an in-flight call", async () => {
    const sent: string[] = [];
    let abortedReason: unknown;
    let releaseCall: (() => void) | undefined;
    let markStarted: (() => void) | undefined;
    const started = new Promise<void>((resolve) => {
      markStarted = resolve;
    });
    const handler = createMcpHandler({
      name: "agent-comms",
      version: "10.0.21",
      tools: [
        {
          name: "slow",
          inputSchema: { type: "object", properties: {} },
          handler: async (_args, extra) => {
            extra.signal.addEventListener("abort", () => {
              abortedReason = extra.signal.reason;
            });
            markStarted?.();
            await new Promise<void>((resolve) => {
              releaseCall = resolve;
            });
            return { content: [{ type: "text", text: "late" }] };
          },
        },
      ],
      writeLine: (line) => {
        sent.push(line);
      },
    });

    const callPromise = handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        id: 77,
        method: "tools/call",
        params: { name: "slow" },
      }),
    );
    await started;
    expect(handler.inFlightCount()).toBe(1);
    await handler.handleLine(
      JSON.stringify({
        jsonrpc: "2.0",
        method: "notifications/cancelled",
        params: { requestId: 77, reason: "stop now" },
      }),
    );
    expect(abortedReason).toBe("stop now");
    expect(handler.inFlightCount()).toBe(0);
    releaseCall?.();
    await callPromise;
    expect(sent).toEqual([]);
  });

  it("emits notifications/claude/channel, frames chunked CRLF streams, and reports framing errors", async () => {
    const sent: string[] = [];
    const handler = createMcpHandler({
      name: "agent-comms",
      version: "10.0.21",
      maxBufferBytes: TEST_MAX_BUFFER_BYTES,
      tools: [],
      writeLine: (line) => {
        sent.push(line);
      },
    });

    handler.sendClaudeChannelNotification("hello world", {
      streamingBehavior: "steer",
    });

    await handler.feedChunk(Buffer.from('{"jsonrpc":"2.0",', "utf8"));
    await handler.feedChunk(
      Buffer.from('"id":1,"method":"ping"}\r\n{bad json}\n', "utf8"),
    );
    await handler.feedChunk(
      Buffer.from(
        '{"jsonrpc":"2.0","id":2,"method":"nope"}\r\n[1,2]\n',
        "utf8",
      ),
    );
    await handler.feedChunk(
      Buffer.from('{"jsonrpc":"2.0","id":3,"method":"ping"}', "utf8"),
    );
    await handler.finishStream();

    // Overflowing the 64-byte buffer emits InvalidRequest and resets buffer cleanly.
    await handler.feedChunk(Buffer.alloc(OVERFLOW_CHUNK_BYTES, FILL_BYTE_X));
    await handler.feedChunk(
      Buffer.from('{"jsonrpc":"2.0","id":4,"method":"ping"}\n', "utf8"),
    );

    const decoded = parseSentLines(sent);
    expect(decoded).toEqual([
      {
        jsonrpc: "2.0",
        method: "notifications/claude/channel",
        params: {
          content: "hello world",
          meta: { streamingBehavior: "steer" },
        },
      },
      { jsonrpc: "2.0", id: 1, result: {} },
      {
        jsonrpc: "2.0",
        id: null,
        error: {
          code: MCP_ERROR_CODES.ParseError,
          message: expect.stringContaining("Parse error:"),
        },
      },
      {
        jsonrpc: "2.0",
        id: 2,
        error: {
          code: MCP_ERROR_CODES.MethodNotFound,
          message: "Method not found: nope",
        },
      },
      {
        jsonrpc: "2.0",
        id: null,
        error: {
          code: MCP_ERROR_CODES.InvalidRequest,
          message: expect.stringContaining("Invalid Request:"),
        },
      },
      { jsonrpc: "2.0", id: 3, result: {} },
      {
        jsonrpc: "2.0",
        id: null,
        error: {
          code: MCP_ERROR_CODES.InvalidRequest,
          message: expect.stringContaining("64 bytes"),
        },
      },
      { jsonrpc: "2.0", id: 4, result: {} },
    ]);
  });

  it("wires newline-delimited Node stdio streams through createStdioMcpServer", async () => {
    const input = new PassThrough();
    const output = new PassThrough();
    const conn = createStdioMcpServer({
      name: "agent-comms",
      version: "10.0.21",
      tools: [
        {
          name: "agent_comms",
          inputSchema: MCP_TOOL_PARAMS.jsonSchema,
          handler: () => ({ content: [{ type: "text", text: "hi" }] }),
        },
      ],
      input,
      output,
    });
    const chunks: Buffer[] = [];
    const text = await new Promise<string>((resolve) => {
      output.on("data", (chunk: Buffer) => {
        chunks.push(chunk);
        const current = Buffer.concat(chunks).toString("utf8").trim();
        if (current.split("\n").length >= 2) {
          resolve(current);
        }
      });

      conn.start();
      input.write('{"jsonrpc":"2.0","id":1,"method":"ping"}\n');
      input.write(
        '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"agent_comms"}}',
      );
      input.end();
    });
    conn.close();

    const lines = text.split("\n");
    expect(parseSentLines(lines)).toEqual([
      { jsonrpc: "2.0", id: 1, result: {} },
      {
        jsonrpc: "2.0",
        id: 2,
        result: {
          content: [{ type: "text", text: "hi" }],
          isError: false,
        },
      },
    ]);
  });
});
