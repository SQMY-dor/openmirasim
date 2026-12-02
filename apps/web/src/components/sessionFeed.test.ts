import { afterEach, describe, expect, it, vi } from "vitest";
import { HttpOpenMirasimClient } from "../protocol/httpClient";
import { MockOpenMirasimClient } from "../protocol/mockClient";
import { WIRE_PROTOCOL_VERSION, type ServerMessage } from "../protocol/types";
import { subscribeSessionFeed } from "./sessionFeed";

afterEach(() => vi.unstubAllGlobals());

describe("session event replay", () => {
  it("requests missing initial events and waits for the new subscription head before going live", () => {
    const socket = {
      readyState: 1, send: vi.fn(), close: vi.fn(),
      onopen: null as (() => void) | null,
      onmessage: null as ((frame: { data: string }) => void) | null,
    };
    vi.stubGlobal("window", globalThis);
    vi.stubGlobal("WebSocket", class {
      static OPEN = 1;
      constructor() { return socket; }
    });
    const frame = (message: ServerMessage) => socket.onmessage!({ data: JSON.stringify(message) });
    const subscribed = (head: number) => frame({ type: "subscribed", session_id: "s", head_seq: head });
    const event = (seq: number) => frame({ type: "event", event: {
      session_id: "s", seq, ts: seq, payload: { type: "error", message: String(seq) },
    } });
    const accepted: number[] = [];
    const onStateChange = vi.fn();
    const close = subscribeSessionFeed(new HttpOpenMirasimClient("https://example.test", "token"), "s", "idle", {
      onProjection() {},
      onAcceptedEvent(record) { accepted.push(record.seq); },
      onStateChange,
    });

    try {
      socket.onopen!();
      frame({ type: "welcome", protocol_version: WIRE_PROTOCOL_VERSION, server_version: "test" });
      subscribed(0);
      event(2);
      expect(accepted).toEqual([]);
      expect(JSON.parse(socket.send.mock.lastCall![0])).toEqual({ type: "subscribe", session_id: "s", last_seq: 0 });
      expect(onStateChange).toHaveBeenLastCalledWith("catching_up", null);
      // A queued frame from the previous subscription may arrive before the ACK.
      event(1);
      expect(onStateChange).toHaveBeenLastCalledWith("catching_up", null);
      subscribed(3);
      event(1);
      event(2);
      expect(onStateChange).toHaveBeenLastCalledWith("catching_up", null);
      event(3);
      expect(onStateChange).toHaveBeenLastCalledWith("connected", null);
      expect(accepted).toEqual([1, 2, 3]);
    } finally {
      close();
    }
  });

  it("replays mock events arriving just after subscription or during history delivery in order", async () => {
    const stored = new Map<string, string>();
    vi.stubGlobal("window", { localStorage: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
    } });
    const client = new MockOpenMirasimClient();
    const [session] = await client.listSessions();
    const accepted: number[] = [];
    const close = subscribeSessionFeed(client, session.id, "idle", {
      onProjection() {}, onStateChange() {},
      onAcceptedEvent(record) {
        accepted.push(record.seq);
        if (record.seq === 1) void client.resumeQueue(session.id);
      },
    });
    await client.resumeQueue(session.id);
    const head = session.head_seq + 2;
    expect(accepted).toEqual(Array.from({ length: head }, (_, index) => index + 1));
    close();
  });
});
