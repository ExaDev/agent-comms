import { describe, it, expect } from "vitest";
import { execFileSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { z } from "zod";

// Claude Code's plugin hooks file wraps the event map in a top-level "hooks" key; a file holding only the event map fails to load and no hook runs (https://code.claude.com/docs/en/plugins-reference#hooks).
const commandHook = z.object({
  type: z.literal("command"),
  command: z.string(),
  timeout: z.number().optional(),
  asyncRewake: z.boolean().optional(),
});
const matcherGroup = z.object({
  matcher: z.string(),
  hooks: z.array(commandHook).min(1),
});
const hooksFile = z
  .object({ hooks: z.record(z.string(), z.array(matcherGroup).min(1)) })
  .strict();

/** The timeout, in seconds, of the hooks that drain at once: they never wait, so a hung one is ended before it holds the turn up for long. */
const IMMEDIATE_HOOK_TIMEOUT_S = 5;

async function readHooksFile(): Promise<unknown> {
  const text = await readFile(
    new URL("../../hooks/hooks.json", import.meta.url),
    "utf8",
  );
  return JSON.parse(text);
}

describe("hooks/hooks.json", () => {
  it("wraps the event map in the top-level hooks key Claude Code requires", async () => {
    const parsed = hooksFile.safeParse(await readHooksFile());
    expect(parsed.error?.issues ?? []).toEqual([]);
  });

  it("registers the drain script for every event that delivers pending messages", async () => {
    const file = hooksFile.parse(await readHooksFile());
    expect(Object.keys(file.hooks).sort()).toEqual([
      "PostToolUse",
      "Stop",
      "UserPromptSubmit",
    ]);
    for (const event of ["PostToolUse", "UserPromptSubmit"]) {
      for (const group of file.hooks[event] ?? []) {
        for (const hook of group.hooks) {
          expect(hook.command).toBe('"${CLAUDE_PLUGIN_ROOT}"/hooks/drain.sh');
          expect(hook.timeout).toBe(IMMEDIATE_HOOK_TIMEOUT_S);
        }
      }
    }
  });

  // Claude Code leaves an asyncRewake hook running after the turn ends and wakes the session when it exits 2, but it does enforce the hook's timeout on it (2.1.336 sent SIGTERM to a waiting Stop hook at its 5-second timeout), so the timeout bounds how long an idle session can still be woken.
  it("runs the Stop hook as a background waiter that can wake an idle session for a day", async () => {
    const file = hooksFile.parse(await readHooksFile());
    const stopHooks = (file.hooks.Stop ?? []).flatMap((group) => group.hooks);
    expect(stopHooks).toEqual([
      {
        type: "command",
        command: '"${CLAUDE_PLUGIN_ROOT}"/hooks/drain.sh --wait',
        asyncRewake: true,
        timeout: 86_400,
      },
    ]);
  });
});

/** The manifest keys that name plugin components, each of which Claude Code also finds at a default location (hooks/hooks.json, commands/, agents/, skills/, .mcp.json and the rest) and so either replaces, adds to or merges with it (https://code.claude.com/docs/en/plugins-reference, "How each key combines with its default location"). */
const COMPONENT_KEYS = [
  "skills",
  "commands",
  "agents",
  "hooks",
  "mcpServers",
  "lspServers",
  "outputStyles",
  "workflows",
  "experimental",
  "themes",
  "monitors",
  "channels",
] as const;

const pluginManifest = z.object({
  mcpServers: z.record(
    z.string(),
    z.object({ command: z.string(), args: z.array(z.string()) }),
  ),
});

const projectMcpConfig = z.object({
  mcpServers: z.record(
    z.string(),
    z.object({ command: z.string(), args: z.array(z.string()) }),
  ),
});

async function readJson(relative: string): Promise<unknown> {
  return JSON.parse(
    await readFile(new URL(`../../${relative}`, import.meta.url), "utf8"),
  );
}

describe("the plugin's files", () => {
  it("ships drain.sh as an executable file in git", () => {
    const entry = execFileSync("git", ["ls-files", "-s", "hooks/drain.sh"], {
      cwd: new URL("../../", import.meta.url),
      encoding: "utf8",
    });
    expect(entry.startsWith("100755 ")).toBe(true);
  });

  it("declares no component the plugin's own default locations already hold, apart from the one MCP server it means to override", async () => {
    const manifest = z
      .record(z.string(), z.unknown())
      .parse(await readJson(".claude-plugin/plugin.json"));
    const declared = COMPONENT_KEYS.filter((key) => key in manifest);
    expect(declared).toEqual(["mcpServers"]);
  });

  it("runs the published package as the plugin's MCP server, whatever the checkout's own .mcp.json says", async () => {
    const manifest = pluginManifest.parse(
      await readJson(".claude-plugin/plugin.json"),
    );
    expect(manifest.mcpServers["agent-comms"]).toEqual({
      command: "npx",
      args: ["agent-comms", "bridge", "claude-code"],
    });
  });

  it("keeps any absolute path out of the checkout's .mcp.json", async () => {
    const config = projectMcpConfig.parse(await readJson(".mcp.json"));
    for (const server of Object.values(config.mcpServers)) {
      for (const part of [server.command, ...server.args]) {
        expect(part).not.toMatch(/^(\/|~|[A-Za-z]:[\\/])/);
      }
    }
  });
});
