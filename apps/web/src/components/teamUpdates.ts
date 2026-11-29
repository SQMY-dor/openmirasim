import { useEffect, useState } from "react";
import type { TeamClient } from "../protocol/teamClient";

export function useTeamUpdates(api: TeamClient | undefined) {
  const [revision, setRevision] = useState(0);
  const [reconnecting, setReconnecting] = useState(false);
  useEffect(() => {
    setRevision(0);
    setReconnecting(false);
    if (!api) return;
    const controller = new AbortController();
    let timer: number | undefined;
    let after = 0;
    let delay = 1000;
    async function poll() {
      try {
        const { seq } = await api!.changes(after, controller.signal);
        if (controller.signal.aborted) return;
        if (!Number.isSafeInteger(seq) || seq < 0) throw new Error("无效的空间更新序号");
        if (after !== seq) { after = seq; setRevision(seq); }
        setReconnecting(false);
        delay = 1000;
        timer = window.setTimeout(poll, 0);
      } catch {
        if (controller.signal.aborted) return;
        setReconnecting(true);
        timer = window.setTimeout(poll, delay);
        delay = Math.min(15000, delay * 2);
      }
    }
    void poll();
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [api]);
  return { revision, reconnecting };
}
