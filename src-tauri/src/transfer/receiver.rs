use crate::events::{TransferEvent, SessionState, FinishedState, ErrorPayload};
use crate::proto::frame::{read_control, read_data_header, write_control};
use crate::proto::messages::*;
use crate::store::Identity;
use crate::transfer::atomic::AtomicWriter;
use crate::transfer::manager::DataStream;
use anyhow::Result;
use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_rustls::server::TlsStream;
use uuid::Uuid;

#[derive(Debug)]
pub struct Decision { pub accept: bool, pub save_dir: PathBuf, pub pin: Option<String> }

fn peer_platform(p: Platform) -> crate::discovery::Platform {
    match p {
        Platform::Macos => crate::discovery::Platform::Macos, Platform::Windows => crate::discovery::Platform::Windows,
        Platform::Linux => crate::discovery::Platform::Linux, Platform::Ios => crate::discovery::Platform::Ios,
        Platform::Android => crate::discovery::Platform::Android,
        Platform::Unknown => crate::discovery::Platform::Unknown,
    }
}

fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    #[cfg(unix)] { use std::os::unix::fs::FileExt; file.write_at(buf, offset)?; }
    #[cfg(windows)] { use std::os::windows::fs::FileExt; file.seek_write(buf, offset)?; }
    Ok(())
}

/// 大文件提前预分配磁盘块,减少传输中块分配/碎片化带来的抖动;失败静默忽略。
fn preallocate(file: &File, size: u64) {
    const MIN_PREALLOC: u64 = 4 * 1024 * 1024;
    if size < MIN_PREALLOC { return; }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::unix::io::AsRawFd;
        let fd = file.as_raw_fd();
        let mut store: libc::fstore_t = unsafe { std::mem::zeroed() };
        store.fst_flags = libc::F_ALLOCATECONTIG;
        store.fst_posmode = libc::F_PEOFPOSMODE;
        store.fst_offset = 0;
        store.fst_length = size as libc::off_t;
        if unsafe { libc::fcntl(fd, libc::F_PREALLOCATE, &store) } == -1 {
            store.fst_flags = libc::F_ALLOCATEALL;
            let _ = unsafe { libc::fcntl(fd, libc::F_PREALLOCATE, &store) };
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::io::AsRawFd;
        let _ = unsafe { libc::fallocate(file.as_raw_fd(), 0, 0, size as libc::off_t) };
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux", target_os = "android")))]
    { let _ = (file, size); }
}

struct PendingWrite {
    handle: tokio::task::JoinHandle<(Vec<u8>, std::io::Result<()>)>,
    file_id: Uuid,
    len: usize,
    buf_idx: usize,
}

fn spawn_write(file: &Arc<File>, buf: Vec<u8>, offset: u64, len: usize)
    -> tokio::task::JoinHandle<(Vec<u8>, std::io::Result<()>)>
{
    let file = file.clone();
    tokio::task::spawn_blocking(move || {
        let r = write_at(&file, &buf[..len], offset);
        (buf, r)
    })
}

struct DrainState {
    parts: HashMap<Uuid, (FileMeta, Arc<File>, AtomicU64)>,
    total_done: AtomicU64, total: u64, notify: Notify,
    writer: Arc<AtomicWriter>, failed: AtomicBool,
    active_drains: AtomicUsize,
    /// 尚未收完的非空文件数;达到 0 即全量完成,避免每帧 O(文件数) 扫描。
    files_remaining: AtomicUsize,
    /// 已开始接收(收到首块)的文件数;进度事件 O(1) 读取。
    files_started: AtomicUsize,
}

/// 等待一次定位写完成、回收缓冲并更新进度/完成计数。
async fn finish_write(p: PendingWrite, state: &DrainState, bufs: &mut [Vec<u8>; 2]) -> std::io::Result<()> {
    let (buf, res) = p.handle.await
        .map_err(|e| std::io::Error::other(format!("write task failed: {e}")))?;
    bufs[p.buf_idx] = buf;
    res?;
    if let Some((meta, _, recvd)) = state.parts.get(&p.file_id) {
        let prev = recvd.fetch_add(p.len as u64, Ordering::Relaxed);
        if prev == 0 && p.len > 0 { state.files_started.fetch_add(1, Ordering::Relaxed); }
        state.total_done.fetch_add(p.len as u64, Ordering::Relaxed);
        // 完成判定:某个文件首次收满时递减剩余计数,整体为 O(1)。
        if prev < meta.size && prev + p.len as u64 >= meta.size {
            state.files_remaining.fetch_sub(1, Ordering::AcqRel);
        }
        if all_files_complete(state) { state.notify.notify_one(); }
    }
    Ok(())
}

pub async fn run_receiver(
    control: tokio::net::TcpStream,
    hello: Hello,
    events: mpsc::UnboundedSender<TransferEvent>,
    decision_rx: oneshot::Receiver<Decision>,
    mut data_rx: mpsc::Receiver<DataStream>,
    our: Identity,
    tls_config: crate::transfer::tls::TlsConfig,
) -> Result<()> {
    let session_id = hello.session_id;
    let started_at_ms = crate::history::now_ms();
    let peer_plat = peer_platform(hello.platform);
    let mut control_plain = Some(control);

    {
        let c = control_plain.as_mut().unwrap();
        let ack = HelloAck { device_id: our.device_id.clone(), name: our.name.clone(), secure_ok: hello.secure };
        write_control(c, MsgType::HelloAck, &postcard::to_stdvec(&ack)?).await?;
    }

    let is_secure = hello.secure;
    let mut control_tls: Option<TlsStream<tokio::net::TcpStream>> = None;

    if is_secure {
        let plain = control_plain.take().unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(tls_config);
        let s = acceptor.accept(plain).await.map_err(|e| anyhow::anyhow!("TLS accept: {e}"))?;
        control_tls = Some(s);
    }

    macro_rules! read_ctrl { () => { if let Some(ref mut s) = control_tls { read_control(s).await? } else { read_control(control_plain.as_mut().unwrap()).await? } } }
    macro_rules! write_ctrl { ($t:expr,$p:expr) => { if let Some(ref mut s) = control_tls { write_control(s, $t, $p).await? } else { write_control(control_plain.as_mut().unwrap(), $t, $p).await? } } }

    if is_secure {
        // PIN: read sender's pin, echo back (test-mode auto-accept; production adds user-input via Decision)
        let (pty, pbuf) = read_ctrl!();
        if pty != MsgType::PinCode {
            write_ctrl!(MsgType::Error, &postcard::to_stdvec(&ErrorMsg { code: ErrorCode::ProtocolError, message: "expected PinCode".into() })?);
            let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Failed,
                error: Some(ErrorPayload { code: ErrorCode::ProtocolError, message: "expected PinCode".into() }) });
            let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
                crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
                vec![], 0, 0, crate::history::HistoryStatus::Failed,
                started_at_ms, None, Some("expected PinCode".into()),
            )));
            return Ok(());
        }
        let sender_pin: PinCode = postcard::from_bytes(&pbuf)?;
        // For now echo the same pin (production: wait user input via Decision)
        write_ctrl!(MsgType::PinCode, &postcard::to_stdvec(&sender_pin)?);
    }

    let (ty, buf) = read_ctrl!();
    if ty != MsgType::Manifest {
        write_ctrl!(MsgType::Error, &postcard::to_stdvec(&ErrorMsg { code: ErrorCode::ProtocolError, message: "expected manifest".into() })?);
        let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Failed,
            error: Some(ErrorPayload { code: ErrorCode::ProtocolError, message: "expected manifest".into() }) });
        let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
            crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
            vec![], 0, 0, crate::history::HistoryStatus::Failed,
            started_at_ms, None, Some("expected manifest".into()),
        )));
        return Ok(());
    }
    let manifest: Manifest = match postcard::from_bytes(&buf) {
        Ok(m) => m, Err(e) => {
            write_ctrl!(MsgType::Error, &postcard::to_stdvec(&ErrorMsg { code: ErrorCode::ProtocolError, message: e.to_string() })?);
            let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Failed,
                error: Some(ErrorPayload { code: ErrorCode::ProtocolError, message: e.to_string() }) });
            let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
                crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
                vec![], 0, 0, crate::history::HistoryStatus::Failed,
                started_at_ms, None, Some(e.to_string()),
            )));
            return Ok(());
        }
    };

    let hist_files: Vec<crate::history::HistoryFile> = manifest.files.iter()
        .filter(|f| f.kind == FileKind::File)
        .map(|f| crate::history::HistoryFile { name: f.name.clone(), size: f.size, rel_path: f.rel_path.clone() })
        .collect();

    let peer = crate::discovery::Peer { device_id: hello.device_id.clone(), name: hello.name.clone(),
        platform: peer_platform(hello.platform), proto_version: hello.proto_ver as u16, addrs: vec![], port: 0, last_seen_ms: 0 };
    let _ = events.send(TransferEvent::Request { session_id, sender: peer, manifest: manifest.clone() });

    let decision = match decision_rx.await { Ok(d) => d, Err(_) => return Ok(()) };
    if !decision.accept {
        write_ctrl!(MsgType::Reject, &postcard::to_stdvec(&Reject { reason: "declined".into() })?);
        let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Rejected, error: None });
        let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
            crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
            hist_files.clone(), manifest.total_size, 0, crate::history::HistoryStatus::Rejected,
            started_at_ms, Some(decision.save_dir.to_string_lossy().into_owned()), None,
        )));
        return Ok(());
    }
    write_ctrl!(MsgType::Accept, &postcard::to_stdvec(&Accept { save_dir: decision.save_dir.to_string_lossy().into() })?);

    tracing::info!("receiver: awaiting data connections");

    let state_res: Result<DrainState> = {
        let manifest = manifest.clone();
        let save_dir = decision.save_dir.clone();
        tokio::task::spawn_blocking(move || build_drain_state(&manifest, &save_dir, session_id))
            .await
            .map_err(|e| anyhow::anyhow!("drain state task failed: {e}"))
            .and_then(|r| r)
    };
    let state = match state_res {
        Ok(s) => Arc::new(s), Err(e) => {
            write_ctrl!(MsgType::Error, &postcard::to_stdvec(&ErrorMsg { code: ErrorCode::WriteFailed, message: e.to_string() })?);
            let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Failed,
                error: Some(ErrorPayload { code: ErrorCode::WriteFailed, message: e.to_string() }) });
            let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
                crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
                hist_files.clone(), manifest.total_size, 0, crate::history::HistoryStatus::Failed,
                started_at_ms, Some(decision.save_dir.to_string_lossy().into_owned()), Some(e.to_string()),
            )));
            return Ok(());
        }
    };

    let prog_state = state.clone(); let prog_events = events.clone();
    let prog = tokio::spawn(async move {
        let mut meter = crate::transfer::meter::SpeedMeter::new(Duration::from_secs(2));
        let files_total = prog_state.parts.len() as u64;
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let done = prog_state.total_done.load(Ordering::Relaxed);
            meter.record(std::time::Instant::now(), done);
            let files_done = prog_state.files_started.load(Ordering::Relaxed) as u64;
            let _ = prog_events.send(TransferEvent::Progress { session_id, state: SessionState::Transferring,
                bytes_done: done, bytes_total: prog_state.total, files_done, files_total, speed_bps: meter.bps() });
            if done >= prog_state.total { break; }
            if prog_state.failed.load(Ordering::Relaxed) { break; }
        }
    });

    let acc_state = state.clone(); let mut drain_handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    loop {
        if all_files_complete(&acc_state) { break; }
        // 所有 drain 结束 + 短暂无新连接 = 传输结束(可能未完成,交给后续 complete 判定)
        if acc_state.active_drains.load(Ordering::Relaxed) == 0 {
            tokio::select! {
                biased;
                stream = data_rx.recv() => {
                    match stream {
                        Some(s) => { let st = acc_state.clone(); drain_handles.push(tokio::spawn(async move { drain_stream(s, &st).await; })); }
                        None => break,
                    }
                }
                _ = acc_state.notify.notified() => { continue; }
                _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => { break; },
            }
        } else {
            tokio::select! {
                biased;
                _ = acc_state.notify.notified() => { continue; }
                stream = data_rx.recv() => {
                    match stream {
                        Some(s) => { let st = acc_state.clone(); drain_handles.push(tokio::spawn(async move { drain_stream(s, &st).await; })); }
                        None => break,
                    }
                }
            }
        }
    }
    for h in drain_handles { let _ = h.await; }
    // 防御:完成判定后若仍有未认领的数据连接,优雅关闭避免对端等待。
    data_rx.close();
    while let Some(s) = data_rx.recv().await {
        if let DataStream::Tls(mut s) = s { let _ = s.shutdown().await; }
    }
    prog.abort();

    let complete = !state.failed.load(Ordering::Relaxed) && all_files_complete(&state);
    let done = state.total_done.load(Ordering::Relaxed);
    tracing::info!("drain ended: done={done} total={} complete={complete} active={}", state.total, state.active_drains.load(Ordering::Relaxed));

    let outcome = if state.failed.load(Ordering::Relaxed) { false } else { complete };
    if outcome {
        let mut all_ok = true;
        let finalize_ok = {
            let writer = state.writer.clone();
            let rels: Vec<String> = manifest.files.iter()
                .filter(|f| f.kind == FileKind::File)
                .map(|f| f.rel_path.clone())
                .collect();
            tokio::task::spawn_blocking(move || finalize_all(&writer, &rels)).await.unwrap_or(false)
        };
        if !finalize_ok { all_ok = false; }
        if hello.verify && all_ok {
            let (vty, vbuf) = read_ctrl!();
            if vty == MsgType::VerifyInfo {
                if let Ok(info) = postcard::from_bytes::<VerifyInfo>(&vbuf) {
                    // 各文件哈希并行在阻塞线程池中计算,不占用 tokio worker。
                    let mut tasks = Vec::with_capacity(info.hashes.len());
                    for (fid, expected) in &info.hashes {
                        let Some(fmeta) = manifest.files.iter().find(|f| f.id == *fid) else { continue; };
                        let fpath = decision.save_dir.join(&fmeta.rel_path);
                        let expected = expected.clone();
                        let name = fmeta.name.clone();
                        tasks.push(tokio::task::spawn_blocking(move || -> bool {
                            match crate::transfer::hash_file(&fpath) {
                                Ok(actual) if actual == expected => true,
                                Ok(_) => { tracing::warn!("hash mismatch for {name}"); false }
                                Err(e) => { tracing::warn!("hash failed for {name}: {e}"); false }
                            }
                        }));
                    }
                    for t in tasks { if !matches!(t.await, Ok(true)) { all_ok = false; } }
                } else { all_ok = false; }
            } else { all_ok = false; }
        }
        state.writer.cleanup();
        write_ctrl!(MsgType::Complete, &postcard::to_stdvec(&Complete)?);
        let _ = events.send(TransferEvent::Finished { session_id, state: if all_ok { FinishedState::Completed } else { FinishedState::Failed },
            error: if all_ok { None } else { Some(ErrorPayload { code: ErrorCode::WriteFailed, message: "finalize failed".into() }) } });
        let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
            crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
            hist_files.clone(), manifest.total_size, done,
            if all_ok { crate::history::HistoryStatus::Completed } else { crate::history::HistoryStatus::Failed },
            started_at_ms, Some(decision.save_dir.to_string_lossy().into_owned()),
            if all_ok { None } else { Some("finalize failed".into()) },
        )));
    } else {
        write_ctrl!(MsgType::Error, &postcard::to_stdvec(&ErrorMsg { code: ErrorCode::ConnectionLost, message: "incomplete".into() })?);
        let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Failed,
            error: Some(ErrorPayload { code: ErrorCode::ConnectionLost, message: "transfer incomplete".into() }) });
        let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
            crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
            hist_files.clone(), manifest.total_size, done, crate::history::HistoryStatus::Failed,
            started_at_ms, Some(decision.save_dir.to_string_lossy().into_owned()),
            Some("transfer incomplete".into()),
        )));
    }
    Ok(())
}

type PartEntry = (Uuid, (FileMeta, Arc<File>, AtomicU64));
type PartBatch = Result<Vec<PartEntry>>;

fn create_part_file(writer: &AtomicWriter, f: &FileMeta) -> Result<PartEntry> {
    let pp = writer.part_path(&f.rel_path);
    if let Some(p) = pp.parent() { std::fs::create_dir_all(p)?; }
    let fl = std::fs::File::create(&pp)?;
    preallocate(&fl, f.size);
    fl.set_len(f.size)?;
    Ok((f.id, (f.clone(), Arc::new(fl), AtomicU64::new(0))))
}

fn finalize_all(writer: &AtomicWriter, rels: &[String]) -> bool {
    if rels.len() < 32 {
        let mut ok = true;
        for rel in rels { if writer.finalize(rel).is_err() { ok = false; } }
        return ok;
    }
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 4).min(rels.len());
    let chunk = rels.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let handles: Vec<_> = rels.chunks(chunk).map(|slice| {
            scope.spawn(move || {
                let mut ok = true;
                for rel in slice { if writer.finalize(rel).is_err() { ok = false; } }
                ok
            })
        }).collect();
        handles.into_iter().all(|h| h.join().unwrap_or(false))
    })
}

fn build_drain_state(manifest: &Manifest, save_dir: &std::path::Path, session_id: Uuid) -> Result<DrainState> {
    let writer = Arc::new(AtomicWriter::new(save_dir, &session_id.to_string())?);
    for f in &manifest.files {
        if f.kind == FileKind::Dir { let _ = std::fs::create_dir_all(save_dir.join(&f.rel_path)); }
    }
    let file_metas: Vec<&FileMeta> = manifest.files.iter().filter(|f| f.kind == FileKind::File).collect();
    let mut parts = HashMap::with_capacity(file_metas.len());
    // 大量小文件时并行创建 .part 文件(APFS 实测 ~1.7x);少量文件保持串行避免线程开销。
    if file_metas.len() >= 32 {
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 4);
        let chunk = file_metas.len().div_ceil(threads);
        let results: Vec<PartBatch> = std::thread::scope(|scope| {
            let handles: Vec<_> = file_metas.chunks(chunk).map(|slice| {
                let writer = &writer;
                scope.spawn(move || -> PartBatch {
                    let mut out = Vec::with_capacity(slice.len());
                    for f in slice { out.push(create_part_file(writer, f)?); }
                    Ok(out)
                })
            }).collect();
            handles.into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(anyhow::anyhow!("create part worker panicked"))))
                .collect()
        });
        for chunk_res in results {
            for (id, item) in chunk_res? { parts.insert(id, item); }
        }
    } else {
        for f in file_metas {
            let (id, item) = create_part_file(&writer, f)?;
            parts.insert(id, item);
        }
    }
    let files_remaining = parts.values().filter(|(m, _, _)| m.size > 0).count();
    Ok(DrainState { parts, total_done: AtomicU64::new(0), total: manifest.total_size, notify: Notify::new(), writer, failed: AtomicBool::new(false), active_drains: AtomicUsize::new(0), files_remaining: AtomicUsize::new(files_remaining), files_started: AtomicUsize::new(0) })
}

async fn drain_stream(data: DataStream, state: &DrainState) {
    state.active_drains.fetch_add(1, Ordering::Relaxed);
    match data {
        DataStream::Plain(s) => { let _ = drain_inner(s, state).await; }
        DataStream::Tls(s) => {
            let mut s = drain_inner(s, state).await;
            // 发送 close_notify 再关闭,让客户端(可能正在 drain-to-EOF)干净结束而不是挂等。
            let _ = s.shutdown().await;
        }
    }
    state.active_drains.fetch_sub(1, Ordering::Relaxed);
    state.notify.notify_one(); // drain 结束,通知 select 重新评估完成状态
}

async fn drain_inner<R: AsyncReadExt + Unpin>(mut reader: R, state: &DrainState) -> R {
    // 双缓冲:读下一帧(网络)与上一帧的 pwrite(阻塞线程池)重叠;两缓冲按实际帧长
    // 惰性增长并复用,避免每帧分配,也避免小 chunk/小文件场景预分配 2×1 MiB。
    let mut bufs: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    let mut free_idx = 0usize;
    let mut pending: Option<PendingWrite> = None;
    loop {
        let (file_id, offset, len) = match read_data_header(&mut reader).await {
            Ok(v) => v, Err(_) => break,
        };
        if bufs[free_idx].len() < len {
            bufs[free_idx] = vec![0u8; len];
        }
        if reader.read_exact(&mut bufs[free_idx][..len]).await.is_err() { break; }
        let Some((_, file, _)) = state.parts.get(&file_id) else { continue; };
        let file = file.clone();
        // 写满双缓冲前先回收上一个写任务(同时补记进度/完成计数)。
        if let Some(p) = pending.take()
            && let Err(e) = finish_write(p, state, &mut bufs).await
        {
            tracing::error!("write_at failed: {e}");
            state.failed.store(true, Ordering::Relaxed);
            state.notify.notify_waiters();
            return reader;
        }
        let buf = std::mem::take(&mut bufs[free_idx]);
        pending = Some(PendingWrite { handle: spawn_write(&file, buf, offset, len), file_id, len, buf_idx: free_idx });
        free_idx ^= 1;
    }
    if let Some(p) = pending.take()
        && let Err(e) = finish_write(p, state, &mut bufs).await
    {
        tracing::error!("write_at failed: {e}");
        state.failed.store(true, Ordering::Relaxed);
        state.notify.notify_waiters();
    }
    reader
}

fn all_files_complete(state: &DrainState) -> bool {
    state.files_remaining.load(Ordering::Acquire) == 0
}
