import { useEffect, useRef, useState } from "react";
import type { PlatformAppProps, ThemePref } from "./types";
import { Radar, Hardware } from "../components/Radar";
import { SendDock, useFileDrop } from "../components/SendDock";
import { getIdentity } from "../lib/invoke";
import { progressLabel } from "../hooks/useTransfer";
import { TransferProgress, TransferHistory } from "../components/TransferProgress";
import { IncomingRequest } from "../components/IncomingRequest";
import { AddDeviceSheet } from "../components/AddDeviceSheet";
import { PrefsPanel } from "../components/PrefsPanel";
import { CommandPalette } from "../components/CommandPalette";
import { ProfilePage } from "../components/ProfilePage";
import { TransferConfigEditor } from "../components/TransferConfigEditor";
import { SettingsForm } from "../components/SettingsForm";
import {
  SettingsIcon, RefreshIcon, PlusIcon, ScanIcon, ChevronRightIcon, ChevronLeftIcon,
  FileIcon, HistoryIcon, MoreIcon, QrCodeIcon,
} from "../components/Icons";

type Shell = "macos" | "windows" | "linux";
const titles = { devices: "附近", transfers: "传输记录", profile: "我的设备", settings: "设置" };
const themes = { auto: "跟随系统", light: "浅色", dark: "深色" };

export function DesktopApp({ app, shell }: { app: PlatformAppProps; shell: Shell }) {
  const { tab, setTab, peers, selected, togglePeer, refresh, refreshing, request, clearRequest,
    progress, history, prefsOpen, setPrefsOpen, addSheetOpen, setAddSheetOpen, cmdOpen, setCmdOpen,
    sidebarCollapsed, toast } = app;
  const [me, setMe] = useState("本机");
  const [paths, setPaths] = useState<string[]>([]);
  const [error, setError] = useState("");
  const responding = useRef(false);
  const hovering = useFileDrop(app, setPaths);
  const near = tab === "devices";
  const transfers = Object.values(progress);
  const active = transfers.filter(p => !p.done);
  const [direction, setDirection] = useState("all");
  const [status, setStatus] = useState("all");
  const matches = (dir?: string) => direction === "all" || dir === direction;
  const records = history.filter(h => matches(h.direction) &&
    (status === "all" || (h.status === "completed") === (status === "done")));
  const tasks = transfers.filter(t => matches(t.direction) &&
    (!t.done || !history.some(h => h.session_id === t.session_id)) &&
    (status === "all" || (t.done && (status === "done") === !t.error)));
  const add = () => setAddSheetOpen(true);
  const profile = () => setTab("profile");
  const log = () => { setDirection("all"); setStatus("all"); setTab("transfers"); };
  const settings = () => setTab("settings");
  const home = () => setTab("devices");
  const mac = shell === "macos";
  const linux = shell === "linux";

  useEffect(() => {
    let ignore = false;
    getIdentity().then(identity => { if (!ignore) setMe(identity.name); }).catch(() => {});
    return () => { ignore = true; };
  }, [tab, prefsOpen]);

  useEffect(() => {
    if (request || cmdOpen || prefsOpen || addSheetOpen || near) return;
    const back = (e: KeyboardEvent) => { if (e.key === "Escape") setTab("devices"); };
    window.addEventListener("keydown", back);
    return () => window.removeEventListener("keydown", back);
  }, [tab, request, cmdOpen, prefsOpen, addSheetOpen, near, setTab]);

  useEffect(() => setError(""), [request?.session_id]);

  async function decide(accept: boolean) {
    if (!request || responding.current) return;
    responding.current = true;
    try {
      await app.respond(request.session_id, accept);
      setError("");
      clearRequest();
    } catch (e) { setError("响应失败，" + String(e)); }
    finally { responding.current = false; }
  }

  const identity = <div className="ss-identity">
    <button onClick={profile} title="本机与二维码"><Hardware platform={shell} />
      <span><strong>{me}</strong><small>本机 · {mac ? "macOS" : "Windows"}</small></span>
    </button>
    <button className="ss-tool" aria-label="设置" title="设置" onClick={settings}><SettingsIcon size={18}/></button>
  </div>;

  const sidebar = !linux && !sidebarCollapsed && <aside className="ss-side">
    {mac && <><div data-tauri-drag-region className="ss-handle" />{identity}</>}
    <button className="ss-log-title" onClick={log}>传输记录<ChevronRightIcon size={16}/></button>
    <div className="ss-recent">
      {active.map(p => <button key={p.session_id} onClick={log}>
        <Hardware platform={peers.find(peer => peer.device_id === p.peerID)?.platform ?? "unknown"} />
        <span><strong>{p.peerName || p.filenames?.[0] || "传输"}</strong>
          <small>{progressLabel(p)} {p.state === "transferring" && p.bytes_total ? Math.floor(100 * p.bytes_done / p.bytes_total) + "%" : ""}</small>
          {p.state === "transferring" && p.bytes_total > 0 && <progress max={p.bytes_total} value={p.bytes_done}/>}
        </span>
      </button>)}
      {history.slice(0, 5).map(h => <button key={h.session_id} onClick={log}>
        <FileIcon size={22}/>
        <span><strong>{h.files[0]?.name || "文件"}{h.files.length > 1 && " 等 " + h.files.length + " 项"}</strong>
          <small>{h.status === "completed" ? (h.direction === "recv" ? "来自 " : "发给 ") :
            h.status === "rejected" ? "已拒绝 · " : h.status === "cancelled" ? "已取消 · " : "失败 · "}{h.peer_name}</small>
        </span>
      </button>)}
      {!active.length && !history.length && <div className="ss-empty"><HistoryIcon size={22}/>暂无传输记录</div>}
    </div>
    {mac ? <button className="ss-connect" onClick={add}><PlusIcon size={17}/>连接设备</button> : identity}
  </aside>;

  const tools = <div className="ss-tools">
    <button className="ss-tool" aria-label="重新扫描" title="重新扫描" disabled={refreshing} onClick={refresh}><RefreshIcon size={17}/></button>
    {!linux && <button className="ss-tool" aria-label="扫码或输入地址" title="连接设备" onClick={add}><ScanIcon size={18}/></button>}
    {!linux && <button className="ss-tool ss-compact" aria-label="传输记录" onClick={log}><HistoryIcon size={18}/></button>}
    <button className={"ss-tool" + (linux ? "" : " ss-compact")} aria-label="设置" onClick={settings}><SettingsIcon size={18}/></button>
    <button className="ss-tool" title="命令面板" aria-label="命令面板" onClick={() => setCmdOpen(true)}><MoreIcon size={18}/></button>
  </div>;

  return <div className={"app desktop summit " + shell + (sidebarCollapsed ? " ss-collapsed" : "")} data-platform={shell}>
    {sidebar}
    <main className={"ss-pane" + (near ? " ss-sky" : "")}>
      <header className="ss-head" data-tauri-drag-region>
        {!near ? <button className="ss-tool" onClick={home} aria-label="返回附近"><ChevronLeftIcon/></button> :
          linux ? <button className="ss-tool" onClick={add} aria-label="连接设备"><PlusIcon/></button> :
          <img src="/radar/brand.png" draggable={false} width="26" height="26" alt=""/>}
        <strong data-tauri-drag-region>{near ? (shell === "windows" ? "附近的设备" : "SendSent") : titles[tab]}</strong>
        {linux && near && <div className="ss-switch"><button aria-pressed onClick={home}>附近</button><button onClick={log}>传输</button></div>}
        {tools}
      </header>
      {near && <>
        <Radar peers={peers} selected={selected} me={me} platform={shell} progress={transfers}
          hovering={hovering} toggle={togglePeer} showProfile={profile} showTransfers={log} add={add}/>
        <SendDock app={app} paths={paths} stage={setPaths}/>
      </>}
      {!near && <div className="ss-page" key={tab}>
        {tab === "profile" && <><button className="btn" onClick={settings}><SettingsIcon size={15}/>设置</button><ProfilePage/></>}
        {tab === "settings" && <>
          <div className="ss-options">
            <button className="btn" onClick={profile}><QrCodeIcon size={16}/>我的二维码</button>
            <select aria-label="外观" value={app.theme} onChange={e => app.setTheme(e.target.value as ThemePref)}>
              {Object.entries(themes).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
            </select>
          </div>
          <SettingsForm/>
          <h3>传输参数</h3>
          <TransferConfigEditor/>
        </>}
        {tab === "transfers" && <>
          <div className="ss-options">
            <div className="ss-switch">{[["all","全部"],["send","发送"],["recv","接收"]].map(([key,label]) =>
              <button key={key} aria-pressed={direction === key} onClick={() => setDirection(key)}>{label}</button>)}</div>
            <select value={status} aria-label="传输状态" onChange={e => setStatus(e.target.value)}>
              <option value="all">全部状态</option><option value="done">已完成</option><option value="failed">未完成</option>
            </select>
          </div>
          {tasks.length > 0 && <TransferProgress items={tasks}/>}
          <TransferHistory items={records} onClear={() => { if (window.confirm("清空全部传输记录？已接收的文件将保留。")) app.clearHistory(); }}/>
        </>}
      </div>}
    </main>
    <AddDeviceSheet open={addSheetOpen} onClose={() => setAddSheetOpen(false)} />
    <PrefsPanel open={prefsOpen} onClose={() => setPrefsOpen(false)} />
    <CommandPalette open={cmdOpen} onClose={() => setCmdOpen(false)} commands={app.commands} />
    {request && <IncomingRequest key={request.session_id} req={request} onRespond={decide} error={error}/>}
    {toast && <div className={"app-toast" + (toast.tone === "err" ? " err" : "")}>{toast.text}</div>}
  </div>;
}
