import { useCallback, useEffect, useRef, useState } from "react";
import { listPeers, rescanPeers } from "../lib/invoke";
import { onPeerFound, onPeerLost } from "../lib/events";
import type { Peer } from "../lib/types";

const POLL_MS = 2000;

export function usePeers() {
  const [peers, setPeers] = useState<Peer[]>([]);
  const [refreshing, setRefreshing] = useState(false);
  const peersRef = useRef<Peer[]>([]);
  const inflightRef = useRef<Promise<number> | null>(null);
  // 记录 peer 事件序号:请求期间若有事件到达,跳过旧快照覆盖,稍后重新拉取。
  const eventSeqRef = useRef(0);

  const applyPeers = useCallback((fresh: Peer[]) => {
    peersRef.current = fresh;
    setPeers(fresh);
  }, []);

  const fetchPeers = useCallback(async (opts: { rescan?: boolean; silent?: boolean } = {}): Promise<number> => {
    if (inflightRef.current) return inflightRef.current;
    const seq = eventSeqRef.current;
    const run = (async () => {
      if (!opts.silent) setRefreshing(true);
      try {
        if (opts.rescan) {
          try { await rescanPeers(); } catch { /* 忽略单次重扫失败 */ }
        }
        const fresh = await listPeers();
        if (eventSeqRef.current === seq) {
          applyPeers(fresh);
        } else {
          window.setTimeout(() => { void fetchPeers({ silent: true }); }, 300);
        }
        return fresh.length;
      } catch {
        return peersRef.current.length;
      } finally {
        if (!opts.silent) setRefreshing(false);
      }
    })();
    inflightRef.current = run;
    try {
      return await run;
    } finally {
      if (inflightRef.current === run) inflightRef.current = null;
    }
  }, [applyPeers]);

  useEffect(() => {
    let disposed = false;
    let un1: (() => void) | undefined;
    let un2: (() => void) | undefined;
    (async () => {
      // 先注册监听再拉快照,避免启动窗口期的 Found 事件丢失
      un1 = await onPeerFound((p) => {
        eventSeqRef.current++;
        setPeers((cur) => {
          const idx = cur.findIndex((x) => x.device_id === p.device_id);
          const next = idx === -1
            ? [...cur, p]
            : cur.map((x) => (x.device_id === p.device_id ? p : x));
          peersRef.current = next;
          return next;
        });
      });
      un2 = await onPeerLost((id) => {
        eventSeqRef.current++;
        setPeers((cur) => {
          const next = cur.filter((x) => x.device_id !== id);
          peersRef.current = next;
          return next;
        });
      });
      if (disposed) {
        un1?.();
        un2?.();
        return;
      }
      void fetchPeers({ silent: true });
    })();

    // 兜底轮询 + 回到前台强制重扫,避免事件丢失或 mDNS 查询退避导致设备长期不出现
    const timer = window.setInterval(() => { void fetchPeers({ silent: true }); }, POLL_MS);
    const onFocus = () => {
      if (document.visibilityState === "visible") void fetchPeers({ rescan: true, silent: true });
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onFocus);
    return () => {
      disposed = true;
      un1?.();
      un2?.();
      window.clearInterval(timer);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onFocus);
    };
  }, [fetchPeers]);

  // 返回值:本次刷新发现的设备数(用于 ⌘R 后的 toast 反馈)
  const refresh = useCallback(async (): Promise<number> => {
    if (inflightRef.current) await inflightRef.current;
    const n = await fetchPeers({ rescan: true });
    return n ?? peersRef.current.length;
  }, [fetchPeers]);

  return { peers, refreshing, refresh };
}
