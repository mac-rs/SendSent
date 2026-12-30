import { useEffect, useEffectEvent, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { sendFiles } from "../lib/invoke";
import { progressLabel } from "../hooks/useTransfer";
import type { PlatformAppProps } from "../platforms/types";
import { PlusIcon, SendIcon, XIcon, FileIcon, ChevronRightIcon } from "./Icons";

export function useFileDrop(props: PlatformAppProps, stage: (paths: string[]) => void) {
  const [hovering, setHovering] = useState<string | null>(null);
  const receive = useEffectEvent((id: string | null, paths: string[]) => {
    if (props.request || props.addSheetOpen || props.prefsOpen || props.cmdOpen) return;
    const peer = props.peers.find(p => p.device_id === id);
    if (peer) props.selectOnly(peer);
    stage(paths);
  });
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window) || props.tab !== "devices") return;
    let disposed = false;
    const sub = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (disposed) return;
      if (payload.type === "leave") { setHovering(null); return; }
      const { x, y } = payload.position;
      const node = document.elementFromPoint(x / devicePixelRatio, y / devicePixelRatio);
      const id = node?.closest<HTMLElement>("[data-peer]")?.dataset.peer ?? null;
      if (payload.type === "drop") {
        setHovering(null);
        if (payload.paths.length) receive(id, payload.paths);
      } else setHovering(id);
    });
    return () => { disposed = true; sub.then(stop => stop()).catch(() => {}); };
  }, [props.tab]);
  return hovering;
}

const filename = (path: string) => path.split(/[\\/]/).pop() || path;

export function SendDock({ app, paths, stage }: {
  app: PlatformAppProps; paths: string[]; stage: (paths: string[]) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const lock = useRef(false);
  const { selected, clearSelection, registerSend, setTab } = app;
  const transfers = Object.values(app.progress);
  const active = transfers.filter(p => !p.done);
  const recent = active[0] ?? transfers[transfers.length - 1];
  const names = selected.map(p => p.name).join("、");

  async function pick() {
    try {
      const result = await open({ multiple: true, directory: false });
      if (result?.length) { stage(result); setMessage(""); }
    } catch (error) { setMessage("无法选择文件，" + String(error)); }
  }

  async function send() {
    if (!paths.length || !selected.length || lock.current) return;
    lock.current = true;
    setBusy(true);
    setMessage("");
    const filenames = paths.map(filename);
    const secure = localStorage.getItem("sendsent.secure") === "true";
    const verify = localStorage.getItem("sendsent.verify") === "true";
    const results = await Promise.allSettled(selected.map(async peer => {
      const id = await sendFiles(peer.device_id, paths, secure, verify);
      registerSend(id, peer, filenames);
    }));
    const failed = selected.filter((_, i) => results[i].status === "rejected");
    if (failed.length) {
      setMessage(failed.map(p => p.name).join("、") + " 未能启动传输，请重新选择设备");
    } else stage([]);
    clearSelection();
    setBusy(false);
    lock.current = false;
  }

  return <div className="ss-feet">
    {message && <button role="alert" className="ss-message" onClick={() => setMessage("")}>{message}<XIcon size={14}/></button>}
    {!paths.length && !selected.length && recent ?
      <button className="ss-now" onClick={() => setTab("transfers")}>
        <span>{active.length > 1 ? active.length + " 项传输进行中" : [progressLabel(recent), recent.peerName].filter(Boolean).join(" · ")}</span>
        {active.length === 1 && recent.state === "transferring" && recent.bytes_total > 0 && <progress max={recent.bytes_total} value={recent.bytes_done}/>}
        <ChevronRightIcon size={16}/>
      </button> :
      <div className="ss-dock">
        {(paths.length > 0 || selected.length > 0) && <button className="ss-tool" aria-label="取消选择"
          disabled={busy} onClick={() => { clearSelection(); stage([]); setMessage(""); }}><XIcon size={16}/></button>}
        {!paths.length ? <>
          <span title={names}>{names || "或将文件拖到设备上"}</span>
          <button className="ss-primary" onClick={pick}><PlusIcon size={16}/>选择文件</button>
        </> : <>
          <button disabled={busy} className="ss-files" onClick={pick} title={paths.map(filename).join("\n")}>
            <FileIcon size={17}/><span>{filename(paths[0])}{paths.length > 1 && " 等 " + paths.length + " 项"}</span>
          </button>
          <button className="ss-primary" disabled={busy || !selected.length} onClick={send} title={names}>
            <SendIcon size={16}/>{busy ? "正在创建" : selected.length ? "发给 " + selected.length + " 台" : "请选择设备"}
          </button>
        </>}
      </div>}
  </div>;
}
