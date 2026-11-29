import type { Schedule, ScheduleRun, ScheduleSpec } from "../protocol/types";
import type { Weekday } from "../generated/Weekday";

export const weekdays: Weekday[] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
export const dayNames: Record<Weekday, string> = {
  mon: "周一", tue: "周二", wed: "周三", thu: "周四", fri: "周五", sat: "周六", sun: "周日",
};
export const browserZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
const dateTime = new Intl.DateTimeFormat("zh-CN", {
  year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
  hourCycle: "h23",
});
export const localStamp = (ms: number) => dateTime.format(ms);
const two = (value: number) => String(value).padStart(2, "0");
export const clockLabel = (minute: number) => `${two(Math.floor(minute / 60))}:${two(minute % 60)}`;
export const offsetLabel = (offset: number) => `UTC${offset >= 0 ? "+" : "−"}${clockLabel(Math.abs(offset))}`;

/** A datetime-local input has no zone. Keep exact milliseconds when editing an old anchor. */
export function localInput(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}.${String(d.getMilliseconds()).padStart(3, "0")}`;
}

export function scheduleLabel(spec: ScheduleSpec): string {
  if (spec.kind === "once") return `单次 · ${localStamp(spec.at)}`;
  if (spec.kind === "every") {
    if (spec.interval_secs % 3600 === 0) return `每 ${spec.interval_secs / 3600} 小时`;
    if (spec.interval_secs % 60 === 0) return `每 ${spec.interval_secs / 60} 分钟`;
    return `每 ${spec.interval_secs} 秒`;
  }
  const days = spec.weekdays ?? [];
  const repeat = !days.length || days.length === 7 ? "每天"
    : weekdays.slice(0, 5).every(d => days.includes(d)) && days.length === 5 ? "工作日"
    : weekdays.filter(d => days.includes(d)).map(d => dayNames[d]).join("、");
  return `${repeat} ${clockLabel(spec.minute_of_day)} · ${offsetLabel(spec.utc_offset_minutes ?? 0)}`;
}

export function schedulePrompt(schedule: Schedule): string {
  return schedule.target.prompt.content.filter(c => c.type === "text").map(c => c.text).join("\n");
}

export function runStatus(run: ScheduleRun): string {
  const delivery = run.outcome;
  if (delivery.outcome === "failed") return "投递失败";
  if (delivery.outcome === "skipped") return ({
    creator_disabled: "创建者已停用", creator_not_allowed: "创建者无执行权限",
    previous_run_active: "上次仍在运行", missed: "错过触发时间",
  })[delivery.reason];
  const execution = run.execution;
  if (!execution) return "已投递";
  switch (execution.state) {
    case "queued": return "排队中";
    case "running": return "运行中";
    case "waiting_approval": return "等待审批";
    case "unknown": return "结果未知";
    case "queue_ended": return ({
      withdrawn: "已撤回", dropped: "队列已清除", failed: "启动失败", started: "已出队",
    })[execution.reason.reason];
    case "finished": return ({
      end_turn: "已完成", failed: "执行失败", cancelled: "已取消", refusal: "智能体拒绝执行",
      max_tokens: "达到 Token 上限", max_turn_requests: "达到请求上限",
    })[execution.stop_reason];
  }
}

export function runFailure(run: ScheduleRun): string | undefined {
  if (run.outcome.outcome === "failed") return run.outcome.error;
  if (run.execution?.state === "finished") return run.execution.error;
  if (run.execution?.state === "queue_ended" && run.execution.reason.reason === "failed") {
    return run.execution.reason.error;
  }
  return undefined;
}
