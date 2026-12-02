import { describe, expect, it, vi } from "vitest";
import { HttpOpenMirasimClient } from "../protocol/httpClient";
import { sessionDraft } from "./sessionDraft";

describe("session composer drafts", () => {
  const client = () => new HttpOpenMirasimClient("https://example.test", "test");

  it("shares unsent text across views of one session and isolates other sessions and connections", () => {
    const connection = client();
    const draft = sessionDraft(connection, "a");
    draft.edit("line one\nline two");
    expect(sessionDraft(connection, "b").getSnapshot().text).toBe("");
    expect(sessionDraft(client(), "a").getSnapshot().text).toBe("");
    expect(sessionDraft(connection, "a").getSnapshot().text).toBe("line one\nline two");
  });

  it("keeps newer edits and prevents a duplicate send when reopening during a request", async () => {
    const connection = client();
    const draft = sessionDraft(connection, "a");
    draft.edit(" first ");
    let accept!: (accepted: boolean) => void;
    const pending = new Promise<boolean>(resolve => { accept = resolve; });
    const send = vi.fn(() => pending);
    const request = draft.send(send);
    expect(send).toHaveBeenCalledWith("first");

    const reopened = sessionDraft(connection, "a");
    expect(reopened.getSnapshot().sending).toBe(true);
    reopened.edit("second");
    await reopened.send(send);
    expect(send).toHaveBeenCalledTimes(1);
    accept(true);
    await request;
    expect(reopened.getSnapshot()).toEqual({ text: "second", sending: false });
  });

  it("keeps rejected drafts for retry and clears an accepted draft that has no new edits", async () => {
    const draft = sessionDraft(client(), "a");
    draft.edit(" retry me ");
    await draft.send(async () => false);
    expect(draft.getSnapshot()).toEqual({ text: " retry me ", sending: false });
    await expect(draft.send(async () => { throw new Error("offline"); })).rejects.toThrow("offline");
    expect(draft.getSnapshot()).toEqual({ text: " retry me ", sending: false });
    await draft.send(async () => true);
    expect(draft.getSnapshot()).toEqual({ text: "", sending: false });
  });
});
