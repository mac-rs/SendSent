import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import { getDefaultSaveDir } from "../lib/invoke";

const key = "sendsent.receiveFolder";
export const receiveFolder = () => localStorage.getItem(key) || undefined;

export function SaveLocation() {
  const [fallback, setFallback] = useState("");
  const [folder, setFolder] = useState(receiveFolder);
  const [msg, setMsg] = useState("");
  const dir = folder || fallback;

  useEffect(() => {
    getDefaultSaveDir().then(setFallback).catch(e => setMsg(String(e)));
  }, []);

  async function choose(reset = false) {
    try {
      const path = reset ? "" : await open({ directory: true, multiple: false, title: "选择接收位置" });
      if (path === null) return;
      if (path) localStorage.setItem(key, path);
      else localStorage.removeItem(key);
      setFolder(path || undefined);
      setMsg("");
    } catch (e) { setMsg(String(e)); }
  }

  return (
    <div className="field">
      <label className="field-label">接收位置</label>
      <div className="field-row">
        <input readOnly value={dir} title={dir} aria-label="当前接收位置" />
        <button className="btn btn-primary" onClick={() => choose()}>更改</button>
      </div>
      <div className="field-row">
        <button className="btn" disabled={!dir} onClick={() => openPath(dir).catch(e => setMsg(String(e)))}>打开文件夹</button>
        {folder && <button className="btn" onClick={() => choose(true)}>恢复默认</button>}
      </div>
      <div className="field-hint">仅影响之后接收的文件，已有文件不会移动。</div>
      {msg && <div className="toast-msg error">{msg}</div>}
    </div>
  );
}
