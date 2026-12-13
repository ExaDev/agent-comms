/**
 * Pairing through the real server: a page of the hosted dashboard's origin reaches only the probe (`/api/probe`) and the proof exchange socket (`/ws/hello`) until the exchange issues it a ticket; the exchange needs the secret this bridge issued and never carries it; a ticket opens one event stream (`GET /api/events`) and receives a session (`x-agent-comms-session`) for actions and reads; replacing the secret refuses every later proof, ticket and session and ends open event streams; and a client on this machine without that origin is unchanged.
 */

import * as http from "node:http";
import * as path from "node:path";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import WS from "ws";
import {
  freeLocalPort,
  unreachableHubUrl,
} from "../../../../test/hub-helpers.js";
import { scratchDirectory } from "../../../../test/scratch-directory.helper.js";
import {
  EVENTS_PATH,
  PROBE_IDENTITY,
  PROBE_PATH,
  SESSION_HEADER,
  TICKET_HEADER,
} from "../event-stream.js";
import {
  HELLO_PATH,
  isHelloReply,
  isHelloTicket,
  parseHelloMessage,
} from "../pairing-protocol.js";
import { acquireTicket } from "../pairing-handshake.js";
import { createWebServer, type WebServerHandle } from "../server.js";
import { HOSTED_DASHBOARD_ORIGIN } from "../hosted-dashboard.js";
import {
  dashboardPairingUrl,
  openPairingSecret,
  rotatePairingSecret,
} from "../web-pairing.js";
import {
  MAX_HELLO_MESSAGE_BYTES,
  MAX_HELLO_SOCKETS,
  ROTATION_SWEEP_MS,
  computeProof,
} from "../web-pairing-exchange.js";

const HTTP_OK = 200;
const HTTP_FORBIDDEN = 403;
const HTTP_NOT_FOUND = 404;
const SETTLE_MS = 5000;
const SECRET_HEX_LENGTH = 64;
const WRONG_SECRET = "0".repeat(SECRET_HEX_LENGTH);
const CLIENT_NONCE = "7".repeat(SECRET_HEX_LENGTH);
const OTHER_SITE = "https://example.org";
const CLOSE_POLICY_VIOLATION = 1008;
const CLOSE_MESSAGE_TOO_BIG = 1009;
const CLOSE_WAIT_FACTOR = 4;
const CLOSE_WAIT_MS = ROTATION_SWEEP_MS * CLOSE_WAIT_FACTOR;

let handle: WebServerHandle;
let port: number;
let pairingDir: string;

beforeAll(async () => {
  pairingDir = path.join(scratchDirectory("agent-comms-pairing-server-"), "s");
  handle = await createWebServer({
    pairingDir,
    coordinatorPort: await freeLocalPort(),
    firstContactPort: await freeLocalPort(),
    hubUrl: await unreachableHubUrl(),
  });
  if (!handle.server.listening) {
    await new Promise<void>((resolve) => {
      handle.server.once("listening", () => {
        resolve();
      });
    });
  }
  const address = handle.server.address();
  port = typeof address === "object" && address ? address.port : 0;
});

afterAll(async () => {
  await handle.close();
  await handle.controller.shutdown();
});

const secret = (): string => openPairingSecret({ dir: pairingDir }).current();

interface GetOptions {
  headers?: http.OutgoingHttpHeaders | undefined;
  method?: string | undefined;
  body?: string | undefined;
  targetPort?: number | undefined;
}

async function get(
  pathname: string,
  options: Readonly<GetOptions> = {},
): Promise<{
  status: number;
  body: string;
  headers: http.IncomingHttpHeaders;
}> {
  const { headers = {}, method = "GET", body, targetPort = port } = options;
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port: targetPort,
        path: pathname,
        method,
        headers,
      },
      (res) => {
        let data = "";
        res.on("data", (chunk: Buffer) => {
          data += chunk.toString();
        });
        res.on("end", () => {
          resolve({
            status: res.statusCode ?? 0,
            body: data,
            headers: res.headers,
          });
        });
      },
    );
    req.on("error", reject);
    req.end(body);
  });
}

interface SseStreamOutcome {
  status: number;
  headers: http.IncomingHttpHeaders;
  session: string | undefined;
  closed: Promise<void>;
  close: () => Promise<void>;
}

function headerString(
  value: string | readonly string[] | undefined,
): string | undefined {
  return typeof value === "string" ? value : value?.[0];
}

async function openEventStreamHttp(
  origin: string | undefined,
  ticket: string | undefined,
  targetPort: number = port,
): Promise<SseStreamOutcome> {
  return new Promise((resolve, reject) => {
    const headers: http.OutgoingHttpHeaders = {
      accept: "text/event-stream",
      ...(origin !== undefined && { origin }),
      ...(ticket !== undefined && { [TICKET_HEADER]: ticket }),
    };
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port: targetPort,
        path: EVENTS_PATH,
        method: "GET",
        headers,
      },
      (res) => {
        let resolveClosed: () => void = () => undefined;
        const closed = new Promise<void>((r) => {
          resolveClosed = r;
        });
        res.on("data", () => undefined);
        res.on("end", resolveClosed);
        res.on("close", resolveClosed);
        if ((res.statusCode ?? 0) !== HTTP_OK) {
          res.resume();
        }
        resolve({
          status: res.statusCode ?? 0,
          headers: res.headers,
          session: headerString(res.headers[SESSION_HEADER]),
          closed,
          close: async () => {
            req.destroy();
            await closed;
          },
        });
      },
    );
    req.on("error", reject);
    req.end();
  });
}

interface SocketOutcome {
  opened: boolean;
  protocol: string;
  status: number | undefined;
  socket: WS | undefined;
}

/** Opens a socket at `pathname` as a page of `origin` offering `protocols`. An opened socket is left open for the caller. */
async function openSocket(
  pathname: string,
  origin: string | undefined,
  protocols: readonly string[] | undefined,
): Promise<SocketOutcome> {
  return new Promise((resolve) => {
    const ws = new WS(
      `ws://127.0.0.1:${String(port)}${pathname}`,
      protocols === undefined ? undefined : [...protocols],
      { ...(origin !== undefined && { origin }) },
    );
    ws.on("unexpected-response", (_req, res) => {
      res.resume();
      resolve({
        opened: false,
        protocol: "",
        status: res.statusCode,
        socket: undefined,
      });
    });
    ws.on("open", () => {
      resolve({
        opened: true,
        protocol: ws.protocol,
        status: undefined,
        socket: ws,
      });
    });
    ws.on("error", () => undefined);
    setTimeout(() => {
      resolve({
        opened: false,
        protocol: "",
        status: undefined,
        socket: undefined,
      });
    }, SETTLE_MS).unref();
  });
}

/** How an exchange as a page of `origin` ended: the ticket it was given, or the close code it was refused with. */
interface Exchange {
  ticket: string | undefined;
  closeCode: number | undefined;
  sent: string[];
}

/**
 * Runs the dashboard's half of the exchange by hand, as a page of `origin` holding `withSecret`, so what each side sends can be checked and a step can be broken. `tamper` may change the auth message the dashboard sends.
 */
async function exchange(
  origin: string | undefined,
  withSecret: string,
  tamper?: (proof: string) => string,
): Promise<Exchange> {
  const opened = await openSocket(HELLO_PATH, origin, undefined);
  const ws = opened.socket;
  if (ws === undefined) {
    return { ticket: undefined, closeCode: opened.status, sent: [] };
  }
  const sent: string[] = [];
  return new Promise((resolve) => {
    let ticket: string | undefined;
    const say = (message: unknown): void => {
      const text = JSON.stringify(message);
      sent.push(text);
      ws.send(text);
    };
    ws.on("message", (data) => {
      const message = parseHelloMessage(String(data));
      if (isHelloReply(message)) {
        const proof = computeProof(withSecret, {
          role: "client",
          clientNonce: CLIENT_NONCE,
          bridgeNonce: message.nonce,
          port: port,
        });
        say({
          type: "auth",
          proof: tamper === undefined ? proof : tamper(proof),
        });
      } else if (isHelloTicket(message)) {
        ticket = message.ticket;
      }
    });
    ws.on("close", (code) => {
      resolve({ ticket, closeCode: code, sent });
    });
    say({ type: "hello", nonce: CLIENT_NONCE });
    setTimeout(() => {
      ws.terminate();
    }, SETTLE_MS).unref();
  });
}

const HOSTED = { origin: HOSTED_DASHBOARD_ORIGIN };

describe("a page of the hosted dashboard's origin", () => {
  const ROUTES: readonly (readonly [string, string, string | undefined])[] = [
    ["GET", "/", undefined],
    ["GET", "/bundle.js", undefined],
    ["GET", "/index.html", undefined],
    ["GET", "/manifest.json", undefined],
    ["GET", "/api/agents", undefined],
    ["GET", "/api/rooms", undefined],
    ["GET", "/api/rooms/x/messages", undefined],
    ["GET", "/api/display-names", undefined],
    ["GET", "/api/mesh/graph", undefined],
    ["GET", "/api/mesh/trace?target=x", undefined],
    ["GET", "/api/events", undefined],
    ["POST", "/api/action", '{"action":"list_agents"}'],
    ["GET", "/pair", undefined],
    ["GET", "/ws/hello", undefined],
    ["GET", "/nothing-here", undefined],
  ];

  it.each(ROUTES)(
    "gets nothing from %s %s without credentials",
    async (method, route, body) => {
      const answer = await get(route, { headers: { ...HOSTED }, method, body });

      expect(answer.status).toBe(HTTP_FORBIDDEN);
      expect(answer.body).toBe("Forbidden origin");
    },
  );

  it("reads the probe identity without a secret, with CORS restricted to the hosted origin", async () => {
    const answer = await get(PROBE_PATH, { headers: { ...HOSTED } });

    expect(answer.status).toBe(HTTP_OK);
    expect(answer.headers["access-control-allow-origin"]).toBe(
      HOSTED_DASHBOARD_ORIGIN,
    );
    expect(JSON.parse(answer.body)).toEqual(PROBE_IDENTITY);
  });

  it("gets nothing from API routes when offering a ticket directly without opening an event stream", async () => {
    const result = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());
    expect(result.ticket).toBeDefined();

    const read = await get("/api/agents", {
      headers: {
        ...HOSTED,
        [TICKET_HEADER]: result.ticket,
        [SESSION_HEADER]: result.ticket,
      },
    });
    const action = await get("/api/action", {
      method: "POST",
      body: '{"action":"list_agents"}',
      headers: {
        ...HOSTED,
        "content-type": "application/json",
        [TICKET_HEADER]: result.ticket,
      },
    });

    expect(read.status).toBe(HTTP_FORBIDDEN);
    expect(action.status).toBe(HTTP_FORBIDDEN);

    // Neither refused attempt consumed the ticket, so it still opens the stream once.
    const stream = await openEventStreamHttp(
      HOSTED_DASHBOARD_ORIGIN,
      result.ticket,
    );
    expect(stream.status).toBe(HTTP_OK);
    await stream.close();
  });

  it("is never served the pairing page", async () => {
    const answer = await get("/pair", { headers: { ...HOSTED } });

    expect(answer.status).toBe(HTTP_FORBIDDEN);
    expect(answer.body).not.toContain(secret());
  });

  it("is refused the event stream without a ticket, with an unknown ticket, and with the secret itself, as well as the removed /ws/mesh socket", async () => {
    for (const candidate of [undefined, WRONG_SECRET, secret()]) {
      const stream = await openEventStreamHttp(
        HOSTED_DASHBOARD_ORIGIN,
        candidate,
      );
      expect(stream.status).toBe(HTTP_FORBIDDEN);
    }

    const removedWs = await openSocket(
      "/ws/mesh",
      HOSTED_DASHBOARD_ORIGIN,
      undefined,
    );
    expect(removedWs.opened).toBe(false);
    expect(removedWs.status).toBe(HTTP_FORBIDDEN);
  });

  it("is given a ticket by an exchange under the secret, and the exchange never carries the secret", async () => {
    const result = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());

    expect(result.ticket).toMatch(/^[0-9a-f]{64}$/);
    expect(result.sent.join("")).not.toContain(secret());
  });

  it("is admitted to GET /api/events with a ticket once, receives a session for actions and reads, and loses the session when the stream ends", async () => {
    const { ticket } = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());

    const first = await openEventStreamHttp(HOSTED_DASHBOARD_ORIGIN, ticket);
    expect(first.status).toBe(HTTP_OK);
    expect(first.headers["content-type"]).toContain("text/event-stream");
    expect(first.headers["access-control-allow-origin"]).toBe(
      HOSTED_DASHBOARD_ORIGIN,
    );
    expect(first.session).toMatch(/^[0-9a-f]{64}$/);

    const second = await openEventStreamHttp(HOSTED_DASHBOARD_ORIGIN, ticket);
    expect(second.status).toBe(HTTP_FORBIDDEN);

    const read = await get("/api/agents", {
      headers: { ...HOSTED, [SESSION_HEADER]: first.session },
    });
    const action = await get("/api/action", {
      method: "POST",
      body: '{"action":"list_agents"}',
      headers: {
        ...HOSTED,
        "content-type": "application/json",
        [SESSION_HEADER]: first.session,
      },
    });
    expect(read.status).toBe(HTTP_OK);
    expect(action.status).toBe(HTTP_OK);

    // The session works only while its event stream stays open.
    await first.close();
    await vi.waitFor(() => {
      expect(handle.openEventStreams()).toBe(0);
    });
    const afterClose = await get("/api/agents", {
      headers: { ...HOSTED, [SESSION_HEADER]: first.session },
    });
    expect(afterClose.status).toBe(HTTP_FORBIDDEN);
  });

  it("is refused a ticket by an exchange under a wrong secret, with the same close as for any other failure", async () => {
    const result = await exchange(HOSTED_DASHBOARD_ORIGIN, WRONG_SECRET);

    expect(result.ticket).toBeUndefined();
    expect(result.closeCode).toBe(CLOSE_POLICY_VIOLATION);
  });

  it("is refused a ticket for a proof that is one digit wrong", async () => {
    const result = await exchange(
      HOSTED_DASHBOARD_ORIGIN,
      secret(),
      (proof) => `${proof.slice(0, -1)}${proof.endsWith("0") ? "1" : "0"}`,
    );

    expect(result.ticket).toBeUndefined();
    expect(result.closeCode).toBe(CLOSE_POLICY_VIOLATION);
  });

  it("is refused a ticket for a proof recorded from an earlier exchange", async () => {
    const earlier = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());
    const recorded = (JSON.parse(earlier.sent[1] ?? "{}") as { proof: string })
      .proof;

    const result = await exchange(
      HOSTED_DASHBOARD_ORIGIN,
      secret(),
      () => recorded,
    );

    expect(result.ticket).toBeUndefined();
    expect(result.closeCode).toBe(CLOSE_POLICY_VIOLATION);
  });

  it("is refused any further hello socket beyond the cap, and the ones in progress still finish", async () => {
    const held: WS[] = [];
    for (let n = 0; n < MAX_HELLO_SOCKETS; n++) {
      const outcome = await openSocket(
        HELLO_PATH,
        HOSTED_DASHBOARD_ORIGIN,
        undefined,
      );
      if (outcome.socket !== undefined) held.push(outcome.socket);
    }
    const beyond = await openSocket(
      HELLO_PATH,
      HOSTED_DASHBOARD_ORIGIN,
      undefined,
    );
    for (const socket of held) socket.terminate();

    expect(held).toHaveLength(MAX_HELLO_SOCKETS);
    expect(beyond.opened).toBe(false);
    expect(beyond.status).toBe(HTTP_NOT_FOUND);
  });

  it("has a hello socket closed that sends more than one message's worth of bytes", async () => {
    const opened = await openSocket(
      HELLO_PATH,
      HOSTED_DASHBOARD_ORIGIN,
      undefined,
    );
    const ws = opened.socket;
    if (ws === undefined) throw new Error("the hello socket did not open");
    const closed = new Promise<number>((resolve) => {
      ws.on("close", (code) => {
        resolve(code);
      });
    });

    ws.send("x".repeat(MAX_HELLO_MESSAGE_BYTES + 1));

    expect(await closed).toBe(CLOSE_MESSAGE_TOO_BIG);
  });

  it("has every ticket and proof under the old secret refused after a rotation, and the new secret serves", async () => {
    const before = secret();
    const { ticket } = await exchange(HOSTED_DASHBOARD_ORIGIN, before);

    rotatePairingSecret(pairingDir);

    const stale = await openEventStreamHttp(HOSTED_DASHBOARD_ORIGIN, ticket);
    expect(stale.status).toBe(HTTP_FORBIDDEN);
    expect(
      (await exchange(HOSTED_DASHBOARD_ORIGIN, before)).ticket,
    ).toBeUndefined();
    expect(secret()).not.toBe(before);
    const renewed = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());
    const opened = await openEventStreamHttp(
      HOSTED_DASHBOARD_ORIGIN,
      renewed.ticket,
    );
    expect(opened.status).toBe(HTTP_OK);
    await opened.close();
  });

  it("has a hosted event stream it holds open ended within the sweep after a rotation, and one admitted after the rotation kept", async () => {
    const { ticket } = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());
    const stream = await openEventStreamHttp(HOSTED_DASHBOARD_ORIGIN, ticket);
    expect(stream.status).toBe(HTTP_OK);

    rotatePairingSecret(pairingDir);
    const afterwards = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());
    const kept = await openEventStreamHttp(
      HOSTED_DASHBOARD_ORIGIN,
      afterwards.ticket,
    );

    const outcome = await Promise.race([
      stream.closed.then(() => "ended"),
      new Promise<string>((resolve) => {
        setTimeout(() => {
          resolve("still open");
        }, CLOSE_WAIT_MS);
      }),
    ]);
    expect(outcome).toBe("ended");
    expect(kept.status).toBe(HTTP_OK);
    const stillValid = await get("/api/agents", {
      headers: { ...HOSTED, [SESSION_HEADER]: kept.session },
    });
    expect(stillValid.status).toBe(HTTP_OK);
    await kept.close();
  });
});

describe("rotation ends a hosted event stream at once", () => {
  const NEVER_SWEEP_MS = 3_600_000;
  const AT_ONCE_MS = 500;

  it("ends an idle stream the moment the secret file changes, with the sweep and every message out of the way", async () => {
    const dir = path.join(scratchDirectory("agent-comms-pairing-watch-"), "s");
    const own = await createWebServer({
      pairingDir: dir,
      pairingSweepMs: NEVER_SWEEP_MS,
      coordinatorPort: await freeLocalPort(),
      firstContactPort: await freeLocalPort(),
      hubUrl: await unreachableHubUrl(),
    });
    try {
      if (!own.server.listening) {
        await new Promise<void>((resolve) => {
          own.server.once("listening", () => {
            resolve();
          });
        });
      }
      const address = own.server.address();
      const ownPort = typeof address === "object" && address ? address.port : 0;
      const ticket = await acquireTicket(
        ownPort,
        openPairingSecret({ dir }).current(),
      );
      const stream = await openEventStreamHttp(
        HOSTED_DASHBOARD_ORIGIN,
        ticket,
        ownPort,
      );
      expect(stream.status).toBe(HTTP_OK);

      rotatePairingSecret(dir);

      expect(
        await Promise.race([
          stream.closed.then(() => "ended"),
          new Promise<string>((resolve) => {
            setTimeout(() => {
              resolve("still open");
            }, AT_ONCE_MS);
          }),
        ]),
      ).toBe("ended");
    } finally {
      await own.close();
      await own.controller.shutdown();
    }
  });
});

describe("a session admitted under a secret that has been replaced", () => {
  const NEVER_SWEEP_MS = 3_600_000;
  const END_WAIT_MS = 1000;

  it("is refused on the next API request and ends its event stream, whatever the sweep does", async () => {
    const dir = path.join(
      scratchDirectory("agent-comms-pairing-message-"),
      "s",
    );
    const own = await createWebServer({
      pairingDir: dir,
      pairingSweepMs: NEVER_SWEEP_MS,
      watchPairingFile: false,
      coordinatorPort: await freeLocalPort(),
      firstContactPort: await freeLocalPort(),
      hubUrl: await unreachableHubUrl(),
    });
    try {
      if (!own.server.listening) {
        await new Promise<void>((resolve) => {
          own.server.once("listening", () => {
            resolve();
          });
        });
      }
      const address = own.server.address();
      const ownPort = typeof address === "object" && address ? address.port : 0;
      const ticket = await acquireTicket(
        ownPort,
        openPairingSecret({ dir }).current(),
      );
      const stream = await openEventStreamHttp(
        HOSTED_DASHBOARD_ORIGIN,
        ticket,
        ownPort,
      );
      expect(stream.status).toBe(HTTP_OK);

      rotatePairingSecret(dir);

      const refused = await get("/api/action", {
        targetPort: ownPort,
        method: "POST",
        body: '{"action":"list_agents"}',
        headers: {
          ...HOSTED,
          "content-type": "application/json",
          [SESSION_HEADER]: stream.session,
        },
      });
      expect(refused.status).toBe(HTTP_FORBIDDEN);
      expect(
        await Promise.race([
          stream.closed.then(() => "ended"),
          new Promise<string>((resolve) => {
            setTimeout(() => {
              resolve("still open");
            }, END_WAIT_MS);
          }),
        ]),
      ).toBe("ended");
    } finally {
      await own.close();
      await own.controller.shutdown();
    }
  });
});

describe("the dashboard's own half of the exchange, run against the real server", () => {
  it("gets a ticket from the bridge for the secret it holds, and none for a secret it does not", async () => {
    expect(await acquireTicket(port, secret())).toMatch(/^[0-9a-f]{64}$/);
    expect(await acquireTicket(port, WRONG_SECRET)).toBeUndefined();
  });
});

describe("a page of another site", () => {
  it("is refused API routes, the probe, the exchange socket, and the event stream, whatever it holds", async () => {
    const agents = await get("/api/agents", {
      headers: { origin: OTHER_SITE },
    });
    const probe = await get(PROBE_PATH, {
      headers: { origin: OTHER_SITE },
    });
    const hello = await openSocket(HELLO_PATH, OTHER_SITE, undefined);
    const { ticket } = await exchange(HOSTED_DASHBOARD_ORIGIN, secret());
    const stream = await openEventStreamHttp(OTHER_SITE, ticket);

    expect(agents.status).toBe(HTTP_FORBIDDEN);
    expect(probe.status).toBe(HTTP_FORBIDDEN);
    expect(hello.opened).toBe(false);
    expect(hello.status).toBe(HTTP_FORBIDDEN);
    expect(stream.status).toBe(HTTP_FORBIDDEN);
  });
});

describe("a client on this machine that is not the hosted dashboard", () => {
  it("is unchanged: no origin needs no secret on any route or on the event stream, and /ws/mesh is gone", async () => {
    expect((await get("/api/agents")).status).toBe(HTTP_OK);
    expect((await get("/api/rooms")).status).toBe(HTTP_OK);
    expect((await get(PROBE_PATH)).status).toBe(HTTP_OK);
    expect(
      (
        await get("/api/action", {
          headers: { "Content-Type": "application/json" },
          method: "POST",
          body: '{"action":"list_agents"}',
        })
      ).status,
    ).toBe(HTTP_OK);
    const stream = await openEventStreamHttp(undefined, undefined);
    expect(stream.status).toBe(HTTP_OK);
    await stream.close();

    const removedWs = await openSocket("/ws/mesh", undefined, undefined);
    expect(removedWs.opened).toBe(false);
    expect(removedWs.status).toBe(HTTP_NOT_FOUND);
  });

  it("is unchanged: this server's own origin needs no secret", async () => {
    const own = `http://127.0.0.1:${String(port)}`;

    expect(
      (await get("/api/agents", { headers: { origin: own } })).status,
    ).toBe(HTTP_OK);
    const stream = await openEventStreamHttp(own, undefined);
    expect(stream.status).toBe(HTTP_OK);
    await stream.close();
  });
});

describe("the pairing page", () => {
  it("is served to a person at this machine, with the link that opens the dashboard with the secret", async () => {
    const answer = await get("/pair", {
      headers: { "sec-fetch-site": "none" },
    });

    expect(answer.status).toBe(HTTP_OK);
    expect(answer.body).toContain(`href="${dashboardPairingUrl(secret())}"`);
    expect(answer.headers["x-frame-options"]).toBe("DENY");
    expect(answer.headers["cache-control"]).toBe("no-store");
  });

  it("is served without fetch metadata, as an older browser or a command-line client sends it", async () => {
    expect((await get("/pair")).status).toBe(HTTP_OK);
  });

  it.each(["cross-site", "same-site"])(
    "is refused to a request another site started (%s)",
    async (site) => {
      const answer = await get("/pair", {
        headers: { "sec-fetch-site": site },
      });

      expect(answer.status).toBe(HTTP_FORBIDDEN);
      expect(answer.body).not.toContain(secret());
    },
  );
});
