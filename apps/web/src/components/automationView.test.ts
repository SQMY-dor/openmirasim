import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { NewSchedule } from "../protocol/types";
import { MockOpenMirasimClient } from "../protocol/mockClient";
import { nextScheduleAt } from "../protocol/scheduleTime";
import { runStatus, scheduleLabel } from "./automationView";

describe("automation timetables", () => {
  it("finds the next Shanghai workday across a UTC date boundary", () => {
    const spec = {kind: "daily", minute_of_day: 30, utc_offset_minutes: 480, weekdays: ["mon", "tue", "wed", "thu", "fri"]} as const;
    const daily = {...spec, weekdays: [...spec.weekdays]};
    expect(nextScheduleAt(daily, Date.parse("2026-11-27T01:00:00+08:00"))).toBe(Date.parse("2026-11-30T00:30:00+08:00"));
    expect(scheduleLabel(daily)).toBe("工作日 00:30 · UTC+08:00");
    expect(nextScheduleAt({kind: "every", start_at: 3000, interval_secs: 60}, 63_000)).toBe(123_000);
    expect(nextScheduleAt({kind: "once", at: 3000}, 3000)).toBeUndefined();
  });
});

describe("local automation preview", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-11-29T09:00:00+08:00"));
    const data = new Map<string, string>();
    vi.stubGlobal("window", {setTimeout, clearTimeout, localStorage: {
      getItem: (key: string) => data.get(key) ?? null,
      setItem: (key: string, value: string) => data.set(key, value),
    }});
  });
  afterEach(() => { vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); });
  it("runs real mock turns, respects pause and overlap, and keeps old results after editing", async () => {
    const client = new MockOpenMirasimClient();
    const original = (await client.listSessions())[0].id;
    const at = Date.now() + 60_000;
    const req: NewSchedule = {name: "巡检", spec: {kind: "every", start_at: at, interval_secs: 60}, target: {
      kind: "new_session", config: {harness_id: "mock", cwd: "/tmp", sandbox: "direct"},
      prompt: {content: [{type: "text", text: "检查测试结果"}]},
    }};
    const s = await client.createSchedule(req);
    expect((await client.setScheduleEnabled(s.id, false)).next_run_at).toBeUndefined();
    await vi.advanceTimersByTimeAsync(61_000);
    expect(await client.listScheduleRuns(s.id)).toHaveLength(0);
    const [first, skipped] = await Promise.all([client.triggerSchedule(s.id), client.triggerSchedule(s.id)]);
    expect(runStatus(first)).toBe("运行中");
    expect(runStatus(skipped)).toBe("上次仍在运行");
    if (first.outcome.outcome !== "session_started") throw Error("missing fresh session");
    expect(first.outcome.session_id).not.toBe(original);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(runStatus((await client.listScheduleRuns(s.id)).find(r => r.id === first.id)!)).toBe("已完成");
    const resumed = await client.setScheduleEnabled(s.id, true);
    expect(resumed.next_run_at).toBe(at + 60_000);
    await vi.advanceTimersByTimeAsync(resumed.next_run_at! - Date.now() + 2000);
    const timed = (await client.listScheduleRuns(s.id)).find(r => !r.manual);
    expect(timed?.scheduled_for).toBe(at + 60_000);
    expect(timed && runStatus(timed)).toBe("已完成");
    await client.updateSchedule(s.id, {...req, name: "改名", target: {kind: "session", session_id: original, prompt: req.target.prompt}});
    expect((await client.listScheduleRuns(s.id)).map(r => r.id)).toContain(first.id);
    const routed = await client.triggerSchedule(s.id);
    expect(routed.outcome).toMatchObject({outcome: "delivered", session_id: original});
    expect((await client.fetchEvents(first.outcome.session_id, 0)).at(-1)?.payload).toMatchObject({type: "status_changed", to: "idle"});
  });
});
