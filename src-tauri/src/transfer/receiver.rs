use crate::events::{TransferEvent, SessionState, FinishedState, ErrorPayload};
use crate::proto::frame::{read_control, read_data_header, write_control};
use crate::proto::messages::*;
use crate::store::Identity;
use crate::transfer::atomic::AtomicWriter;
use crate::transfer::manager::DataStream;
use anyhow::Result;
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let (mut rest, mut pos) = (buf, offset);
        while !rest.is_empty() {
            match file.seek_write(rest, pos) {
                Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
                Ok(n) => { rest = &rest[n..]; pos += n as u64; }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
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

struct Part {
    path: PathBuf,
    size: u64,
    received: AtomicU64,
    file: std::sync::Mutex<Option<Arc<File>>>,
}

impl Part {
    /// 首块到达时再建文件。整文件单帧直接写完关闭,无需预分配或常驻句柄。
    fn write(&self, offset: u64, buf: &[u8]) -> std::io::Result<()> {
        if offset == 0 && buf.len() as u64 == self.size {
            use std::io::Write;
            return File::create_new(&self.path)?.write_all(buf);
        }
        // 只在初始化和取得句柄时加锁,分片定位写仍可并行。
        let file = {
            let mut slot = self.file.lock().unwrap();
            if slot.is_none() {
                let file = File::create_new(&self.path)?;
                preallocate(&file, self.size);
                file.set_len(self.size)?;
                *slot = Some(Arc::new(file));
            }
            slot.as_ref().unwrap().clone()
        };
        write_at(&file, buf, offset)
    }
}

struct DrainState {
    parts: HashMap<Uuid, Part>,
    buffer_reads: bool,
    tracker: Option<Arc<super::verify::Tracker>>,
    total_done: AtomicU64, total: u64, notify: Notify,
    writer: AtomicWriter,
    staged_dir: Option<(PathBuf, PathBuf)>,
    failed: AtomicBool,
    active_drains: AtomicUsize,
    /// 尚未收完的非空文件数;达到 0 即全量完成,避免每帧 O(文件数) 扫描。
    files_remaining: AtomicUsize,
}

impl DrainState {
    fn written(&self, file_id: Uuid, part: &Part, offset: u64, len: u64) {
        if let Some(tracker) = &self.tracker {
            tracker.record(file_id, offset, len);
        }
        let prev = part.received.fetch_add(len, Ordering::Relaxed);
        self.total_done.fetch_add(len, Ordering::Relaxed);
        if prev + len == part.size {
            // 小清单保留分片句柄到提交后,避免 macOS 在校验/改名前同步等待 close。
            if self.parts.len() > 16 { part.file.lock().unwrap().take(); }
            if self.files_remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                self.notify.notify_one();
            }
        }
    }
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

    macro_rules! read_ctrl { () => { if let Some(ref mut s) = control_tls { read_control(s).await } else { read_control(control_plain.as_mut().unwrap()).await } } }
    macro_rules! write_ctrl { ($t:expr,$p:expr) => { if let Some(ref mut s) = control_tls { write_control(s, $t, $p).await? } else { write_control(control_plain.as_mut().unwrap(), $t, $p).await? } } }

    if is_secure {
        // PIN: read sender's pin, echo back (test-mode auto-accept; production adds user-input via Decision)
        let (pty, pbuf) = read_ctrl!()?;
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

    let (ty, buf) = read_ctrl!()?;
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

    // 对方必须等待确认才能继续。若此时断开或取消，移除待处理请求。
    let decision = tokio::select! {
        decision = decision_rx => decision.ok(),
        _ = async { read_ctrl!() } => None,
    };
    let Some(decision) = decision else {
        let _ = events.send(TransferEvent::Finished {
            session_id, state: FinishedState::Cancelled, error: None,
        });
        return Ok(());
    };
    if !decision.accept {
        write_ctrl!(MsgType::Reject, &postcard::to_stdvec(&Reject { reason: "declined".into() })?);
        let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Rejected, error: None });
        let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
            crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
            hist_files, manifest.total_size, 0, crate::history::HistoryStatus::Rejected,
            started_at_ms, Some(decision.save_dir.to_string_lossy().into_owned()), None,
        )));
        return Ok(());
    }
    write_ctrl!(MsgType::Accept, &postcard::to_stdvec(&Accept { save_dir: decision.save_dir.to_string_lossy().into() })?);

    tracing::info!("receiver: awaiting data connections");

    let manifest = Arc::new(manifest);
    let state_res: Result<DrainState> = {
        let manifest = manifest.clone();
        let save_dir = decision.save_dir.clone();
        tokio::task::spawn_blocking(move || build_drain_state(&manifest, &save_dir, session_id))
            .await
            .map_err(|e| anyhow::anyhow!("drain state task failed: {e}"))
            .and_then(|r| r)
    };
    let mut state = match state_res {
        Ok(s) => s, Err(e) => {
            write_ctrl!(MsgType::Error, &postcard::to_stdvec(&ErrorMsg { code: ErrorCode::WriteFailed, message: e.to_string() })?);
            let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Failed,
                error: Some(ErrorPayload { code: ErrorCode::WriteFailed, message: e.to_string() }) });
            let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
                crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
                hist_files, manifest.total_size, 0, crate::history::HistoryStatus::Failed,
                started_at_ms, Some(decision.save_dir.to_string_lossy().into_owned()), Some(e.to_string()),
            )));
            return Ok(());
        }
    };

    let pipeline = if hello.verify {
        super::verify::Pipeline::start(state.parts.iter().map(|(&id, p)| (id, p.size, &p.path)), false)
    } else { None };
    state.tracker = pipeline.as_ref().map(|job| job.tracker.clone());
    let state = Arc::new(state);
    let prog_state = state.clone(); let prog_events = events.clone();
    let prog = tokio::spawn(async move {
        let mut meter = crate::transfer::meter::SpeedMeter::new(Duration::from_secs(2));
        let files_total = prog_state.parts.len() as u64;
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let done = prog_state.total_done.load(Ordering::Relaxed);
            meter.record(std::time::Instant::now(), done);
            let files_done = files_total
                .saturating_sub(prog_state.files_remaining.load(Ordering::Acquire) as u64);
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
    let _ = prog.await;

    let done = state.total_done.load(Ordering::Relaxed);
    let complete = !state.failed.load(Ordering::Relaxed) && all_files_complete(&state) && done == state.total;
    tracing::info!("drain ended: done={done} total={} complete={complete} active={}", state.total, state.active_drains.load(Ordering::Relaxed));
    // 定时进度任务已停止,补发最终快照(完成时即 100%),避免前端停留在最后一次 200ms 采样。
    let files_total = state.parts.len() as u64;
    let files_done = files_total
        .saturating_sub(state.files_remaining.load(Ordering::Acquire) as u64);
    let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::Finalizing,
        bytes_done: done, bytes_total: state.total, files_done, files_total, speed_bps: 0 });

    // 两端并行校验。这里读的是实际落盘的临时文件,不会误读同名旧文件。
    let verified = if complete && hello.verify {
        let paths = state.parts.iter().map(|(&id, part)| (id, part.path.clone())).collect();
        let actual = super::verify::hashes(paths, pipeline).await;
        match (actual, read_ctrl!()) {
            (Ok(hashes), Ok((MsgType::VerifyInfo, payload))) => {
                postcard::from_bytes::<VerifyInfo>(&payload).is_ok_and(|info| hashes_match(hashes, info))
            }
            _ => false,
        }
    } else { complete };
    let finalize_state = state.clone();
    let (all_ok, hist_files) = tokio::task::spawn_blocking(move || {
        let mut hist_files = hist_files;
        let ok = verified && finalize_all(&finalize_state, &manifest, &mut hist_files);
        // 断线时保留未收完的分片,与原有行为一致。
        if complete { finalize_state.writer.cleanup(); }
        (ok, hist_files)
    }).await.unwrap_or_default();

    let error = if !complete {
        Some(ErrorPayload { code: ErrorCode::ConnectionLost, message: "transfer incomplete".into() })
    } else if !all_ok {
        let message = if verified { "finalize failed" } else { "verification failed" };
        Some(ErrorPayload { code: ErrorCode::WriteFailed, message: message.into() })
    } else { None };
    // 控制连接提前断开也要发送本地终态,让会话管理器能释放资源。
    let result = async {
        if let Some(e) = &error {
            write_ctrl!(MsgType::Error, &postcard::to_stdvec(&ErrorMsg {
                code: e.code, message: e.message.clone(),
            })?);
        } else {
            write_ctrl!(MsgType::Complete, &postcard::to_stdvec(&Complete)?);
        }
        Ok(())
    }.await;
    let message = error.as_ref().map(|e| e.message.clone());
    let _ = events.send(TransferEvent::Finished {
        session_id, state: if all_ok { FinishedState::Completed } else { FinishedState::Failed }, error,
    });
    let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
        crate::history::Direction::Recv, &session_id.to_string(), &hello.name, peer_plat,
        hist_files, state.total, done,
        if all_ok { crate::history::HistoryStatus::Completed } else { crate::history::HistoryStatus::Failed },
        started_at_ms, Some(decision.save_dir.to_string_lossy().into_owned()), message,
    )));
    result
}

fn hashes_match(actual: Vec<(Uuid, String)>, expected: VerifyInfo) -> bool {
    if actual.len() != expected.hashes.len() { return false; }
    let mut hashes: HashMap<_, _> = actual.into_iter().collect();
    expected.hashes.into_iter().all(|(id, hash)| hashes.remove(&id) == Some(hash))
}

fn finalize_all(state: &DrainState, manifest: &Manifest, history: &mut [crate::history::HistoryFile]) -> bool {
    if let Some((src, dest)) = &state.staged_dir {
        if !dest.exists() && std::fs::rename(src, dest).is_ok() {
            return true;
        }
        // 传输期间目标目录被创建,仍按原有规则合并目录、处理同名文件。
        for f in &manifest.files {
            if f.kind == FileKind::Dir
                && std::fs::create_dir_all(dest.parent().unwrap().join(&f.rel_path)).is_err()
            {
                return false;
            }
        }
    }
    let files: Vec<_> = manifest.files.iter().filter(|f| f.kind == FileKind::File).collect();
    assert_eq!(files.len(), history.len());
    let finalize = |slice: &[&FileMeta], records: &mut [crate::history::HistoryFile]| {
        let mut ok = true;
        for (f, record) in slice.iter().zip(records) {
            let src = &state.parts[&f.id].path;
            match state.writer.finalize_from(src, &f.rel_path) {
                Ok(dest) => {
                    // 发生重名时写回实际保存的文件名，避免从历史分享旧文件。
                    if let Some(name) = dest.file_name()
                        && Path::new(&f.rel_path).file_name() != Some(name)
                    {
                        record.rel_path = Path::new(&f.rel_path).with_file_name(name).to_string_lossy().into_owned();
                        record.name = name.to_string_lossy().into_owned();
                    }
                }
                Err(e) => {
                    tracing::error!("finalize failed: {e}");
                    ok = false;
                }
            }
        }
        ok
    };
    // 同一批存在重名目标时串行挑选后缀,避免并行任务选到同一路径。
    let mut names = std::collections::HashSet::new();
    if files.len() < 32 || files.iter().any(|f| !names.insert(f.rel_path.to_lowercase())) {
        return finalize(&files, history);
    }
    let threads = std::thread::available_parallelism().map_or(4, usize::from).min(4);
    std::thread::scope(|scope| {
        let batch = files.len().div_ceil(threads);
        let handles: Vec<_> = files.chunks(batch).zip(history.chunks_mut(batch))
            .map(|(slice, records)| scope.spawn(move || finalize(slice, records))).collect();
        handles.into_iter().all(|h| h.join().unwrap_or(false))
    })
}

/// 只对全新的单根目录使用整目录提交。相对路径在创建临时树前逐段检查。
fn new_directory<'a>(manifest: &'a Manifest, save_dir: &Path) -> Result<Option<&'a str>> {
    let Some(root) = manifest.files.first() else { return Ok(None); };
    let mut single = root.kind == FileKind::Dir && !root.rel_path.contains('/')
        && !root.rel_path.eq_ignore_ascii_case(".sendsent-tmp");
    let mut seen = std::collections::HashSet::new();
    for f in &manifest.files {
        for name in f.rel_path.split('/') {
            let mut components = Path::new(name).components();
            anyhow::ensure!(matches!(components.next(), Some(std::path::Component::Normal(n)) if n == name)
                && components.next().is_none(), "invalid relative path");
        }
        if single {
            single = Path::new(&f.rel_path).starts_with(&root.rel_path)
                && seen.insert(f.rel_path.to_lowercase());
        }
    }
    Ok((single && !save_dir.join(&root.rel_path).exists()).then_some(&root.rel_path))
}

fn build_drain_state(manifest: &Manifest, save_dir: &Path, session_id: Uuid) -> Result<DrainState> {
    let root = new_directory(manifest, save_dir)?;
    let writer = AtomicWriter::new(save_dir, &session_id.to_string())?;
    let staged_dir = root.map(|name| (writer.part_path("tree"), save_dir.join(name)));
    if let Some((src, _)) = &staged_dir { std::fs::create_dir(src)?; }
    let mut parts = HashMap::with_capacity(manifest.files.len());
    let mut files_remaining = 0;
    for f in &manifest.files {
        let path = if let (Some(name), Some((src, _))) = (root, &staged_dir) {
            src.join(Path::new(&f.rel_path).strip_prefix(name)?)
        } else if f.kind == FileKind::Dir {
            save_dir.join(&f.rel_path)
        } else {
            // 合并到已有目录时按 ID 暂存,避免 a/b 和 a_b 路径冲突。
            writer.part_path(&f.id.to_string())
        };
        if f.kind == FileKind::Dir {
            std::fs::create_dir_all(path)?;
            continue;
        }
        if f.size == 0 {
            File::create_new(&path)?;
        } else {
            files_remaining += 1;
        }
        let part = Part { path, size: f.size, received: AtomicU64::new(0), file: Default::default() };
        anyhow::ensure!(parts.insert(f.id, part).is_none(), "duplicate file id");
    }
    Ok(DrainState {
        buffer_reads: parts.len() >= 32 && parts.values().all(|p| p.size <= super::SMALL_FILE),
        parts, tracker: None, total_done: AtomicU64::new(0), total: manifest.total_size,
        notify: Notify::new(), writer, staged_dir, failed: AtomicBool::new(false),
        active_drains: AtomicUsize::new(0), files_remaining: AtomicUsize::new(files_remaining),
    })
}

async fn drain_stream(data: DataStream, state: &Arc<DrainState>) {
    state.active_drains.fetch_add(1, Ordering::Relaxed);
    match data {
        DataStream::Plain(s) if state.buffer_reads => {
            drain_inner(tokio::io::BufReader::with_capacity(64 * 1024, s), state).await;
        }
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

#[derive(Default)]
struct WriteBatch {
    bytes: Vec<u8>,
    frames: Vec<(Uuid, u64, usize)>,
}

impl WriteBatch {
    // 大帧仍逐帧流水写；单帧小文件合并到同一阻塞任务，不依赖发送端的批次边界。
    async fn read<R: AsyncReadExt + Unpin>(&mut self, reader: &mut R, state: &DrainState) -> bool {
        let mut used = 0;
        while self.frames.len() < super::SMALL_BATCH {
            let Ok((id, offset, len)) = read_data_header(reader).await else { return false; };
            let Some(part) = state.parts.get(&id) else {
                state.failed.store(true, Ordering::Relaxed);
                return false;
            };
            if len == 0 || offset > part.size || len as u64 > part.size - offset {
                state.failed.store(true, Ordering::Relaxed);
                return false;
            }
            let end = used + len;
            if self.bytes.len() < end {
                if used == 0 { self.bytes = vec![0; end]; }
                else { self.bytes.resize(end, 0); }
            }
            if reader.read_exact(&mut self.bytes[used..end]).await.is_err() {
                state.failed.store(true, Ordering::Relaxed);
                return false;
            }
            self.frames.push((id, offset, len));
            used = end;
            if part.size > super::SMALL_FILE || part.size != len as u64 { break; }
        }
        true
    }

    fn write(mut self, state: &DrainState) -> std::io::Result<Self> {
        let mut start = 0;
        for (id, offset, len) in self.frames.drain(..) {
            let part = &state.parts[&id];
            part.write(offset, &self.bytes[start..start + len])?;
            state.written(id, part, offset, len as u64);
            start += len;
        }
        Ok(self)
    }
}

async fn drain_batches<R: AsyncReadExt + Unpin>(reader: &mut R, state: &Arc<DrainState>) -> Result<()> {
    let mut batch = WriteBatch::default();
    let mut pending: Option<tokio::task::JoinHandle<std::io::Result<WriteBatch>>> = None;
    loop {
        let more = batch.read(reader, state).await;
        // 回收上一批的内存。EOF 时也要提交本批已完整接收的帧。
        let spare = match pending.take() {
            Some(handle) => handle.await??,
            None => WriteBatch::default(),
        };
        if batch.frames.is_empty() { break; }
        let target = state.clone();
        let task = tokio::task::spawn_blocking(move || batch.write(&target));
        if !more {
            task.await??;
            break;
        }
        pending = Some(task);
        batch = spare;
    }
    Ok(())
}

async fn drain_inner<R: AsyncReadExt + Unpin>(mut reader: R, state: &Arc<DrainState>) -> R {
    if let Err(e) = drain_batches(&mut reader, state).await {
        tracing::error!("write failed: {e}");
        state.failed.store(true, Ordering::Relaxed);
    }
    reader
}

fn all_files_complete(state: &DrainState) -> bool {
    state.files_remaining.load(Ordering::Acquire) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn short_last_batch_preserves_only_complete_frames() {
        let session_id = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("ss-batch-{session_id}"));
        let files: Vec<_> = (0..19).map(|i| FileMeta {
            id: Uuid::new_v4(), name: i.to_string(), rel_path: i.to_string(),
            size: 3, kind: FileKind::File, hash: None,
        }).collect();
        let manifest = Manifest { session_id, files, total_size: 57, total_count: 19 };
        let state = Arc::new(build_drain_state(&manifest, &root, session_id).unwrap());
        let mut wire = Vec::new();
        for file in &manifest.files {
            crate::proto::frame::write_data(&mut wire, file.id, 0, b"abc").await.unwrap();
        }
        wire.pop();
        drain_inner(wire.as_slice(), &state).await;
        assert!(state.failed.load(Ordering::Relaxed));
        assert_eq!(state.total_done.load(Ordering::Relaxed), 54);
        for file in &manifest.files[..18] {
            assert_eq!(std::fs::read(&state.parts[&file.id].path).unwrap(), b"abc");
        }
        assert!(!state.parts[&manifest.files[18].id].path.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn verification_requires_each_file_exactly_once() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let actual = vec![(a, "a".into()), (b, "b".into())];
        assert!(!hashes_match(actual.clone(), VerifyInfo { hashes: vec![] }));
        assert!(!hashes_match(actual.clone(), VerifyInfo { hashes: vec![(a, "a".into()), (a, "a".into())] }));
        assert!(hashes_match(actual, VerifyInfo { hashes: vec![(b, "b".into()), (a, "a".into())] }));
    }

    #[test]
    fn staged_tree_merges_if_destination_appears_during_transfer() {
        let sid = Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("ss-staged-{sid}"));
        let src = root.join("src");
        let save = root.join("save");
        std::fs::create_dir_all(src.join("empty")).unwrap();
        std::fs::write(src.join("a"), b"new").unwrap();
        let (mut manifest, files) = super::super::sender::build_manifest(
            sid, &[src.to_string_lossy().into_owned()]).unwrap();
        let state = build_drain_state(&manifest, &save, sid).unwrap();
        assert!(!save.join("src").exists());
        state.parts[files.keys().next().unwrap()].write(0, b"new").unwrap();
        std::fs::create_dir(save.join("src")).unwrap();
        std::fs::write(save.join("src/a"), b"old").unwrap();
        let mut history = [crate::history::HistoryFile {
            name: "a".into(), rel_path: "src/a".into(), size: 3,
        }];
        assert!(finalize_all(&state, &manifest, &mut history));
        assert_eq!(history[0].rel_path, "src/a (1)");
        assert_eq!(history[0].name, "a (1)");
        state.writer.cleanup();
        assert_eq!(std::fs::read(save.join("src/a")).unwrap(), b"old");
        assert_eq!(std::fs::read(save.join("src/a (1)")).unwrap(), b"new");
        assert!(save.join("src/empty").is_dir());
        manifest.files[1].rel_path = "src/../outside".into();
        assert!(new_directory(&manifest, &save).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
