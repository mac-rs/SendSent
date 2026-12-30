import { useEffect, useState } from "react";
import { onTransferEvent, onHistoryRecord } from "../lib/events";
import { listTransferHistory, clearTransferHistory } from "../lib/invoke";
import type { HistoryRecord, Manifest, Peer, SessionState } from "../lib/types";

export interface RequestView {
  session_id: string; sender_name: string; count: number; size: number;
  files: Manifest["files"]; platform: Peer["platform"];
}
export interface ProgressView {
  session_id: string; bytes_done: number; bytes_total: number;
  files_done: number; files_total: number; speed_bps: number; done: boolean; error?: string;
  filenames?: string[]; started_at?: number; ended_at?: number;
  direction?: "send" | "recv"; peerID?: string; peerName?: string; state?: SessionState;
}

export function progressLabel(p: ProgressView) {
  if (p.error) return p.error === "rejected" ? "已拒绝" : p.error === "cancelled" ? "已取消" : "传输失败";
  if (p.done) return p.direction === "recv" ? "已保存" : "已送达";
  switch (p.state) {
    case "connecting": return "正在连接";
    case "awaiting_accept": return "等待接收";
    case "finalizing": return "正在完成";
    default: return p.direction === "recv" ? "正在接收" : "正在发送";
  }
}

function initial(session_id: string): ProgressView {
  return { session_id, bytes_done: 0, bytes_total: 0, files_done: 0, files_total: 0,
    speed_bps: 0, started_at: Date.now(), done: false, state: "connecting" };
}

export function useTransfer() {
  const [requests, setRequests] = useState<RequestView[]>([]);
  const [progress, setProgress] = useState<Record<string, ProgressView>>({});
  const [history, setHistory] = useState<HistoryRecord[]>([]);

  // The first event (even Finished on a failed connection) can beat the invoke response.
  function registerSend(id: string, peer: Peer, filenames: string[]) {
    setProgress(cur => ({ ...cur, [id]: {
      ...(cur[id] ?? initial(id)), direction: "send", filenames, peerID: peer.device_id, peerName: peer.name,
    } }));
  }

  useEffect(() => {
    let disposed = false;
    const incoming = new Map<string, Partial<ProgressView>>();
    const timers = new Set<number>();
    const records = onHistoryRecord(record => {
      if (!disposed) setHistory(cur => [record, ...cur.filter(r => r.session_id !== record.session_id)].slice(0, 200));
    });
    listTransferHistory().then(items => {
      if (!disposed) setHistory(cur => [...cur, ...items.filter(item => !cur.some(r => r.session_id === item.session_id))]);
    }).catch(() => {});

    const events = onTransferEvent(ev => {
      if (disposed) return;
      const id = ev.session_id;
      if (ev.kind === "Request") {
        const { sender, manifest } = ev;
        if (incoming.has(id)) return;
        incoming.set(id, { direction: "recv", peerID: sender.device_id, peerName: sender.name,
          filenames: manifest.files.filter(f => f.kind === "File").map(f => f.name) });
        setRequests(cur => [...cur, { session_id: id, sender_name: sender.name, platform: sender.platform,
          count: manifest.total_count, size: manifest.total_size, files: manifest.files }]);
        return;
      }
      const metadata = incoming.get(id);
      if (ev.kind === "Progress") {
        setProgress(cur => cur[id]?.done ? cur : {
          ...cur, [id]: { ...(cur[id] ?? initial(id)), ...metadata, ...ev },
        });
        return;
      }
      incoming.delete(id);
      setRequests(cur => cur.filter(r => r.session_id !== id));
      setProgress(cur => {
        const previous = cur[id] ?? initial(id);
        const completed = ev.state === "completed";
        return { ...cur, [id]: {
          ...previous, ...metadata, done: true, ended_at: Date.now(), speed_bps: 0,
          error: completed ? undefined : ev.state,
          bytes_done: completed ? previous.bytes_total : previous.bytes_done,
          files_done: completed ? previous.files_total : previous.files_done,
        } };
      });
      const timer = window.setTimeout(() => {
        timers.delete(timer);
        setProgress(cur => {
          const next = { ...cur };
          delete next[id];
          return next;
        });
      }, 5000);
      timers.add(timer);
    });
    return () => {
      disposed = true;
      timers.forEach(t => window.clearTimeout(t));
      for (const subscription of [records, events]) subscription.then(stop => stop()).catch(() => {});
    };
  }, []);

  const clearHistory = async () => {
    await clearTransferHistory();
    setHistory([]);
  };
  const request = requests[0] ?? null;
  const clearRequest = () => setRequests(cur => cur.filter(r => r.session_id !== request?.session_id));
  return { request, progress, history, clearHistory, clearRequest, registerSend };
}
