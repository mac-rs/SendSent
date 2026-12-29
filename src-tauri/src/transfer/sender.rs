use crate::events::{TransferEvent, SessionState, FinishedState, ErrorPayload};
use crate::proto::frame::{read_control, write_control, write_data};
use crate::proto::messages::*;
use crate::store::{Identity, TransferConfig};
use crate::transfer::sock::tune_socket;
use anyhow::{Result, anyhow};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::client::TlsStream;
use uuid::Uuid;

#[allow(clippy::too_many_arguments)]
pub async fn run_sender(
    session_id: Uuid, peer_addrs: Vec<SocketAddr>, files: Vec<String>,
    our: Identity, peer_name: String, peer_platform: crate::discovery::Platform,
    events: mpsc::UnboundedSender<TransferEvent>,
    config: TransferConfig, secure: bool, verify: bool,
) -> Result<()> {
    let result = run_sender_inner(session_id, peer_addrs, files, our.clone(), peer_name, peer_platform, events.clone(), config, secure, verify).await;
    if let Err(e) = &result {
        tracing::error!("sender failed: {e}");
        let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Failed,
            error: Some(ErrorPayload { code: ErrorCode::Internal, message: e.to_string() }) });
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_sender_inner(
    session_id: Uuid, peer_addrs: Vec<SocketAddr>, files: Vec<String>,
    our: Identity, peer_name: String, peer_platform: crate::discovery::Platform,
    events: mpsc::UnboundedSender<TransferEvent>,
    config: TransferConfig, secure: bool, verify: bool,
) -> Result<()> {
    let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::Connecting,
        bytes_done: 0, bytes_total: 0, files_done: 0, files_total: 0, speed_bps: 0 });

    let mut control = Some(match connect_any(&peer_addrs).await {
        Ok(s) => { tracing::info!("sender connected (tried {peer_addrs:?})"); s }
        Err(e) => { tracing::warn!("sender connect failed for {peer_addrs:?}: {e}"); return Err(e); }
    });
    let c = control.as_mut().unwrap();
    let hello = Hello { device_id: our.device_id.clone(), name: our.name.clone(),
        platform: Platform::from_label(&our.platform), session_id, proto_ver: PROTO_VER, secure, verify };
    write_control(c, MsgType::Hello, &postcard::to_stdvec(&hello)?).await?;
    let (ty, buf) = read_control(c).await?;
    if ty != MsgType::HelloAck { return Err(anyhow!("expected helloack, got {ty:?}")); }
    let ack: HelloAck = postcard::from_bytes(&buf)?;

    let (manifest, file_map) = tokio::task::spawn_blocking(move || build_manifest(session_id, &files))
        .await
        .map_err(|e| anyhow!("manifest task failed: {e}"))??;
    let files_total = manifest.files.iter().filter(|f| f.kind == FileKind::File).count() as u64;
    let started_at_ms = crate::history::now_ms();
    let hist_files: Vec<crate::history::HistoryFile> = manifest.files.iter()
        .filter(|f| f.kind == FileKind::File)
        .map(|f| crate::history::HistoryFile { name: f.name.clone(), size: f.size, rel_path: f.name.clone() })
        .collect();
    let is_secure = secure && ack.secure_ok;
    // 整个会话共用一个 ClientConfig(控制连接 + 所有数据连接)。
    let client_cfg = is_secure.then(crate::transfer::tls::make_client_config);
    let mut control_tls: Option<TlsStream<TcpStream>> = None;

    if is_secure {
        let plain = control.take().unwrap();
        let mut stream = tokio_rustls::TlsConnector::from(client_cfg.clone().expect("secure config"))
            .connect("sendsent".try_into().unwrap(), plain).await
            .map_err(|e| anyhow!("TLS connect: {e}"))?;
        let pin = format!("{:06}", rand::random::<u32>() % 1_000_000);
        write_control(&mut stream, MsgType::PinCode, &postcard::to_stdvec(&PinCode { pin: pin.clone() })?).await?;
        let (ty_pin, buf_pin) = read_control(&mut stream).await?;
        if ty_pin != MsgType::PinCode { return Err(anyhow!("expected PinCode response, got {ty_pin:?}")); }
        let resp: PinCode = postcard::from_bytes(&buf_pin)?;
        if resp.pin != pin { return Err(anyhow!("PIN mismatch")); }
        write_control(&mut stream, MsgType::Manifest, &postcard::to_stdvec(&manifest)?).await?;
        let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::AwaitingAccept,
            bytes_done: 0, bytes_total: manifest.total_size, files_done: 0, files_total, speed_bps: 0 });
        let (ty2, _) = read_control(&mut stream).await?;
        if ty2 == MsgType::Reject {
            let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Rejected, error: None });
            let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
                crate::history::Direction::Send, &session_id.to_string(), &peer_name, peer_platform,
                hist_files.clone(), manifest.total_size, 0, crate::history::HistoryStatus::Rejected,
                started_at_ms, None, None,
            )));
            return Ok(());
        }
        if ty2 != MsgType::Accept { return Err(anyhow!("expected accept, got {ty2:?}")); }
        control_tls = Some(stream);
    } else {
        let c = control.as_mut().unwrap();
        write_control(c, MsgType::Manifest, &postcard::to_stdvec(&manifest)?).await?;
        let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::AwaitingAccept,
            bytes_done: 0, bytes_total: manifest.total_size, files_done: 0, files_total, speed_bps: 0 });
        let (ty2, _) = read_control(c).await?;
        if ty2 == MsgType::Reject {
            let _ = events.send(TransferEvent::Finished { session_id, state: FinishedState::Rejected, error: None });
            let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
                crate::history::Direction::Send, &session_id.to_string(), &peer_name, peer_platform,
                hist_files.clone(), manifest.total_size, 0, crate::history::HistoryStatus::Rejected,
                started_at_ms, None, None,
            )));
            return Ok(());
        }
        if ty2 != MsgType::Accept { return Err(anyhow!("expected accept, got {ty2:?}")); }
    }

    // 数据连接
    let segments = Arc::new(plan_segments(&manifest, &file_map, config.conns as usize, config.split_threshold));
    let chunk = config.chunk_size as usize;
    // worker 缓冲按本会话最大 segment 裁剪:小文件/小 chunk 场景不必每连接预分配 2×1 MiB。
    let worker_buf = (segments.iter().map(|s| s.len).max().unwrap_or(0).min(chunk as u64) as usize)
        .clamp(1, chunk.max(1));
    let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::Transferring,
        bytes_done: 0, bytes_total: manifest.total_size, files_done: 0, files_total, speed_bps: 0 });
    let total_done = Arc::new(AtomicU64::new(0));

    // 发送端网速统计(周期性 emit Progress 事件,保持前端速度显示)
    let sm_done = total_done.clone();
    let sm_events = events.clone();
    let sm_sid = session_id;
    let sm_total = manifest.total_size;
    let sm_ftotal = files_total;
    let sm_task = tokio::spawn(async move {
        let mut meter = crate::transfer::meter::SpeedMeter::new(std::time::Duration::from_secs(1));
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let done = sm_done.load(Ordering::Relaxed);
            meter.record(std::time::Instant::now(), done);
            let _ = sm_events.send(TransferEvent::Progress {
                session_id: sm_sid, state: SessionState::Transferring,
                bytes_done: done, bytes_total: sm_total,
                files_done: 0, files_total: sm_ftotal, speed_bps: meter.bps(),
            });
            if done >= sm_total { break; }
        }
    });

    // 动态工作队列:各连接按需领取 segment,避免静态分配下的尾延迟/负载不均。
    // 每个 worker 先固定领一个首段(round-robin),防止握手快的连接抢光所有段、
    // 留下只连不传的空闲连接(空连接在 TLS 下会等不到对端 close_notify)。
    let workers = (config.conns as usize).min(segments.len());
    let next_idx = Arc::new(AtomicUsize::new(workers));
    let mut handles = Vec::new();
    let zc = config.zerocopy;
    for worker_idx in 0..workers {
        let addrs = peer_addrs.clone();
        let done = total_done.clone();
        let sid = session_id;
        let segs = segments.clone();
        let next = next_idx.clone();
        let tls_cfg = client_cfg.clone();
        let handle: tokio::task::JoinHandle<()> = tokio::spawn(async move {
            // 不自动重试:重试会重发整个 segment,receiver 会重复累加进度导致完成判定错乱。
            // 失败即止——局域网稳定,单连接失败概率低;失败由用户决定是否重发整个文件。
            if let Err(e) = send_worker(&addrs, &segs, &next, worker_idx, worker_buf, &done, sid, tls_cfg, zc).await {
                tracing::error!("data worker failed: {e}");
            }
        });
        handles.push(handle);
    }
    for h in handles { let _ = h.await; }
    sm_task.abort();

    if verify {
        // 各文件哈希并行在阻塞线程池中计算,不占用 tokio worker。
        let mut tasks = Vec::with_capacity(file_map.len());
        for (id, path) in &file_map {
            let (id, path) = (*id, path.clone());
            tasks.push(tokio::task::spawn_blocking(move || -> Result<(Uuid, String)> {
                Ok((id, crate::transfer::hash_file(&path)?))
            }));
        }
        let mut hashes: Vec<(Uuid, String)> = Vec::with_capacity(tasks.len());
        for t in tasks { hashes.push(t.await??); }
        let payload = postcard::to_stdvec(&VerifyInfo { hashes })?;
        if let Some(ref mut s) = control_tls {
            write_control(s, MsgType::VerifyInfo, &payload).await?;
        } else {
            write_control(control.as_mut().unwrap(), MsgType::VerifyInfo, &payload).await?;
        }
    }

    let done = total_done.load(Ordering::Relaxed);
    let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::Finalizing,
        bytes_done: done, bytes_total: manifest.total_size, files_done: files_total, files_total, speed_bps: 0 });

    let final_state = if let Some(ref mut s) = control_tls {
        let (ty, _) = read_control(s).await?;
        if ty == MsgType::Complete { FinishedState::Completed } else { FinishedState::Failed }
    } else {
        let (ty, _) = read_control(control.as_mut().unwrap()).await?;
        if ty == MsgType::Complete { FinishedState::Completed } else { FinishedState::Failed }
    };
    let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
        crate::history::Direction::Send, &session_id.to_string(), &peer_name, peer_platform,
        hist_files.clone(), manifest.total_size, done,
        if final_state == FinishedState::Completed { crate::history::HistoryStatus::Completed } else { crate::history::HistoryStatus::Failed },
        started_at_ms, None,
        if final_state == FinishedState::Failed { Some("no complete".into()) } else { None },
    )));
    let _ = events.send(TransferEvent::Finished { session_id, state: final_state,
        error: if final_state == FinishedState::Failed { Some(ErrorPayload { code: ErrorCode::Internal, message: "no complete".into() }) } else { None } });
    Ok(())
}

struct Segment { file_id: Uuid, path: PathBuf, offset: u64, len: u64 }

/// 把清单展开成工作单元:
/// - 达到分割阈值的文件拆成约 `conns * 4` 段(每段不小于 256 KiB),既保证单文件多连接,
///   又给动态队列留出足够粒度;总量不足 split_threshold 时自动下调阈值;
/// - 小文件各自为一个单元;
/// - 大段排在前面,配合动态领取减少尾部空转。
fn plan_segments(manifest: &Manifest, file_map: &HashMap<Uuid, PathBuf>, conns: usize, split: u64) -> Vec<Segment> {
    const MIN_UNIT: u64 = 256 * 1024;
    // 超大文件也限制单段大小,保证动态队列有足够 work-stealing 粒度(尾延迟 <= ~8 MiB)。
    const MAX_UNIT: u64 = 8 * 1024 * 1024;
    let conns = conns.max(1);
    let effective_split = if manifest.total_size >= split {
        split
    } else {
        split.min((manifest.total_size / ((conns as u64) * 4).max(1)).max(MIN_UNIT * 2))
    };
    let mut segments: Vec<Segment> = Vec::new();
    for f in &manifest.files {
        if f.kind != FileKind::File || f.size == 0 { continue; }
        let path = match file_map.get(&f.id) { Some(p) => p.clone(), None => continue };
        if f.size >= effective_split && conns > 1 {
            let max_parts = (f.size / MIN_UNIT).max(1);
            let by_size = f.size.div_ceil(MAX_UNIT);
            let parts = ((conns as u64) * 4).max(by_size).min(max_parts).max(1);
            let each = f.size / parts;
            let mut off = 0u64;
            for i in 0..parts {
                let end = if i == parts - 1 { f.size } else { off + each };
                if end > off { segments.push(Segment { file_id: f.id, path: path.clone(), offset: off, len: end - off }); }
                off = end;
            }
        } else {
            segments.push(Segment { file_id: f.id, path, offset: 0, len: f.size });
        }
    }
    segments.sort_by_key(|s| std::cmp::Reverse(s.len));
    segments
}

async fn open_source_async(path: PathBuf) -> Result<Arc<std::fs::File>> {
    let file = tokio::task::spawn_blocking(move || crate::misc::open_source(&path))
        .await
        .map_err(|e| anyhow!("open task failed: {e}"))??;
    Ok(Arc::new(file))
}

/// 在阻塞线程池中定位读一块,缓冲随任务带回,避免重新分配。
fn spawn_read(file: &Arc<std::fs::File>, off: u64, mut buf: Vec<u8>, n: usize)
    -> tokio::task::JoinHandle<(Vec<u8>, std::io::Result<usize>)>
{
    let file = file.clone();
    tokio::task::spawn_blocking(move || {
        let r = crate::misc::read_at(&file, &mut buf[..n], off);
        (buf, r)
    })
}

/// 打开源文件并读入第一块(一次阻塞池往返完成 open + 首块 read)。
async fn open_and_read_first(path: PathBuf, off: u64, len: usize, mut buf: Vec<u8>)
    -> Result<(Vec<u8>, Arc<std::fs::File>, usize)>
{
    let (buf, res) = tokio::task::spawn_blocking(move || {
        let r = (|| -> std::io::Result<(Arc<std::fs::File>, usize)> {
            let file = Arc::new(crate::misc::open_source(&path)?);
            let n = crate::misc::read_at(&file, &mut buf[..len], off)?;
            Ok((file, n))
        })();
        (buf, r)
    }).await.map_err(|e| anyhow!("file open/read task failed: {e}"))?;
    let (file, read) = res?;
    Ok((buf, file, read))
}

/// 双缓冲:在当前块写网络的同时,预读下一块到阻塞线程池。
/// 单块 segment(小文件/小分片)把 open+read 合并为一次阻塞池任务。
async fn send_segment_buffered<W: AsyncWriteExt + Unpin>(
    data: &mut W, seg: &Segment, bufs: &mut [Vec<u8>; 2], done: &AtomicU64,
) -> Result<()> {
    let seg_len = seg.len as usize;
    if seg_len == 0 { return Ok(()); }
    let first_n = bufs[0].len().min(seg_len);
    let b = std::mem::take(&mut bufs[0]);
    let (b, file, first_read) = open_and_read_first(seg.path.clone(), seg.offset, first_n, b).await?;
    bufs[0] = b;
    if first_read == 0 { return Err(anyhow!("file short at {}", seg.offset)); }
    if seg_len <= first_n {
        if first_read < seg_len { return Err(anyhow!("file short at {}", seg.offset + first_read as u64)); }
        write_data(data, seg.file_id, seg.offset, &bufs[0][..first_read]).await?;
        done.fetch_add(first_read as u64, Ordering::Relaxed);
        return Ok(());
    }
    let end = seg.offset + seg.len;
    let mut off = seg.offset;
    let mut read = first_read;
    let mut cur = 0usize;
    loop {
        let next_off = off + read as u64;
        let next_idx = cur ^ 1;
        let mut pending = if next_off < end {
            let n = bufs[next_idx].len().min((end - next_off) as usize);
            Some(spawn_read(&file, next_off, std::mem::take(&mut bufs[next_idx]), n))
        } else { None };
        write_data(data, seg.file_id, off, &bufs[cur][..read]).await?;
        done.fetch_add(read as u64, Ordering::Relaxed);
        off = next_off;
        if off >= end { break; }
        let handle = pending.take().expect("prefetch scheduled");
        let (buf, res) = handle.await.map_err(|e| anyhow!("file read task failed: {e}"))?;
        bufs[next_idx] = buf;
        read = res?;
        if read == 0 { return Err(anyhow!("file short at {}", off)); }
        cur = next_idx;
    }
    Ok(())
}

async fn send_segment(data: &mut TcpStream, seg: &Segment, bufs: &mut [Vec<u8>; 2], done: &AtomicU64, zerocopy: bool) -> Result<()> {
    // 可选零拷贝路径(sendfile);由配置 / SENDSENT_ZEROCOPY 决定。
    // 仅 sendfile 可用的平台启用,其余平台走双缓冲路径(更快且不阻塞 runtime)。
    if crate::transfer::zerocopy::enabled(zerocopy) && crate::transfer::zerocopy::supported() {
        let file = open_source_async(seg.path.clone()).await?;
        use crate::proto::frame::write_data_header;
        let mut off = seg.offset;
        let end = seg.offset + seg.len;
        let chunk = bufs[0].len();
        while off < end {
            let n = chunk.min((end - off) as usize) as u32;
            write_data_header(data, seg.file_id, off, n).await?;
            data.flush().await?; // 确保 29 字节帧头先于 sendfile 到达对端
            crate::transfer::zerocopy::send_payload(data, &file, off, n as usize).await?;
            off += n as u64;
            done.fetch_add(n as u64, Ordering::Relaxed);
        }
        return Ok(());
    }
    send_segment_buffered(data, seg, bufs, done).await
}

async fn send_segment_secure<W: AsyncWriteExt + Unpin>(data: &mut W, seg: &Segment, bufs: &mut [Vec<u8>; 2], done: &AtomicU64) -> Result<()> {
    send_segment_buffered(data, seg, bufs, done).await
}

async fn connect_any(addrs: &[SocketAddr]) -> Result<TcpStream> {
    let mut last = None;
    for a in addrs { match TcpStream::connect(a).await { Ok(s) => { tune_socket(&s); return Ok(s); } Err(e) => last = Some(e) } }
    Err(anyhow!("connect failed: {:?}", last))
}

#[allow(clippy::too_many_arguments)]
async fn send_worker(
    addrs: &[SocketAddr], segments: &Arc<Vec<Segment>>, next: &Arc<AtomicUsize>,
    first_seg: usize, chunk: usize, done: &AtomicU64, sid: Uuid,
    tls_cfg: Option<Arc<rustls::ClientConfig>>, zerocopy: bool,
) -> Result<()> {
    let mut data = match connect_any(addrs).await {
        Ok(s) => { tracing::debug!("send_worker {sid}: connected"); s }
        Err(e) => { tracing::warn!("send_worker {sid}: connect failed: {e}"); return Err(e); }
    };
    if let Err(e) = write_control(&mut data, MsgType::DataOpen, &postcard::to_stdvec(&DataOpen { session_id: sid })?).await {
        tracing::warn!("send_worker {sid}: DataOpen write failed: {e}");
        return Err(e.into());
    }
    // 每条连接只分配一次双缓冲,跨所有 segment 复用(小文件不再各自分配 1 MiB)。
    let mut bufs = [vec![0u8; chunk], vec![0u8; chunk]];
    let mut first = Some(first_seg);
    let next_index = |first: &mut Option<usize>| first.take().unwrap_or_else(|| next.fetch_add(1, Ordering::Relaxed));
    if let Some(client_cfg) = tls_cfg {
        let buf = crate::transfer::TLS_STREAM_BUF;
        let buffered = tokio::io::BufStream::with_capacity(buf, buf, data);
        let mut tls = tokio_rustls::TlsConnector::from(client_cfg)
            .connect("sendsent".try_into().unwrap(), buffered).await
            .map_err(|e| anyhow!("data TLS: {e}"))?;
        while let Some(seg) = segments.get(next_index(&mut first)) {
            send_segment_secure(&mut tls, seg, &mut bufs, done).await?;
        }
        // 关键:TLS 1.3 服务端握手后会发 NewSessionTicket 等记录。发送端若从不读取
        // 对端数据就直接关闭 socket,内核会发 RST,接收端会丢弃已缓冲的应用数据
        // (表现为收到 0 字节)。这里先发 close_notify,再把对端记录读到 EOF,
        // 让连接优雅关闭(发 FIN 而非 RST)。加超时兜底,避免异常对端导致永久等待。
        let _ = tls.shutdown().await;
        let mut sink = [0u8; 4096];
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match tokio::time::timeout_at(deadline, tls.read(&mut sink)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(_)) => continue,
            }
        }
    } else {
        while let Some(seg) = segments.get(next_index(&mut first)) {
            send_segment(&mut data, seg, &mut bufs, done, zerocopy).await?;
        }
        let _ = data.shutdown().await;
    }
    Ok(())
}

#[derive(Default)]
struct WalkOut {
    metas: Vec<FileMeta>,
    map: HashMap<Uuid, PathBuf>,
    total: u64,
}

impl WalkOut {
    fn merge(&mut self, other: WalkOut) {
        self.metas.extend(other.metas);
        self.map.extend(other.map);
        self.total += other.total;
    }
}

pub fn build_manifest(session_id: Uuid, files: &[String]) -> Result<(Manifest, HashMap<Uuid, PathBuf>)> {
    let mut out = WalkOut::default();
    for f in files { out.merge(walk_root(f)?); }
    let count = out.metas.len() as u64;
    Ok((Manifest { session_id, files: out.metas, total_size: out.total, total_count: count }, out.map))
}

/// 顶层目录条目多时按块并行遍历(APFS 元数据操作可并行);少量条目保持串行。
fn walk_root(abs: &str) -> Result<WalkOut> {
    const PARALLEL_THRESHOLD: usize = 16;
    let p = Path::new(abs);
    let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    if !p.is_dir() {
        let mut out = WalkOut::default();
        let size = crate::misc::source_len(p)?;
        let id = Uuid::new_v4();
        out.map.insert(id, p.to_path_buf());
        out.metas.push(FileMeta { id, name, rel_path: p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into()), size, kind: FileKind::File, hash: None });
        out.total = size;
        return Ok(out);
    }
    let mut out = WalkOut::default();
    out.metas.push(FileMeta { id: Uuid::new_v4(), name: name.clone(), rel_path: name.clone(), size: 0, kind: FileKind::Dir, hash: None });
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(p)?.collect::<std::io::Result<Vec<_>>>()?;
    if entries.len() >= PARALLEL_THRESHOLD {
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 4).min(entries.len());
        let chunk = entries.len().div_ceil(threads);
        let results: Vec<Result<WalkOut>> = std::thread::scope(|scope| {
            let handles: Vec<_> = entries.chunks(chunk).map(|slice| {
                let parent_rel = name.as_str();
                scope.spawn(move || -> Result<WalkOut> {
                    let mut local = WalkOut::default();
                    for entry in slice {
                        let ep = entry.path();
                        let ename = ep.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
                        let child_rel = format!("{parent_rel}/{ename}");
                        walk_entry(&ep.to_string_lossy(), &child_rel, &mut local)?;
                    }
                    Ok(local)
                })
            }).collect();
            handles.into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("walk worker panicked"))))
                .collect()
        });
        for r in results { out.merge(r?); }
    } else {
        for entry in entries {
            let ep = entry.path();
            let ename = ep.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
            let child_rel = format!("{name}/{ename}");
            walk_entry(&ep.to_string_lossy(), &child_rel, &mut out)?;
        }
    }
    Ok(out)
}

fn walk_entry(abs: &str, rel: &str, out: &mut WalkOut) -> Result<()> {
    let p = Path::new(abs);
    let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    if p.is_dir() {
        out.metas.push(FileMeta { id: Uuid::new_v4(), name: name.clone(), rel_path: rel.to_string(), size: 0, kind: FileKind::Dir, hash: None });
        for entry in std::fs::read_dir(p)? {
            let entry = entry?;
            let ep = entry.path();
            let ename = ep.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
            let child_rel = format!("{rel}/{ename}");
            walk_entry(&ep.to_string_lossy(), &child_rel, out)?;
        }
    } else {
        let size = crate::misc::source_len(p)?;
        let id = Uuid::new_v4();
        out.map.insert(id, p.to_path_buf());
        out.metas.push(FileMeta { id, name, rel_path: rel.to_string(), size, kind: FileKind::File, hash: None });
        out.total += size;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(id: Uuid, size: u64) -> FileMeta {
        FileMeta { id, name: "f".into(), rel_path: "f".into(), size, kind: FileKind::File, hash: None }
    }

    fn manifest_with(files: Vec<FileMeta>) -> (Manifest, HashMap<Uuid, PathBuf>) {
        let mut map = HashMap::new();
        for f in &files { map.insert(f.id, PathBuf::from(format!("/tmp/{}", f.id))); }
        let total_size = files.iter().map(|f| f.size).sum();
        let total_count = files.len() as u64;
        (Manifest { session_id: Uuid::new_v4(), files, total_size, total_count }, map)
    }

    #[test]
    fn plan_segments_covers_big_file_exactly_once() {
        let id = Uuid::new_v4();
        let size = 100 * 1024 * 1024;
        let (manifest, map) = manifest_with(vec![meta(id, size)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024);
        assert_eq!(segs.len(), 64, "should split into conns*4 units");
        let mut ranges: Vec<(u64, u64)> = segs.iter().map(|s| (s.offset, s.offset + s.len)).collect();
        ranges.sort();
        let mut cur = 0;
        for (s, e) in ranges { assert_eq!(s, cur, "gap or overlap"); cur = e; }
        assert_eq!(cur, size);
        assert!(segs.windows(2).all(|w| w[0].len >= w[1].len), "big segments first");
    }

    #[test]
    fn plan_segments_small_files_not_split_and_zero_skipped() {
        let (a, b, z) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (manifest, map) = manifest_with(vec![meta(a, 1024 * 1024), meta(b, 7 * 1024 * 1024), meta(z, 0)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024);
        assert_eq!(segs.len(), 2, "small files are one unit each; zero-byte skipped");
        assert_eq!(segs.iter().map(|s| s.len).sum::<u64>(), 8 * 1024 * 1024);
        assert_eq!(segs.iter().filter(|s| s.file_id == z).count(), 0);
    }

    #[test]
    fn plan_segments_uses_min_unit_granularity() {
        let id = Uuid::new_v4();
        let (manifest, map) = manifest_with(vec![meta(id, 8 * 1024 * 1024)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024);
        assert_eq!(segs.len(), 32); // 8 MiB / 256 KiB min unit
        assert!(segs.iter().all(|s| s.len == 256 * 1024));
    }

    #[test]
    fn plan_segments_splits_single_file_below_total_threshold() {
        let id = Uuid::new_v4();
        let size = 7 * 1024 * 1024;
        let (manifest, map) = manifest_with(vec![meta(id, size)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024);
        assert_eq!(segs.len(), 28, "7 MiB in 256 KiB units");
        assert_eq!(segs.iter().map(|s| s.len).sum::<u64>(), size);
        assert!(segs.windows(2).all(|w| w[0].len >= w[1].len));
    }

    #[test]
    fn plan_segments_caps_unit_size_for_huge_file() {
        let id = Uuid::new_v4();
        let size = 1024 * 1024 * 1024; // 1 GiB
        let (manifest, map) = manifest_with(vec![meta(id, size)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024);
        assert_eq!(segs.len(), 128, "1 GiB in 8 MiB work units");
        assert!(segs.iter().all(|s| s.len == 8 * 1024 * 1024));
        assert_eq!(segs.iter().map(|s| s.len).sum::<u64>(), size);
    }
}
