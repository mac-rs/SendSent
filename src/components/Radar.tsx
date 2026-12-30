import { useState, type CSSProperties } from "react";
import type { Peer, Platform } from "../lib/types";
import { progressLabel, type ProgressView } from "../hooks/useTransfer";
import { CheckIcon, ChevronLeftIcon, ChevronRightIcon, DevicesIcon } from "./Icons";

const slots = [
  [], [[50, 30]], [[25, 36], [75, 36]],
  [[50, 27], [19, 44], [81, 44]],
  [[28, 26], [72, 26], [17, 46], [83, 46]],
];

export function Hardware({ platform }: { platform: Platform }) {
  return platform === "unknown" ? <DevicesIcon size={36} /> :
    <img className="ss-gadget" draggable={false} alt="" src={"/radar/peer_" + platform + ".png"} />;
}

interface RadarProps {
  peers: Peer[];
  selected: Peer[];
  me: string;
  platform: Platform;
  progress: ProgressView[];
  hovering: string | null;
  toggle: (peer: Peer) => void;
  showProfile: () => void;
  showTransfers: () => void;
  add: () => void;
}

export function Radar({ peers, selected, me, platform, progress, hovering, toggle, showProfile, showTransfers, add }: RadarProps) {
  const [page, setPage] = useState(0);
  const pages = Math.ceil(peers.length / 4);
  const current = Math.max(0, Math.min(page, pages - 1));
  const visible = peers.slice(current * 4, current * 4 + 4);
  return <>
    <div className="ss-rings" aria-hidden="true">
      {[24, 44, 64, 84, 104].map(width => <i key={width} style={{ width: width + "%" }} />)}
      <span className="ss-sweep" />
    </div>
    <div className="ss-land" />
    <div className="ss-hint">
      {pages > 1 && <button aria-label="上一组设备" disabled={!current} onClick={() => setPage(current - 1)}><ChevronLeftIcon /></button>}
      {!peers.length ? "正在搜索同一局域网内的设备…" :
        selected.length ? "已选 " + selected.length + " 台设备" : "选择一台或多台设备"}
      {pages > 1 && <><span>{current + 1} / {pages}</span>
        <button aria-label="下一组设备" disabled={current + 1 >= pages} onClick={() => setPage(current + 1)}><ChevronRightIcon /></button></>}
    </div>
    {!peers.length && <button className="ss-missing" onClick={add}>找不到设备？</button>}
    {visible.map((peer, i) => {
      const [x, y] = slots[visible.length][i];
      const selectedHere = selected.some(p => p.device_id === peer.device_id);
      const sessions = progress.filter(p => p.peerID === peer.device_id);
      const active = sessions.filter(p => !p.done);
      const p = active[0] ?? sessions[sessions.length - 1];
      const pct = p?.bytes_total ? Math.min(100, Math.floor(100 * p.bytes_done / p.bytes_total)) : 0;
      const moving = p && !p.done && p.state === "transferring";
      const style = { "--x": "calc(50% + clamp(-238px, " + (x - 50) + "%, 238px))",
        "--y": y + "%", "--pct": pct + "%" } as CSSProperties;
      return <div key={peer.device_id} style={style}>
        {moving && <i className={"ss-packet " + p.direction} />}
        <button className={"ss-target" + (hovering === peer.device_id ? " over" : "")}
          data-peer={peer.device_id} aria-pressed={selectedHere} title={peer.name}
          onClick={() => active.length ? showTransfers() : toggle(peer)}>
          <span className="ss-orb">
            <Hardware platform={peer.platform} />
            {p && !p.done && <i className={moving ? "ss-meter" : "ss-meter waiting"} />}
            {(selectedHere || (p?.done && !p.error)) && <b><CheckIcon size={14} /></b>}
          </span>
          <span className="ss-caption">{peer.name}</span>
          {p && <small className={p.error ? "failed" : ""}>{active.length > 1 ? active.length + " 项传输" :
            moving ? (p.direction === "recv" ? "接收 " : "发送 ") + pct + "%" : progressLabel(p)}</small>}
        </button>
      </div>;
    })}
    <button className="ss-self" onClick={showProfile} title="本机与二维码">
      <Hardware platform={platform} />
      <span className="ss-caption">{me}</span>
    </button>
  </>;
}
