import type { ScheduleSpec } from "./types";
import type { Weekday } from "../generated/Weekday";

const dayMs = 86_400_000;
const calendarDays: Weekday[] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/** Preview the same strictly-future slot as the server, including its stored fixed offset. */
export function nextScheduleAt(spec: ScheduleSpec, now: number): number | undefined {
  if (spec.kind === "once") return spec.at > now ? spec.at : undefined;
  if (spec.kind === "every") {
    const step = spec.interval_secs * 1000;
    if (!Number.isSafeInteger(step) || step <= 0) return undefined;
    if (now < spec.start_at) return spec.start_at;
    return spec.start_at + (Math.floor((now - spec.start_at) / step) + 1) * step;
  }
  const offset = (spec.utc_offset_minutes ?? 0) * 60_000;
  const today = Math.floor((now + offset) / dayMs);
  for (let i = 0; i <= 7; i++) {
    const midnight = (today + i) * dayMs;
    const weekday = calendarDays[new Date(midnight).getUTCDay()];
    const at = midnight + spec.minute_of_day * 60_000 - offset;
    if (at > now && (!spec.weekdays?.length || spec.weekdays.includes(weekday))) return at;
  }
  return undefined;
}
