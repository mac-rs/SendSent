use super::{SMALL_BATCH, SMALL_FILE};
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
    #[cfg(target_os = "android")]
    let sources = files.clone();
    let result = run_sender_inner(session_id, peer_addrs, files, our.clone(), peer_name, peer_platform, events.clone(), config, secure, verify).await;
    #[cfg(target_os = "android")]
    crate::misc::release_sources(&sources);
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

    // 与控制连接握手重叠目录遍历。
    let manifest_task = tokio::task::spawn_blocking(move || build_manifest(session_id, &files));
    let mut control = Some(match connect_any(&peer_addrs).await {
        Ok(s) => { tracing::info!("sender connected (tried {peer_addrs:?})"); s }
        Err(e) => { tracing::warn!("sender connect failed for {peer_addrs:?}: {e}"); return Err(e); }
    });
    let c = control.as_mut().unwrap();
    // 让数据流优先使用已经连通的网卡地址，避免每条连接重复等待失效地址。
    let mut peer_addrs = peer_addrs;
    if let Ok(addr) = c.peer_addr()
        && let Some(index) = peer_addrs.iter().position(|a| *a == addr) {
        peer_addrs.swap(0, index);
    }
    let hello = Hello { device_id: our.device_id.clone(), name: our.name.clone(),
        platform: Platform::from_label(&our.platform), session_id, proto_ver: PROTO_VER, secure, verify };
    write_control(c, MsgType::Hello, &postcard::to_stdvec(&hello)?).await?;
    let (ty, buf) = read_control(c).await?;
    if ty != MsgType::HelloAck { return Err(anyhow!("expected helloack, got {ty:?}")); }
    let ack: HelloAck = postcard::from_bytes(&buf)?;

    let (manifest, file_map) = manifest_task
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
                hist_files, manifest.total_size, 0, crate::history::HistoryStatus::Rejected,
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
                hist_files, manifest.total_size, 0, crate::history::HistoryStatus::Rejected,
                started_at_ms, None, None,
            )));
            return Ok(());
        }
        if ty2 != MsgType::Accept { return Err(anyhow!("expected accept, got {ty2:?}")); }
    }

    // 数据连接
    let config = config.sanitized();
    // 连接数为上限。TLS 每条流都需独立握手,小会话按工作量收缩；
    // 大量小文件仍可分散在多条连接上并行读写磁盘。
    let conns = connection_budget(config.conns, manifest.total_size, files_total, is_secure);
    let segments = Arc::new(plan_segments(&manifest, &file_map, conns, config.split_threshold, config.chunk_size));
    let chunk = config.chunk_size as usize;
    let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::Transferring,
        bytes_done: 0, bytes_total: manifest.total_size, files_done: 0, files_total, speed_bps: 0 });
    let pipeline = if verify {
        super::verify::Pipeline::start(manifest.files.iter().filter_map(|f| {
            Some((f.id, f.size, file_map.get(&f.id)?))
        }), true)
    } else { None };
    let total_done = Arc::new(SendProgress {
        bytes: AtomicU64::new(0), tracker: pipeline.as_ref().map(|job| job.tracker.clone()),
    });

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
            let done = sm_done.bytes.load(Ordering::Relaxed);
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
    let workers = conns.min(segments.len());
    let next_idx = Arc::new(AtomicUsize::new(workers));
    let mut handles = tokio::task::JoinSet::new();
    let zc = !is_secure && super::zerocopy::supported() && super::zerocopy::enabled(config.zerocopy);
    for worker_idx in 0..workers {
        let addrs = peer_addrs.clone();
        let done = total_done.clone();
        let sid = session_id;
        let segs = segments.clone();
        let next = next_idx.clone();
        let tls_cfg = client_cfg.clone();
        handles.spawn(async move {
            send_worker(&addrs, &segs, &next, worker_idx, chunk, &done, sid, tls_cfg, zc).await
        });
    }
    while let Some(worker) = handles.join_next().await {
        // 不重传已经部分写入的分片,任一连接失败就停止其余连接和进度任务。
        if let Err(e) = worker.map_err(anyhow::Error::from).and_then(|r| r) {
            sm_task.abort();
            let _ = sm_task.await;
            return Err(e);
        }
    }
    sm_task.abort();
    let _ = sm_task.await;
    let done = total_done.bytes.load(Ordering::Relaxed);
    let _ = events.send(TransferEvent::Progress { session_id, state: SessionState::Finalizing,
        bytes_done: done, bytes_total: manifest.total_size, files_done: files_total, files_total, speed_bps: 0 });

    if verify {
        let hashes = super::verify::hashes(file_map.into_iter().collect(), pipeline).await?;
        let payload = postcard::to_stdvec(&VerifyInfo { hashes })?;
        if let Some(ref mut s) = control_tls {
            write_control(s, MsgType::VerifyInfo, &payload).await?;
        } else {
            write_control(control.as_mut().unwrap(), MsgType::VerifyInfo, &payload).await?;
        }
    }

    let (ty, payload) = if let Some(ref mut s) = control_tls {
        read_control(s).await?
    } else {
        read_control(control.as_mut().unwrap()).await?
    };
    let final_state = if ty == MsgType::Complete { FinishedState::Completed } else { FinishedState::Failed };
    let error = (ty != MsgType::Complete).then(|| {
        if ty == MsgType::Error && let Ok(msg) = postcard::from_bytes::<ErrorMsg>(&payload) {
            return ErrorPayload { code: msg.code, message: msg.message };
        }
        ErrorPayload { code: ErrorCode::Internal, message: "no complete".into() }
    });
    let _ = events.send(TransferEvent::Recorded(crate::history::make_record(
        crate::history::Direction::Send, &session_id.to_string(), &peer_name, peer_platform,
        hist_files, manifest.total_size, done,
        if final_state == FinishedState::Completed { crate::history::HistoryStatus::Completed } else { crate::history::HistoryStatus::Failed },
        started_at_ms, None,
        error.as_ref().map(|e| e.message.clone()),
    )));
    let _ = events.send(TransferEvent::Finished { session_id, state: final_state, error });
    Ok(())
}

fn connection_budget(limit: u32, bytes: u64, files: u64, secure: bool) -> usize {
    // 短传输优先填满至多四条流；继续增加流需要足够的数据或小文件批次摊薄开销。
    let initial = if secure { 1 } else { bytes.div_ceil(256 * 1024).min(4) };
    let by_files = files.div_ceil(32).min(4).max(files.div_ceil(256));
    initial.max(bytes.div_ceil(16 * 1024 * 1024)).max(by_files).clamp(1, u64::from(limit)) as usize
}

struct SendProgress {
    bytes: AtomicU64,
    tracker: Option<Arc<super::verify::Tracker>>,
}

impl SendProgress {
    fn record(&self, id: Uuid, offset: u64, len: u64) {
        self.bytes.fetch_add(len, Ordering::Relaxed);
        if let Some(tracker) = &self.tracker { tracker.record(id, offset, len); }
    }
}

struct Segment { file_id: Uuid, path: Arc<PathBuf>, offset: u64, len: u64 }

/// 把清单展开成工作单元:
/// - 达到分割阈值的文件拆成约 `conns * 4` 段(每段不小于 256 KiB),既保证单文件多连接,
///   又给动态队列留出足够粒度;总量不足 split_threshold 时自动下调阈值;
/// - 小文件各自为一个单元;
/// - 大段排在前面,配合动态领取减少尾部空转。
fn plan_segments(manifest: &Manifest, file_map: &HashMap<Uuid, PathBuf>, conns: usize, split: u64, chunk: u64) -> Vec<Segment> {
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
        let path = match file_map.get(&f.id) { Some(p) => Arc::new(p.clone()), None => continue };
        if f.size >= effective_split && conns > 1 {
            let max_parts = (f.size / MIN_UNIT).max(1);
            let by_size = f.size.div_ceil(MAX_UNIT);
            let parts = ((conns as u64) * 4).max(by_size).min(max_parts).max(1);
            // 尽量按整帧分配，余数集中到最后一段，避免每段都多发一个极短尾帧。
            let unit = if f.size / parts >= chunk && MAX_UNIT.is_multiple_of(chunk) {
                chunk.max(MIN_UNIT)
            } else { MIN_UNIT };
            let units = f.size / unit;
            let mut off = 0u64;
            for i in 0..parts {
                let n = units / parts + u64::from(i < units % parts);
                let end = if i == parts - 1 { f.size } else { off + n * unit };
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

/// 每条流复用最近一个源文件和两块缓冲。切换文件时 open 和首帧读共用一次阻塞任务。
#[derive(Default)]
struct BufferedSource {
    cached: Option<(Uuid, std::fs::File)>,
    bufs: [Vec<u8>; 2],
}

impl BufferedSource {
    fn read(&mut self, seg: &Segment, offset: u64, chunk: usize, slot: usize)
        -> tokio::task::JoinHandle<Result<(std::fs::File, Vec<u8>, usize)>>
    {
        let file = self.cached.take().filter(|(id, _)| *id == seg.file_id);
        let path = seg.path.clone();
        let mut buf = std::mem::take(&mut self.bufs[slot]);
        let n = (seg.offset + seg.len - offset).min(chunk as u64) as usize;
        tokio::task::spawn_blocking(move || {
            let file = match file {
                Some((_, file)) => file,
                None => crate::misc::open_source(&path)?,
            };
            if buf.len() < n { buf = vec![0; n]; }
            let mut read = 0;
            while read < n {
                let amount = crate::misc::read_at(&file, &mut buf[read..n], offset + read as u64)?;
                anyhow::ensure!(amount > 0, "file short at {}", offset + read as u64);
                read += amount;
            }
            Ok((file, buf, n))
        })
    }

    async fn send<W: AsyncWriteExt + Unpin>(
        &mut self, data: &mut W, seg: &Segment, chunk: usize, done: &SendProgress,
    ) -> Result<()> {
        let mut offset = seg.offset;
        let mut slot = 0;
        let mut pending = self.read(seg, offset, chunk, slot);
        loop {
            let (file, buf, n) = pending.await??;
            self.cached = Some((seg.file_id, file));
            self.bufs[slot] = buf;
            let next = offset + n as u64;
            let prefetch = (next < seg.offset + seg.len).then(|| self.read(seg, next, chunk, slot ^ 1));
            write_data(data, seg.file_id, offset, &self.bufs[slot][..n]).await?;
            done.record(seg.file_id, offset, n as u64);
            let Some(task) = prefetch else { break; };
            pending = task;
            offset = next;
            slot ^= 1;
        }
        Ok(())
    }
}

/// 每条连接只缓存最近的源文件。连续领取同一大文件的分片时避免反复 open。
async fn send_segment_zerocopy(
    data: &mut TcpStream, seg: &Segment, chunk: usize, done: &SendProgress,
    cached: &mut Option<(Uuid, std::fs::File)>,
) -> Result<()> {
    if cached.as_ref().is_none_or(|(id, _)| *id != seg.file_id) {
        let path = seg.path.clone();
        let file = tokio::task::spawn_blocking(move || crate::misc::open_source(&path)).await??;
        *cached = Some((seg.file_id, file));
    }
    let file = &cached.as_ref().unwrap().1;
    let end = seg.offset + seg.len;
    let mut off = seg.offset;
    while off < end {
        let n = (end - off).min(chunk as u64) as usize;
        crate::proto::frame::write_data_header(data, seg.file_id, off, n as u32).await?;
        super::zerocopy::send_payload(data, file, off, n).await?;
        done.record(seg.file_id, off, n as u64);
        off += n as u64;
    }
    Ok(())
}

/// 队列按长度降序,进入小文件区后剩余分片都能放入单帧。
/// 跨文件合并阻塞池调度和网络写,每个文件仍保留独立的标准帧头。
async fn send_small_files<W: AsyncWriteExt + Unpin>(
    data: &mut W, segments: &Arc<Vec<Segment>>, next: &AtomicUsize,
    mut first: usize, done: &SendProgress,
) -> Result<()> {
    let mut buf = Vec::new();
    while first < segments.len() {
        let start = next.fetch_add(SMALL_BATCH - 1, Ordering::Relaxed);
        let end = (start + SMALL_BATCH - 1).min(segments.len());
        let segs = segments.clone();
        let (bytes, payload) = tokio::task::spawn_blocking(move || -> Result<_> {
            buf.clear();
            let mut payload = 0;
            for idx in std::iter::once(first).chain(start..end) {
                let seg = &segs[idx];
                let len = seg.len as usize;
                buf.extend_from_slice(&crate::proto::frame::data_header(seg.file_id, seg.offset, len)?);
                let base = buf.len();
                buf.resize(base + len, 0);
                let file = crate::misc::open_source(&seg.path)?;
                let mut read = 0;
                while read < len {
                    let n = crate::misc::read_at(&file, &mut buf[base + read..], seg.offset + read as u64)?;
                    if n == 0 { return Err(anyhow!("file short at {}", seg.offset + read as u64)); }
                    read += n;
                }
                payload += seg.len;
            }
            Ok((buf, payload))
        }).await??;
        buf = bytes;
        data.write_all(&buf).await?;
        done.bytes.fetch_add(payload, Ordering::Relaxed);
        first = next.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

async fn connect_any(addrs: &[SocketAddr]) -> Result<TcpStream> {
    let mut last = None;
    for a in addrs { match TcpStream::connect(a).await { Ok(s) => { tune_socket(&s); return Ok(s); } Err(e) => last = Some(e) } }
    Err(anyhow!("connect failed: {:?}", last))
}

#[allow(clippy::too_many_arguments)]
async fn send_worker(
    addrs: &[SocketAddr], segments: &Arc<Vec<Segment>>, next: &Arc<AtomicUsize>,
    first_seg: usize, chunk: usize, done: &SendProgress, sid: Uuid,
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
    let mut source = BufferedSource::default();
    let mut idx = first_seg;
    if let Some(client_cfg) = tls_cfg {
        let buf = crate::transfer::TLS_STREAM_BUF;
        let buffered = tokio::io::BufStream::with_capacity(buf, buf, data);
        let mut tls = tokio_rustls::TlsConnector::from(client_cfg)
            .connect("sendsent".try_into().unwrap(), buffered).await
            .map_err(|e| anyhow!("data TLS: {e}"))?;
        while let Some(seg) = segments.get(idx) {
            if seg.len <= SMALL_FILE {
                send_small_files(&mut tls, segments, next, idx, done).await?;
                break;
            }
            source.send(&mut tls, seg, chunk, done).await?;
            idx = next.fetch_add(1, Ordering::Relaxed);
        }
        // 关键:TLS 1.3 服务端握手后会发 NewSessionTicket 等记录。发送端若从不读取
        // 对端数据就直接关闭 socket,内核会发 RST,接收端会丢弃已缓冲的应用数据
        // (表现为收到 0 字节)。这里先发 close_notify,再把对端记录读到 EOF,
        // 让连接优雅关闭(发 FIN 而非 RST)。加超时兜底,避免异常对端导致永久等待。
        tls.shutdown().await?;
        let mut sink = [0u8; 4096];
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match tokio::time::timeout_at(deadline, tls.read(&mut sink)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(_)) => continue,
            }
        }
    } else {
        let mut cached = None;
        while let Some(seg) = segments.get(idx) {
            if seg.len <= SMALL_FILE {
                send_small_files(&mut data, segments, next, idx, done).await?;
                break;
            }
            if zerocopy {
                send_segment_zerocopy(&mut data, seg, chunk, done, &mut cached).await?;
            } else {
                source.send(&mut data, seg, chunk, done).await?;
            }
            idx = next.fetch_add(1, Ordering::Relaxed);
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
                        walk_entry(&ep, &child_rel, &mut local)?;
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
            walk_entry(&ep, &child_rel, &mut out)?;
        }
    }
    Ok(out)
}

fn walk_entry(p: &Path, rel: &str, out: &mut WalkOut) -> Result<()> {
    let metadata = std::fs::metadata(p)?;
    let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    if metadata.is_dir() {
        out.metas.push(FileMeta { id: Uuid::new_v4(), name: name.clone(), rel_path: rel.to_string(), size: 0, kind: FileKind::Dir, hash: None });
        for entry in std::fs::read_dir(p)? {
            let entry = entry?;
            let ep = entry.path();
            let ename = ep.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
            let child_rel = format!("{rel}/{ename}");
            walk_entry(&ep, &child_rel, out)?;
        }
    } else {
        let size = metadata.len();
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
    fn connection_budget_limits_handshakes_and_respects_configuration() {
        assert_eq!(connection_budget(16, 0, 0, true), 1);
        assert_eq!(connection_budget(16, 4096, 10, false), 1);
        assert_eq!(connection_budget(16, 128 << 20, 1, true), 8);
        assert_eq!(connection_budget(16, 128 << 20, 1, false), 8);
        assert_eq!(connection_budget(16, 256 << 20, 1, false), 16);
        assert_eq!(connection_budget(16, 4096 * 1000, 1000, false), 4);
        assert_eq!(connection_budget(4, 4096, 1000, true), 4);
        assert_eq!(connection_budget(1, 1 << 30, 1, false), 1);
    }

    #[test]
    fn plan_segments_covers_big_file_exactly_once() {
        let id = Uuid::new_v4();
        let size = 100 * 1024 * 1024;
        let (manifest, map) = manifest_with(vec![meta(id, size)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024, 1024 * 1024);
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
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024, 1024 * 1024);
        assert_eq!(segs.len(), 2, "small files are one unit each; zero-byte skipped");
        assert_eq!(segs.iter().map(|s| s.len).sum::<u64>(), 8 * 1024 * 1024);
        assert_eq!(segs.iter().filter(|s| s.file_id == z).count(), 0);
    }

    #[test]
    fn unaligned_file_has_one_short_frame() {
        let chunk = 1024 * 1024;
        let size = 128 * chunk + 65563;
        let (manifest, map) = manifest_with(vec![meta(Uuid::new_v4(), size)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * chunk, chunk);
        assert!(segs.iter().all(|s| s.offset % chunk == 0));
        assert_eq!(segs.iter().map(|s| s.len.div_ceil(chunk)).sum::<u64>(), size.div_ceil(chunk));
        assert_eq!(segs.iter().map(|s| s.len).sum::<u64>(), size);
    }

    #[test]
    fn plan_segments_uses_min_unit_granularity() {
        let id = Uuid::new_v4();
        let (manifest, map) = manifest_with(vec![meta(id, 8 * 1024 * 1024)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024, 1024 * 1024);
        assert_eq!(segs.len(), 32); // 8 MiB / 256 KiB min unit
        assert!(segs.iter().all(|s| s.len == 256 * 1024));
    }

    #[test]
    fn plan_segments_splits_single_file_below_total_threshold() {
        let id = Uuid::new_v4();
        let size = 7 * 1024 * 1024;
        let (manifest, map) = manifest_with(vec![meta(id, size)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024, 1024 * 1024);
        assert_eq!(segs.len(), 28, "7 MiB in 256 KiB units");
        assert_eq!(segs.iter().map(|s| s.len).sum::<u64>(), size);
        assert!(segs.windows(2).all(|w| w[0].len >= w[1].len));
    }

    #[test]
    fn plan_segments_caps_unit_size_for_huge_file() {
        let id = Uuid::new_v4();
        let size = 1024 * 1024 * 1024; // 1 GiB
        let (manifest, map) = manifest_with(vec![meta(id, size)]);
        let segs = plan_segments(&manifest, &map, 16, 8 * 1024 * 1024, 1024 * 1024);
        assert_eq!(segs.len(), 128, "1 GiB in 8 MiB work units");
        assert!(segs.iter().all(|s| s.len == 8 * 1024 * 1024));
        assert_eq!(segs.iter().map(|s| s.len).sum::<u64>(), size);
    }
}
