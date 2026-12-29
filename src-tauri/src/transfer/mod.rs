pub mod meter;
pub mod atomic;
pub mod sender;
pub mod receiver;
pub mod manager;
pub mod zerocopy;
pub mod sock;
pub mod tls;
mod verify;

const SMALL_FILE: u64 = 16 * 1024;
const SMALL_BATCH: usize = 16;

/// TLS 数据连接的读写缓冲容量:rustls 内部按 4 KiB 读取,且每条 record 只有 16 KiB,
/// 在底层 socket 外包一层 BufStream 可把系统调用次数降低 1~2 个数量级。
pub const TLS_STREAM_BUF: usize = 256 * 1024;

pub use verify::hash_file;
