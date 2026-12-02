import "@xterm/xterm/css/xterm.css";
import { useEffect, useState } from "react";
import type { TerminalView, TerminalViewProps } from "./TerminalView";

export function TerminalPanel(props: TerminalViewProps) {
  const [View, setView] = useState<typeof TerminalView>();
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    import("./TerminalView").then(
      ({ TerminalView }) => { if (active) setView(() => TerminalView); },
      () => { if (active) setFailed(true); },
    );
    return () => { active = false; };
  }, [attempt]);

  if (View) return <View {...props} />;
  return (
    <section className="terminal-stage" aria-label="原生 PTY 终端">
      <div className="terminal-toolbar" role="status">
        <span>{failed ? "终端组件加载失败" : "正在加载终端…"}</span>
        {failed && (
          <button type="button" className="btn btn-sm" onClick={() => {
            setFailed(false);
            setAttempt(value => value + 1);
          }}>
            重试
          </button>
        )}
      </div>
    </section>
  );
}
