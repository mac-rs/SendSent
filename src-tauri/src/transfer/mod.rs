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
use std::io::Read;
use std::path::Path;

/// 流式计算文件 SHA-256;供 verify 模式在阻塞线程池中调用。
/// 用 misc::open_source 以兼容 Android SAF fd 直读。
pub fn hash_file(path: &Path) -> Result<String> {
    let mut file = crate::misc::open_source(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
