import { describe, expect, it } from "vitest";
import type { UsageTotals } from "../generated/UsageTotals";
import { DAY, chartBuckets, recentDays, slotLabel, startOfDay } from "./usageView";

const totals: UsageTotals = {
  held: 1, measured: 1, rejected: 0, unverified: 1, charged: 13, pending: 8,
  tokens: { input: 1, output: 2, cache_read: 3, cache_write: 4 },
};

describe("usage chart", () => {
  it("uses inclusive UTC calendar dates even when local midnight differs", () => {
    const now = Date.parse("2026-04-01T00:30:00+08:00");
    expect(recentDays(7, now)).toEqual({ start: "2026-03-25", end: "2026-03-31" });
    expect(startOfDay("2026-03-31")).toBe(Date.UTC(2026, 2, 31));
  });
  it("preserves zero-use days, cached tokens, and held or unverified calls", () => {
    const rows = [{ day: DAY, totals }];
    for (const [metric, value] of [["charged", 13], ["calls", 3], ["tokens", 10]] as const) {
      expect(chartBuckets(0, 3 * DAY, rows, metric).map(row => row.value)).toEqual([0, value, 0]);
    }
  });
  it("bounds bar count and keeps the final partial bucket in a long window", () => {
    const rows = [{ day: 364 * DAY, totals }, { day: 0, totals }];
    const bars = chartBuckets(0, 365 * DAY, rows, "charged");
    expect(bars.length).toBeLessThanOrEqual(30);
    expect(bars.at(-1)?.end).toBe(365 * DAY - 1);
    expect(bars.reduce((sum, row) => sum + row.value, 0)).toBe(26);
  });
  it("names all 32 configured priority slots without exposing config labels", () => {
    expect([1, 2, 26, 27, 32].map(slotLabel)).toEqual(["套餐 A", "套餐 B", "套餐 Z", "套餐 AA", "套餐 AF"]);
  });
});
