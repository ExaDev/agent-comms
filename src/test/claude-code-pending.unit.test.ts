import * as fs from "node:fs";
import * as path from "node:path";
import { describe, expect, it } from "vitest";

import {
  cleanupStalePendingFiles,
  drainPendingEvents,
  pendingFilePath,
  recordPendingEvent,
  wakeMarkerPath,
} from "../bridges/claude-code/pending.js";
import type { DeliveryEvent, StreamingBehavior } from "../core/types.js";
import { scratchDirectory } from "./scratch-directory.helper.js";

function aPendingFile(): string {
  return pendingFilePath({
    home: scratchDirectory("claude-code-pending-"),
    cwd: "/work/project",
    claudePid: 4242,
  });
}

function aDm(streamingBehavior?: StreamingBehavior): DeliveryEvent {
  return {
    type: "dm",
    message: {
      id: "m1",
      from: "alice",
      to: "bob",
      content: "please review",
      timestamp: "2026-12-04T10:00:00.000Z",
      readBy: [],
      ...(streamingBehavior !== undefined && { streamingBehavior }),
    },
  };
}

const aStatusChange: DeliveryEvent = {
  type: "member_status",
  room: "general",
  agent: "alice",
  status: "idle",
};

const aJoinRequest: DeliveryEvent = {
  type: "room_join_request",
  room: "general",
  requesterId: "carol",
};

describe("the Claude Code bridge's pending file", () => {
  it("keys the file by working directory and Claude Code pid, where hooks/drain.sh looks for it", () => {
    expect(
      pendingFilePath({ home: "/h", cwd: "/work/my-proj", claudePid: 7 }),
    ).toBe("/h/.agents/bus/pending/claude-code--_work_my_proj--7.jsonl");
    expect(pendingFilePath({ home: "/h", cwd: "/work/my-proj" })).toBe(
      "/h/.agents/bus/pending/claude-code--_work_my_proj.jsonl",
    );
  });

  it.each([undefined, "steer", "followUp"] as const)(
    "marks the session to be woken for a DM with streaming hint %s",
    (hint) => {
      const file = aPendingFile();
      const { wakes } = recordPendingEvent({ file, event: aDm(hint) });
      expect(wakes).toBe(true);
      expect(fs.existsSync(wakeMarkerPath(file))).toBe(true);
    },
  );

  it("marks the session to be woken for a room join request awaiting its answer", () => {
    const file = aPendingFile();
    recordPendingEvent({ file, event: aJoinRequest });
    expect(fs.existsSync(wakeMarkerPath(file))).toBe(true);
  });

  it("records a DM the sender marked info without waking the session", () => {
    const file = aPendingFile();
    const { wakes } = recordPendingEvent({ file, event: aDm("info") });
    expect(wakes).toBe(false);
    expect(fs.existsSync(wakeMarkerPath(file))).toBe(false);
    expect(drainPendingEvents(file)).toEqual(["DM from alice: please review"]);
  });

  it("records a status change without waking the session", () => {
    const file = aPendingFile();
    const { wakes } = recordPendingEvent({ file, event: aStatusChange });
    expect(wakes).toBe(false);
    expect(fs.existsSync(wakeMarkerPath(file))).toBe(false);
    expect(drainPendingEvents(file)).toEqual(["alice is now idle in general"]);
  });

  it("drains every recorded event in order and clears the wake marker", () => {
    const file = aPendingFile();
    recordPendingEvent({ file, event: aStatusChange });
    recordPendingEvent({ file, event: aDm("steer") });
    expect(drainPendingEvents(file)).toEqual([
      "alice is now idle in general",
      "[STEER] DM from alice: please review",
    ]);
    expect(fs.existsSync(wakeMarkerPath(file))).toBe(false);
    expect(fs.existsSync(file)).toBe(false);
  });

  it("drains nothing, without error, when nothing is pending", () => {
    const file = aPendingFile();
    expect(drainPendingEvents(file)).toEqual([]);
  });

  it("puts the wake marker beside the pending file", () => {
    const file = aPendingFile();
    expect(path.dirname(wakeMarkerPath(file))).toBe(path.dirname(file));
    expect(wakeMarkerPath(file)).not.toBe(file);
  });

  it("removes the pending file, wake marker and waiter record of a session whose Claude Code has exited, and leaves a live one's alone", () => {
    const home = scratchDirectory("claude-code-pending-");
    const cwd = "/work/project";
    const dead = pendingFilePath({ home, cwd, claudePid: 999_999_999 });
    const live = pendingFilePath({ home, cwd, claudePid: process.pid });
    for (const file of [dead, live]) {
      recordPendingEvent({ file, event: aDm() });
      fs.writeFileSync(`${file}.waiter`, "1");
    }

    cleanupStalePendingFiles({ home, cwd });

    const left = fs.readdirSync(path.dirname(dead)).sort();
    expect(left).toEqual(
      [live, wakeMarkerPath(live), `${live}.waiter`]
        .map((f) => path.basename(f))
        .sort(),
    );
  });
});
