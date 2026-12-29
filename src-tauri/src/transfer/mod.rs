pub mod meter;
pub mod atomic;
pub mod sender;
pub mod receiver;
pub mod manager;
pub mod zerocopy;
pub mod sock;
pub mod tls;

/// TLS 数据连接的读写缓冲容量:rustls 内部按 4 KiB 读取,且每条 record 只有 16 KiB,
/// 在底层 socket 外包一层 BufStream 可把系统调用次数降低 1~2 个数量级。
pub const TLS_STREAM_BUF: usize = 256 * 1024;

use anyhow::Result;
use sha2::Digest;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// 流式计算文件 SHA-256;供 verify 模式在阻塞线程池中调用。
/// 用 misc::open_source 以兼容 Android SAF fd 直读。
pub fn hash_file(path: &Path) -> Result<String> {
    hash_with_buffer(path, &mut vec![0; 256 * 1024])
}

fn hash_with_buffer(path: &Path, buf: &mut [u8]) -> Result<String> {
    let file = crate::misc::open_source(path)?;
    let mut hasher = sha2::Sha256::new();
    // Android SAF 的 dup 句柄共享文件位置,每次校验都从显式偏移 0 开始。
    let mut offset = 0;
    loop {
        let n = crate::misc::read_at(&file, buf, offset)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
        offset += n as u64;
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 限制并行校验的线程数、文件描述符和内存,每个任务跨文件复用缓冲。
async fn hash_files(files: Vec<(Uuid, PathBuf)>) -> Result<Vec<(Uuid, String)>> {
    let count = files.len();
    let workers = std::thread::available_parallelism().map_or(4, usize::from).min(4).min(count);
    let mut tasks = tokio::task::JoinSet::new();
    let queue = std::sync::Arc::new(std::sync::Mutex::new(files));
    for _ in 0..workers {
        let queue = queue.clone();
        tasks.spawn_blocking(move || -> Result<Vec<(Uuid, String)>> {
            let mut buf = vec![0; 256 * 1024];
            let mut hashes = Vec::new();
            loop {
                let item = queue.lock().unwrap().pop();
                let Some((id, path)) = item else { break; };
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
