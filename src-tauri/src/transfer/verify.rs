//! 在网络传输期间顺序回读已完成的前缀。只为最大文件启动一条校验流水线，
//! 不缓存乱序载荷，也不改变 VerifyInfo 的 SHA-256 格式。
use anyhow::{Result, ensure};
use ring::digest::{Context, SHA256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

const MIN_SIZE: u64 = 8 * 1024 * 1024;
const MAX_GAPS: usize = 256;

const BUFFER: usize = 256 * 1024;

/// 显式定位读，避免 Android SAF 的 dup 句柄共享文件位置。
struct FileDigest {
    file: std::fs::File,
    offset: u64,
    digest: Context,
}

impl FileDigest {
    fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            file: crate::misc::open_source(path)?,
            offset: 0,
            digest: Context::new(&SHA256),
        })
    }

    fn read_until(&mut self, end: Option<u64>, buf: &mut [u8]) -> Result<()> {
        let limit = end.unwrap_or(u64::MAX);
        while self.offset < limit {
            let len = (limit - self.offset).min(buf.len() as u64) as usize;
            let n = crate::misc::read_at(&self.file, &mut buf[..len], self.offset)?;
            if n == 0 {
                ensure!(end.is_none(), "short read during verification");
                break;
            }
            self.digest.update(&buf[..n]);
            self.offset += n as u64;
        }
        Ok(())
    }

    fn finish(self) -> String {
        hex::encode(self.digest.finish())
    }
}

pub fn hash_file(path: &Path) -> Result<String> {
    hash_with_buffer(path, &mut vec![0; BUFFER])
}

fn hash_with_buffer(path: &Path, buf: &mut [u8]) -> Result<String> {
    let mut reader = FileDigest::open(path)?;
    reader.read_until(None, buf)?;
    Ok(reader.finish())
}

/// 限制并行校验的线程数、文件描述符和内存,每个任务跨文件复用缓冲。
async fn hash_files(files: Vec<(Uuid, PathBuf)>) -> Result<Vec<(Uuid, String)>> {
    let count = files.len();
    if count == 0 {
        return Ok(Vec::new());
    }
    let workers = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(4)
        .min(count);
    let mut tasks = tokio::task::JoinSet::new();
    let queue = std::sync::Arc::new(std::sync::Mutex::new(files));
    for _ in 0..workers {
        let queue = queue.clone();
        tasks.spawn_blocking(move || -> Result<Vec<(Uuid, String)>> {
            let mut buf = vec![0; BUFFER];
            let mut hashes = Vec::new();
            loop {
                let item = queue.lock().unwrap().pop();
                let Some((id, path)) = item else {
                    break;
                };
                hashes.push((id, hash_with_buffer(&path, &mut buf)?));
            }
            Ok(hashes)
        });
    }
    let mut hashes = Vec::with_capacity(count);
    while let Some(task) = tasks.join_next().await {
        hashes.extend(task??);
    }
    Ok(hashes)
}

#[derive(Default)]
struct Ranges {
    prefix: u64,
    pending: BTreeMap<u64, u64>,
}

impl Ranges {
    // 只保留不相邻的半开区间。重叠写可能改动已校验数据，必须放弃增量结果。
    fn add(&mut self, mut start: u64, mut end: u64) -> bool {
        if start < self.prefix || start >= end {
            return false;
        }
        if let Some((&left, &right)) = self.pending.range(..=start).next_back() {
            if right > start {
                return false;
            }
            if right == start {
                self.pending.remove(&left);
                start = left;
            }
        }
        if let Some((&left, &right)) = self.pending.range(start..).next() {
            if left < end {
                return false;
            }
            if left == end {
                self.pending.remove(&left);
                end = right;
            }
        }
        if start == self.prefix {
            self.prefix = end;
        } else {
            self.pending.insert(start, end);
        }
        self.pending.len() <= MAX_GAPS
    }
}

pub(super) struct Tracker {
    id: Uuid,
    ranges: Mutex<Option<Ranges>>,
    ready: watch::Sender<u64>,
}

impl Tracker {
    pub(super) fn record(&self, id: Uuid, offset: u64, len: u64) {
        if self.id != id {
            return;
        }
        let mut state = self.ranges.lock().unwrap();
        let Some(ranges) = state.as_mut() else {
            return;
        };
        let old = ranges.prefix;
        if !ranges.add(offset, offset + len) {
            *state = None;
        } else if ranges.prefix > old {
            self.ready.send_replace(ranges.prefix);
        }
    }
}

pub(super) struct Pipeline {
    pub(super) tracker: Arc<Tracker>,
    size: u64,
    task: JoinHandle<Result<String>>,
}

impl Pipeline {
    pub(super) fn start<'a>(
        files: impl Iterator<Item = (Uuid, u64, &'a PathBuf)>,
        source: bool,
    ) -> Option<Self> {
        let (id, size, path) = files
            .filter(|(_, size, _)| *size >= MIN_SIZE)
            .max_by_key(|(_, size, _)| *size)?;
        let path = path.clone();
        let (ready, mut rx) = watch::channel(0);
        let task = tokio::spawn(async move {
            // 等第一段写完再打开临时文件。等待网络期间不占用阻塞线程。
            rx.changed().await?;
            let (mut reader, modified) = tokio::task::spawn_blocking(move || -> Result<_> {
                let reader = FileDigest::open(&path)?;
                let modified = if source {
                    reader.file.metadata()?.modified().ok()
                } else {
                    None
                };
                Ok((reader, modified))
            })
            .await??;
            let mut buf = vec![0; BUFFER];
            loop {
                let end = *rx.borrow_and_update();
                (reader, buf) = tokio::task::spawn_blocking(move || -> Result<_> {
                    reader.read_until(Some(end), &mut buf)?;
                    Ok((reader, buf))
                })
                .await??;
                if end == size {
                    break;
                }
                rx.changed().await?;
            }
            tokio::task::spawn_blocking(move || {
                let meta = reader.file.metadata()?;
                ensure!(meta.len() == size, "file size changed");
                if let Some(before) = modified {
                    ensure!(meta.modified()? == before, "source changed");
                }
                Ok(reader.finish())
            })
            .await?
        });
        let tracker = Tracker {
            id,
            ranges: Mutex::new(Some(Ranges::default())),
            ready,
        };
        Some(Self {
            tracker: Arc::new(tracker),
            size,
            task,
        })
    }

    // 覆盖不完整、过度乱序或提前读取失败时，交回原有整文件校验。
    async fn finish(self) -> Option<(Uuid, String)> {
        let covered = self
            .tracker
            .ranges
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|r| r.prefix == self.size && r.pending.is_empty());
        if !covered {
            self.task.abort();
            return None;
        }
        match self.task.await {
            Ok(Ok(hash)) => Some((self.tracker.id, hash)),
            result => {
                tracing::warn!("retrying verification after {result:?}");
                None
            }
        }
    }
}

pub(super) async fn hashes(
    mut paths: Vec<(Uuid, PathBuf)>,
    pipeline: Option<Pipeline>,
) -> Result<Vec<(Uuid, String)>> {
    let Some(job) = pipeline else {
        return hash_files(paths).await;
    };
    let Some(index) = paths.iter().position(|(id, _)| *id == job.tracker.id) else {
        anyhow::bail!("missing file in verification plan");
    };
    let file = paths.swap_remove(index);
    let (early, rest) = tokio::join!(job.finish(), hash_files(paths));
    let mut hashes = rest?;
    if let Some(pair) = early {
        hashes.push(pair);
    } else {
        hashes.extend(hash_files(vec![file]).await?);
    }
    Ok(hashes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_sha256_vectors() {
        let path = std::env::temp_dir().join(format!("ss-digest-{}", Uuid::new_v4()));
        std::fs::write(&path, b"").unwrap();
        assert_eq!(
            hash_file(&path).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            hash_file(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn coalesces_ranges_and_rejects_overlaps() {
        let mut r = Ranges::default();
        for (a, b) in [(10, 20), (30, 40), (20, 30), (50, 60)] {
            assert!(r.add(a, b));
        }
        assert_eq!(r.prefix, 0);
        assert_eq!(r.pending.len(), 2);
        assert!(r.add(0, 10));
        assert_eq!(r.prefix, 40);
        assert!(r.add(40, 50));
        assert_eq!(r.prefix, 60);
        assert!(r.pending.is_empty());
        assert!(!r.add(50, 70));

        let mut r = Ranges::default();
        assert!(r.add(10, 20));
        assert!(!r.add(5, 11));
        assert!(!r.add(19, 27));
        assert!(!r.add(10, 20));
    }

    #[tokio::test]
    async fn digest_follows_contiguous_disk_writes() {
        let id = Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("ss-stream-{id}"));
        let size = MIN_SIZE + 13;
        let job = Pipeline::start(std::iter::once((id, size, &path)), false).unwrap();
        let data: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        job.tracker.record(id, 4096, 4096);
        job.tracker.record(Uuid::new_v4(), 0, 4096);
        assert_eq!(*job.tracker.ready.borrow(), 0);
        job.tracker.record(id, 0, 4096);
        assert_eq!(*job.tracker.ready.borrow(), 8192);
        job.tracker.record(id, 8192, size - 8192);
        let pair = job.finish().await.unwrap();
        assert_eq!(pair, (id, hash_file(&path).unwrap()));
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn excessive_gaps_fall_back_to_full_verification() {
        let id = Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("ss-gap-{id}"));
        std::fs::File::create_new(&path)
            .unwrap()
            .set_len(MIN_SIZE)
            .unwrap();
        let job = Pipeline::start(std::iter::once((id, MIN_SIZE, &path)), true).unwrap();
        for i in 1..=MAX_GAPS + 1 {
            job.tracker.record(id, 2 * i as u64, 1);
        }
        assert!(job.tracker.ranges.lock().unwrap().is_none());
        let actual = hashes(vec![(id, path.clone())], Some(job)).await.unwrap();
        assert_eq!(actual, vec![(id, hash_file(&path).unwrap())]);
        std::fs::remove_file(path).unwrap();
    }
}
