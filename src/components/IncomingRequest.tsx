import { useEffect, useRef } from "react";
import type { RequestView } from "../hooks/useTransfer";
import { CheckIcon, XIcon, FileIcon } from "./Icons";
import { Hardware } from "./Radar";

function formatSize(bytes: number) {
  if (bytes >= 1024 ** 3) return (bytes / 1024 ** 3).toFixed(2) + " GB";
  if (bytes >= 1024 ** 2) return (bytes / 1024 ** 2).toFixed(1) + " MB";
  if (bytes >= 1024) return (bytes / 1024).toFixed(0) + " KB";
  return bytes + " B";
}

export function IncomingRequest({ req, onRespond, error }: {
  req: RequestView | null;
  onRespond: (accept: boolean) => void;
  error?: string;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const node = dialog.current;
    if (!node || !req) return;
    node.showModal();
    return () => node.close();
  }, [req]);

  if (!req) return null;
  return (
    <dialog className="ss-incoming" ref={dialog} aria-labelledby="incoming-title"
      onCancel={event => { event.preventDefault(); onRespond(false); }}>
      <div className="ss-incoming-person">
        <Hardware platform={req.platform}/>
        <div><strong id="incoming-title">{req.sender_name}</strong><div>想发送文件给你</div></div>
      </div>
      <h3>接收 {req.count} 项 · {formatSize(req.size)}</h3>
      <ul className="ss-manifest">
        {req.files.map(file => <li key={file.id}>
          <FileIcon size={16}/><span>{file.rel_path || file.name}</span>
          <small>{file.kind === "Dir" ? "文件夹" : formatSize(file.size)}</small>
        </li>)}
      </ul>
      {error && <p role="alert">{error}</p>}
      <div className="modal-actions">
        <button className="btn btn-secondary" onClick={() => onRespond(false)}><XIcon size={14}/>拒绝</button>
        <button className="btn btn-primary" onClick={() => onRespond(true)}><CheckIcon size={14}/>接受</button>
      </div>
    </dialog>
  );
}
