import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import { Download, Play, RotateCcw, Square, Terminal as TermIcon } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { OpenMirasimClient } from "../protocol/client";
import type { SessionId } from "../protocol/types";

export interface TerminalViewProps {
  sessionId: SessionId;
  client: OpenMirasimClient;
  theme: "dark" | "light";
  writable: boolean;
}

type PtyConnState = "connecting" | "connected" | "readonly" | "exited" | "error";

interface PtyControlFrame {
  type: "ready" | "lagged" | "exited" | "pong" | "error";
  cols?: number;
  rows?: number;
  writable?: boolean;
  recording?: boolean;
  skipped?: number;
  code?: number | null;
  message?: string;
}

function terminalTheme(mode: "dark" | "light") {
  if (mode === "light") {
    return {
      background: "#f5f7fc",
      foreground: "#141824",
      cursor: "#17785f",
      cursorAccent: "#ffffff",
      selectionBackground: "rgba(23, 120, 95, 0.22)",
      selectionForeground: "#141824",
      black: "#141824",
      red: "#b82832",
      green: "#10694f",
      yellow: "#8a5600",
      blue: "#1d57a8",
      magenta: "#7b3294",
      cyan: "#0e6b74",
      white: "#475269",
      brightBlack: "#505b72",
      brightRed: "#c9313b",
      brightGreen: "#17785f",
      brightYellow: "#9c6200",
      brightBlue: "#2563c8",
      brightMagenta: "#8f3eb0",
      brightCyan: "#0d7482",
      brightWhite: "#2b354a",
    };
  }
  return {
    background: "#0a0f1e",
    foreground: "#f2f4fa",
    cursor: "#6cd7ba",
    cursorAccent: "#0a0f1e",
    selectionBackground: "rgba(108, 215, 186, 0.25)",
    black: "#151b2d",
    red: "#f59096",
    green: "#6cd7ba",
    yellow: "#f3bc68",
    blue: "#7db4ff",
    magenta: "#c49dff",
    cyan: "#67d8e8",
    white: "#d9e1f2",
    brightBlack: "#8e99b3",
    brightRed: "#ffa8ae",
    brightGreen: "#8ee6ce",
    brightYellow: "#fad089",
    brightBlue: "#a1caff",
    brightMagenta: "#d7baff",
    brightCyan: "#8be6f2",
    brightWhite: "#ffffff",
  };
}

const MOBILE_PTY_KEYS: { label: string; seq?: string; stickyCtrl?: boolean; title: string }[] = [
  { label: "Esc", seq: "\x1b", title: "Escape" },
  { label: "Tab", seq: "\t", title: "Tab 补全" },
  { label: "Ctrl", stickyCtrl: true, title: "粘滞 Ctrl 组合键" },
  { label: "↑", seq: "\x1b[A", title: "上箭头" },
  { label: "↓", seq: "\x1b[B", title: "下箭头" },
  { label: "←", seq: "\x1b[D", title: "左箭头" },
  { label: "→", seq: "\x1b[C", title: "右箭头" },
  { label: "|", seq: "|", title: "管道符 |" },
  { label: "/", seq: "/", title: "斜杠 /" },
  { label: "Ctrl+C", seq: "\x03", title: "发送中断信号 (Ctrl+C)" },
];

export function TerminalView({
  sessionId,
  client,
  theme,
  writable,
}: TerminalViewProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const replayAbortRef = useRef(false);
  const replayingRef = useRef(false);
  const writableRef = useRef(writable);
  const activeSessionRef = useRef(sessionId);
  const liveBufferRef = useRef<string[]>([]);
  const liveBufferBytesRef = useRef(0);
  const ctrlStickyRef = useRef(false);
  const sendInputRef = useRef<(seq: string) => void>(() => {});
  const MAX_REPLAY_LIVE_BUFFER = 512 * 1024;

  const [connState, setConnState] = useState<PtyConnState>("connecting");
  const [dims, setDims] = useState<{ cols: number; rows: number }>({
    cols: 100,
    rows: 30,
  });
  const [statusNote, setStatusNote] = useState<string | null>(null);
  const [replaying, setReplaying] = useState(false);
  const [ctrlSticky, setCtrlSticky] = useState(false);
  const [epoch, setEpoch] = useState(0);

  useEffect(() => {
    ctrlStickyRef.current = ctrlSticky;
  }, [ctrlSticky]);

  useEffect(() => {
    activeSessionRef.current = sessionId;
  }, [sessionId]);

  useEffect(() => {
    writableRef.current = writable;
    if (termRef.current && !replayingRef.current) {
      termRef.current.options.disableStdin = !writable;
      termRef.current.options.cursorBlink = writable;
    }
  }, [writable]);

  useEffect(() => {
    if (termRef.current) {
      termRef.current.options.theme = terminalTheme(theme);
    }
  }, [theme]);

  useEffect(() => {
    const container = hostRef.current;
    if (!container) return;

    replayAbortRef.current = true;
    replayingRef.current = false;
    liveBufferRef.current = [];
    liveBufferBytesRef.current = 0;
    setReplaying(false);
    setStatusNote(null);

    const term = new Terminal({
      cursorBlink: writableRef.current,
      disableStdin: !writableRef.current,
      convertEol: false,
      fontFamily: '"IBM Plex Mono", ui-monospace, SFMono-Regular, Menlo, monospace',
      fontSize: 13,
      lineHeight: 1.32,
      scrollback: 5000,
      theme: terminalTheme(theme),
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(container);
    try {
      fit.fit();
    } catch {
      // ignore initial layout measurement race
    }
    termRef.current = term;
    fitRef.current = fit;

    const initialCols = Math.max(40, term.cols || 100);
    const initialRows = Math.max(12, term.rows || 30);
    setDims({ cols: initialCols, rows: initialRows });

    const encoder = new TextEncoder();
    let decoder = new TextDecoder();
    const wsUrl = client.buildPtyWsUrl(sessionId, initialCols, initialRows);

    if (!wsUrl) {
      // Local Mock demo terminal fallback
      setConnState(writableRef.current ? "connected" : "readonly");
      term.writeln(
        "\x1b[36mOpenMirasim Mock PTY (xterm.js)\x1b[0m — 连接真实 om-server 后将直连 /ws/pty Binary 流。"
      );
      term.write("openmirasim$ ");
      let lineBuf = "";
      const handleMockData = (raw: string) => {
        if (!writableRef.current || replayingRef.current) return;
        let data = raw;
        if (ctrlStickyRef.current && data.length === 1) {
          const code = data.toLowerCase().charCodeAt(0);
          ctrlStickyRef.current = false;
          setCtrlSticky(false);
          if (code >= 97 && code <= 122) {
            data = String.fromCharCode(code - 96);
          }
        }
        for (const ch of data) {
          if (ch === "\x03") {
            lineBuf = "";
            term.write("^C\r\nopenmirasim$ ");
          } else if (ch === "\r") {
            term.write("\r\n");
            if (lineBuf.trim()) {
              term.writeln(`mock-pty: ${lineBuf.trim()}`);
            }
            lineBuf = "";
            term.write("openmirasim$ ");
          } else if (ch === "\x7f") {
            if (lineBuf.length > 0) {
              lineBuf = lineBuf.slice(0, -1);
              term.write("\b \b");
            }
          } else {
            lineBuf += ch;
            term.write(ch);
          }
        }
      };
      sendInputRef.current = handleMockData;
      const disposable = term.onData(handleMockData);

      const ro = new ResizeObserver(() => {
        try {
          fit.fit();
          setDims({ cols: term.cols, rows: term.rows });
        } catch {
          // ignore
        }
      });
      ro.observe(container);

      return () => {
        replayAbortRef.current = true;
        replayingRef.current = false;
        ro.disconnect();
        disposable.dispose();
        term.dispose();
        termRef.current = null;
        fitRef.current = null;
      };
    }

    setConnState("connecting");
    let ws: WebSocket;
    try {
      ws = new WebSocket(wsUrl);
    } catch (err) {
      setConnState("error");
      setStatusNote(
        err instanceof Error ? `PTY 连接失败: ${err.message}` : "PTY 连接失败"
      );
      return () => {
        term.dispose();
        termRef.current = null;
        fitRef.current = null;
      };
    }
    ws.binaryType = "arraybuffer";
    wsRef.current = ws;

    const sendResize = (cols: number, rows: number) => {
      setDims({ cols, rows });
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "resize", cols, rows }));
      }
    };

    const sendLiveChunk = (chunk: string) => {
      // Never forward terminal replies (e.g. DA/OSC responses triggered by `.cast` escape
      // sequences) or keystrokes to the live PTY while replaying a recording or read-only.
      if (!writableRef.current || replayingRef.current) return;
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(encoder.encode(chunk));
      }
    };
    sendInputRef.current = sendLiveChunk;

    const dataDisposable = term.onData((rawChunk) => {
      let chunk = rawChunk;
      if (ctrlStickyRef.current && chunk.length === 1) {
        const code = chunk.toLowerCase().charCodeAt(0);
        ctrlStickyRef.current = false;
        setCtrlSticky(false);
        if (code >= 97 && code <= 122) {
          chunk = String.fromCharCode(code - 96);
        }
      }
      sendLiveChunk(chunk);
    });

    ws.onopen = () => {
      if (wsRef.current !== ws) return;
      try {
        fit.fit();
        sendResize(term.cols, term.rows);
      } catch {
        // ignore
      }
    };

    ws.onmessage = (ev) => {
      if (wsRef.current !== ws) return;
      if (ev.data instanceof ArrayBuffer) {
        const bytes = new Uint8Array(ev.data);
        const text = decoder.decode(bytes, { stream: true });
        if (replayingRef.current) {
          if (liveBufferBytesRef.current + text.length <= MAX_REPLAY_LIVE_BUFFER) {
            liveBufferRef.current.push(text);
            liveBufferBytesRef.current += text.length;
          }
          return;
        }
        term.write(text);
        return;
      }
      if (typeof ev.data === "string") {
        try {
          const ctrl = JSON.parse(ev.data) as PtyControlFrame;
          if (ctrl.type === "ready") {
            setConnState(ctrl.writable ? "connected" : "readonly");
            if (ctrl.cols && ctrl.rows) {
              setDims({ cols: ctrl.cols, rows: ctrl.rows });
            }
          } else if (ctrl.type === "lagged") {
            // Reset streaming UTF-8 decoder so a partial sequence before the gap cannot corrupt future text.
            decoder = new TextDecoder();
            setStatusNote(`终端输出较快，已跳过 ${ctrl.skipped ?? 0} 个积压块`);
          } else if (ctrl.type === "exited") {
            setConnState("exited");
            if (!replayingRef.current) {
              term.writeln(
                `\r\n\x1b[33m[PTY 进程已退出 code=${ctrl.code ?? "unknown"}]\x1b[0m`
              );
            }
          } else if (ctrl.type === "error" && ctrl.message) {
            setStatusNote(ctrl.message);
          }
        } catch {
          // ignore malformed control frames
        }
      }
    };

    ws.onerror = () => {
      if (wsRef.current !== ws) return;
      setConnState("error");
      setStatusNote("PTY WebSocket 连接异常");
    };

    ws.onclose = () => {
      if (wsRef.current !== ws) return;
      setConnState((prev) => (prev === "error" ? "error" : "exited"));
    };

    const ro = new ResizeObserver(() => {
      try {
        fit.fit();
        sendResize(term.cols, term.rows);
      } catch {
        // ignore
      }
    });
    ro.observe(container);

    return () => {
      replayAbortRef.current = true;
      replayingRef.current = false;
      liveBufferRef.current = [];
      liveBufferBytesRef.current = 0;
      ro.disconnect();
      dataDisposable.dispose();
      ws.onopen = null;
      ws.onmessage = null;
      ws.onerror = null;
      ws.onclose = null;
      ws.close();
      wsRef.current = null;
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId, client, epoch]);

  const handleRestartPty = useCallback(async () => {
    const targetSession = sessionId;
    setStatusNote(null);
    try {
      await client.killPty(targetSession);
    } catch {
      // ignore if already stopped
    }
    if (activeSessionRef.current === targetSession) {
      setEpoch((n) => n + 1);
    }
  }, [client, sessionId]);

  const handleReconnectPty = useCallback(() => {
    setStatusNote(null);
    setEpoch((n) => n + 1);
  }, []);

  const handleStopReplay = useCallback(() => {
    replayAbortRef.current = true;
  }, []);

  const handleReplayCast = useCallback(async () => {
    const term = termRef.current;
    if (!term || replayingRef.current) return;
    const targetSession = sessionId;
    replayingRef.current = true;
    setReplaying(true);
    replayAbortRef.current = false;
    liveBufferRef.current = [];
    liveBufferBytesRef.current = 0;
    term.options.disableStdin = true;
    term.options.cursorBlink = false;
    setStatusNote("正在加载 asciicast v2 (.cast) 录制（已隔离实时输入）…");
    try {
      const raw = await client.fetchPtyRecording(targetSession);
      if (
        replayAbortRef.current ||
        termRef.current !== term ||
        activeSessionRef.current !== targetSession
      ) {
        return;
      }
      const lines = raw.split("\n").filter((l) => l.trim().length > 0);
      if (lines.length === 0) {
        setStatusNote("录制文件为空");
        return;
      }
      term.clear();
      term.writeln("\x1b[36m--- 开始回放 asciicast v2 (.cast · 只读隔离模式) ---\x1b[0m");
      let prevTs = 0;
      for (let i = 1; i < lines.length; i += 1) {
        if (replayAbortRef.current || termRef.current !== term) break;
        try {
          const entry = JSON.parse(lines[i]) as [number, string, string];
          if (Array.isArray(entry) && entry[1] === "o" && typeof entry[2] === "string") {
            const delayMs = Math.min(120, Math.max(0, (entry[0] - prevTs) * 250));
            prevTs = entry[0];
            if (delayMs > 4) {
              await new Promise((r) => window.setTimeout(r, delayMs));
            }
            if (replayAbortRef.current || termRef.current !== term) break;
            term.write(entry[2]);
          }
        } catch {
          // ignore malformed line
        }
      }
      if (termRef.current === term) {
        if (!replayAbortRef.current) {
          term.writeln("\r\n\x1b[36m--- 回放结束 ---\x1b[0m");
          setStatusNote("asciicast v2 回放完成");
        } else {
          term.writeln("\r\n\x1b[33m--- 已退出回放 ---\x1b[0m");
          setStatusNote("已退出回放，恢复实时终端");
        }
      }
    } catch (err) {
      if (activeSessionRef.current === targetSession) {
        setStatusNote(err instanceof Error ? err.message : "加载 .cast 录制失败");
      }
    } finally {
      replayingRef.current = false;
      setReplaying(false);
      if (termRef.current === term) {
        term.options.disableStdin = !writableRef.current;
        term.options.cursorBlink = writableRef.current;
        if (liveBufferRef.current.length > 0) {
          for (const chunk of liveBufferRef.current) {
            term.write(chunk);
          }
        }
      }
      liveBufferRef.current = [];
      liveBufferBytesRef.current = 0;
    }
  }, [client, sessionId]);

  const handleDownloadCast = useCallback(async () => {
    try {
      const raw = await client.fetchPtyRecording(sessionId);
      const blob = new Blob([raw], { type: "application/x-asciicast" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `${sessionId}.cast`;
      a.click();
      window.setTimeout(() => URL.revokeObjectURL(url), 10_000);
    } catch (err) {
      setStatusNote(err instanceof Error ? err.message : "下载 .cast 失败");
    }
  }, [client, sessionId]);

  const stateChip = (() => {
    switch (connState) {
      case "connected":
        return { label: "PTY 已连接", cls: "ok" };
      case "readonly":
        return { label: "PTY 只读 (Viewer)", cls: "warn" };
      case "connecting":
        return { label: "连接 PTY…", cls: "warn" };
      case "error":
        return { label: "PTY 错误", cls: "err" };
      default:
        return { label: "PTY 已退出", cls: "" };
    }
  })();

  return (
    <section className="terminal-stage" id="pty-terminal-view" aria-label="原生 PTY 终端">
      <div className="terminal-toolbar">
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <TermIcon size={14} />
          <span className={`chip ${stateChip.cls}`} id="pty-status-chip">
            {stateChip.label}
          </span>
          <span className="chip">
            {dims.cols}×{dims.rows}
          </span>
          {statusNote && (
            <span className="terminal-note" id="pty-status-note">
              {statusNote}
            </span>
          )}
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
          {replaying ? (
            <button
              type="button"
              id="stop-replay-cast-btn"
              className="btn btn-sm"
              onClick={handleStopReplay}
              title="停止回放并恢复实时终端输出"
            >
              <Square size={12} />
              <span>停止回放</span>
            </button>
          ) : (
            <button
              type="button"
              id="replay-cast-btn"
              className="btn btn-sm"
              onClick={() => void handleReplayCast()}
              title="在隔离只读模式下回放 asciicast v2 (.cast) 录制"
            >
              <Play size={12} />
              <span>回放 .cast</span>
            </button>
          )}
          <button
            type="button"
            id="download-cast-btn"
            className="btn btn-sm"
            onClick={() => void handleDownloadCast()}
            title="下载 asciicast v2 (.cast) 录制文件"
          >
            <Download size={12} />
            <span>下载 .cast</span>
          </button>
          {!writable && (connState === "exited" || connState === "error") && (
            <button
              type="button"
              id="reconnect-pty-btn"
              className="btn btn-sm"
              onClick={handleReconnectPty}
              title="以只读模式重新连接终端流"
            >
              <RotateCcw size={12} />
              <span>重连终端</span>
            </button>
          )}
          {writable && (
            <button
              type="button"
              id="restart-pty-btn"
              className="btn btn-sm"
              onClick={() => void handleRestartPty()}
              title="终止并重新启动该会话的原生 Shell PTY"
            >
              <RotateCcw size={12} />
              <span>重启终端</span>
            </button>
          )}
        </div>
      </div>

      <div className="terminal-canvas" ref={hostRef} />

      {writable && (
        <div className="pty-mobile-bar" role="toolbar" aria-label="移动端终端快捷键">
          {MOBILE_PTY_KEYS.map((k) => (
            <button
              key={k.label}
              type="button"
              className={`pty-mobile-key ${k.stickyCtrl && ctrlSticky ? "active" : ""}`}
              aria-pressed={k.stickyCtrl ? ctrlSticky : undefined}
              title={k.title}
              disabled={replaying}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => {
                if (k.stickyCtrl) {
                  setCtrlSticky((v) => !v);
                } else if (k.seq) {
                  if (ctrlStickyRef.current) {
                    ctrlStickyRef.current = false;
                    setCtrlSticky(false);
                  }
                  sendInputRef.current(k.seq);
                }
                termRef.current?.focus();
              }}
            >
              {k.label}
            </button>
          ))}
        </div>
      )}
    </section>
  );
}
