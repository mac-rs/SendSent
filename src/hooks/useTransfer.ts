import { useEffect, useState } from "react";
import { onTransferEvent, onHistoryRecord } from "../lib/events";
import { listTransferHistory, clearTransferHistory } from "../lib/invoke";
import type { HistoryRecord, Manifest } from "../lib/types";

export interface RequestView {
  session_id: string; sender_name: string; count: number; size: number;
}
export interface ProgressView {
  session_id: string; bytes_done: number; bytes_total: number;
  files_done: number; files_total: number; speed_bps: number; done: boolean; error?: string;
  filenames?: string[]; started_at?: number; ended_at?: number;
  direction?: "send" | "recv";
}

// 模块级存储:发送端文件名(发送方没有 Request 事件,通过此 Map 补名字)
const sendFilenames = new Map<string, string[]>();
// 方向:收到 Request 的是接收,调用 registerSendFilenames 的是发送
const directions = new Map<string, "send" | "recv">();
export function registerSendFilenames(sessionId: string, names: string[]) {
  sendFilenames.set(sessionId, names);
  directions.set(sessionId, "send");
}

export function useTransfer() {
  const [request, setRequest] = useState<RequestView | null>(null);
  const [progress, setProgress] = useState<Record<string, ProgressView>>({});
  const [manifests] = useState<Record<string, Manifest>>({});
  const [history, setHistory] = useState<HistoryRecord[]>([]);

  useEffect(() => {
    let un: (() => void) | undefined;
    (async () => {
      listTransferHistory().then(setHistory).catch(() => {});
      un = await onHistoryRecord((r) =>
        setHistory((cur) => [r, ...cur.filter((x) => x.session_id !== r.session_id)])
      );
    })();
    return () => { un?.(); };
  }, []);

  useEffect(() => {
    let un: (() => void) | undefined;
    (async () => {
      un = await onTransferEvent((ev) => {
        if (ev.kind === "Request") {
          manifests[ev.session_id] = ev.manifest;
          directions.set(ev.session_id, "recv");
          setRequest({
            session_id: ev.session_id,
            sender_name: ev.sender.name,
            count: ev.manifest.total_count,
            size: ev.manifest.total_size,
          });
        } else if (ev.kind === "Progress") {
          setProgress((cur) => {
            const prev = cur[ev.session_id];
            const fromManifest = manifests[ev.session_id]?.files
              ?.filter((f) => f.kind === "File")
              .map((f) => f.name) ?? [];
            const fromSender = sendFilenames.get(ev.session_id) ?? [];
            const names = fromManifest.length > 0 ? fromManifest : fromSender;
            return {
              ...cur,
              [ev.session_id]: {
                session_id: ev.session_id, bytes_done: ev.bytes_done, bytes_total: ev.bytes_total,
                files_done: ev.files_done, files_total: ev.files_total, speed_bps: ev.speed_bps, done: false,
                filenames: names.length > 0 ? names : prev?.filenames,
                started_at: prev?.started_at ?? Date.now(),
                direction: directions.get(ev.session_id) ?? prev?.direction,
              },
            };
          });
        } else {
          const completed = ev.state === "completed";
          setProgress((cur) => {
            const prev = cur[ev.session_id];
            return {
              ...cur,
              [ev.session_id]: {
                session_id: ev.session_id,
                bytes_done: completed ? (prev?.bytes_total ?? prev?.bytes_done ?? 0) : (prev?.bytes_done ?? 0),
                bytes_total: prev?.bytes_total ?? 0,
                files_done: completed ? (prev?.files_total ?? prev?.files_done ?? 0) : (prev?.files_done ?? 0),
                files_total: prev?.files_total ?? 0,
                speed_bps: 0,
                done: true,
                error: ev.state !== "completed" ? ev.state : undefined,
                filenames: prev?.filenames,
                started_at: prev?.started_at,
                ended_at: Date.now(),
                direction: prev?.direction ?? directions.get(ev.session_id),
              },
            };
          });
          setRequest((r) => (r && r.session_id === ev.session_id ? null : r));
        }
      });
    })();
    return () => { un?.(); };
  }, []);

  const clearHistory = async () => {
    await clearTransferHistory();
    setHistory([]);
  };

  return { request, progress, history, clearHistory, clearRequest: () => setRequest(null) };
}
