use std::io::{self, IoSlice};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;
use crate::proto::messages::*;

pub struct DataChunk { pub file_id: Uuid, pub offset: u64, pub data: Vec<u8> }

pub async fn write_control<W: AsyncWriteExt + Unpin>(w: &mut W, ty: MsgType, payload: &[u8]) -> io::Result<()> {
    if payload.len() as u32 > MAX_CONTROL_PAYLOAD {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "control payload too large"));
    }
    let mut hdr = [0u8; 7];
    hdr[0] = MAGIC; hdr[1] = PROTO_VER; hdr[2] = ty as u8;
    hdr[3..7].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    w.write_all(&hdr).await?; w.write_all(payload).await?; Ok(())
}

pub async fn read_control<R: AsyncReadExt + Unpin>(r: &mut R) -> io::Result<(MsgType, Vec<u8>)> {
    let mut hdr = [0u8; 7];
    r.read_exact(&mut hdr).await?;
    if hdr[0] != MAGIC { return Err(io::Error::new(io::ErrorKind::InvalidData, "bad magic")); }
    if hdr[1] != PROTO_VER { return Err(io::Error::new(io::ErrorKind::InvalidData, "incompatible version")); }
    let ty = MsgType::try_from(hdr[2]).map_err(|()| io::Error::new(io::ErrorKind::InvalidData, "bad msg type"))?;
    let len = u32::from_be_bytes(hdr[3..7].try_into().unwrap());
    if len > MAX_CONTROL_PAYLOAD { return Err(io::Error::new(io::ErrorKind::InvalidData, "control payload too large")); }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).await?; Ok((ty, buf))
}

pub async fn write_data<W: AsyncWriteExt + Unpin>(w: &mut W, file_id: Uuid, offset: u64, data: &[u8]) -> io::Result<()> {
    if data.len() as u32 > MAX_DATA_PAYLOAD {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "data payload too large"));
    }
    let mut hdr = [0u8; 29];
    hdr[0] = DATA_TAG;
    hdr[1..17].copy_from_slice(file_id.as_bytes());
    hdr[17..25].copy_from_slice(&offset.to_be_bytes());
    hdr[25..29].copy_from_slice(&(data.len() as u32).to_be_bytes());
    // 用 writev 合并 29B 帧头与载荷:TCP 上避免额外的小包/syscall,TLS 上便于进入同一批 record;
    // 循环处理部分写。
    let mut hdr_slice = &hdr[..];
    let mut data_slice = data;
    while !hdr_slice.is_empty() || !data_slice.is_empty() {
        let bufs = [IoSlice::new(hdr_slice), IoSlice::new(data_slice)];
        let n = w.write_vectored(&bufs).await?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "data frame write made no progress"));
        }
        if n < hdr_slice.len() {
            hdr_slice = &hdr_slice[n..];
        } else {
            let payload_n = n - hdr_slice.len();
            hdr_slice = &[];
            data_slice = &data_slice[payload_n..];
        }
    }
    Ok(())
}

/// 只写数据帧的 29 字节头(载荷随后由 zerocopy::send_payload 另发,实现零拷贝)。
pub async fn write_data_header<W: AsyncWriteExt + Unpin>(w: &mut W, file_id: Uuid, offset: u64, len: u32) -> io::Result<()> {
    if len > MAX_DATA_PAYLOAD {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "data payload too large"));
    }
    let mut hdr = [0u8; 29];
    hdr[0] = DATA_TAG;
    hdr[1..17].copy_from_slice(file_id.as_bytes());
    hdr[17..25].copy_from_slice(&offset.to_be_bytes());
    hdr[25..29].copy_from_slice(&len.to_be_bytes());
    w.write_all(&hdr).await
}

pub async fn read_data_header<R: AsyncReadExt + Unpin>(r: &mut R) -> io::Result<(Uuid, u64, usize)> {
    let mut hdr = [0u8; 29];
    r.read_exact(&mut hdr).await?;
    if hdr[0] != DATA_TAG { return Err(io::Error::new(io::ErrorKind::InvalidData, "bad data tag")); }
    let idb: [u8; 16] = hdr[1..17].try_into().unwrap();
    let offset = u64::from_be_bytes(hdr[17..25].try_into().unwrap());
    let len = u32::from_be_bytes(hdr[25..29].try_into().unwrap());
    if len > MAX_DATA_PAYLOAD { return Err(io::Error::new(io::ErrorKind::InvalidData, "data payload too large")); }
    Ok((Uuid::from_bytes(idb), offset, len as usize))
}

pub async fn read_data<R: AsyncReadExt + Unpin>(r: &mut R) -> io::Result<DataChunk> {
    let (file_id, offset, len) = read_data_header(r).await?;
    let mut data = vec![0u8; len];
    r.read_exact(&mut data).await?;
    Ok(DataChunk { file_id, offset, data })
}

/// 读一帧到调用方提供的缓冲,避免每帧分配/清零(接收端热路径)。
/// 返回 (file_id, offset, payload_len),载荷位于 `buf[..payload_len]`。
pub async fn read_data_into<R: AsyncReadExt + Unpin>(r: &mut R, buf: &mut [u8]) -> io::Result<(Uuid, u64, usize)> {
    let (file_id, offset, len) = read_data_header(r).await?;
    if len > buf.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "data payload exceeds buffer"));
    }
    r.read_exact(&mut buf[..len]).await?;
    Ok((file_id, offset, len))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn control_roundtrip() {
        let mut buf = Vec::<u8>::new();
        write_control(&mut buf, MsgType::Manifest, b"hello").await.unwrap();
        let (ty, payload) = read_control(&mut &buf[..]).await.unwrap();
        assert_eq!(ty, MsgType::Manifest); assert_eq!(payload, b"hello");
    }
    #[tokio::test]
    async fn data_roundtrip() {
        let id = Uuid::new_v4();
        let mut buf = Vec::<u8>::new();
        write_data(&mut buf, id, 4096, b"abcd").await.unwrap();
        let c = read_data(&mut &buf[..]).await.unwrap();
        assert_eq!(c.file_id, id); assert_eq!(c.offset, 4096); assert_eq!(c.data, b"abcd");
    }
    struct Trickle(Vec<u8>);
    impl tokio::io::AsyncWrite for Trickle {
        fn poll_write(self: std::pin::Pin<&mut Self>, _cx: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<io::Result<usize>> {
            if buf.is_empty() { return std::task::Poll::Ready(Ok(0)); }
            let n = buf.len().min(3);
            self.get_mut().0.extend_from_slice(&buf[..n]);
            std::task::Poll::Ready(Ok(n))
        }
        fn poll_flush(self: std::pin::Pin<&mut Self>, _cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: std::pin::Pin<&mut Self>, _cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn data_write_handles_partial_vectored_writes() {
        let id = Uuid::new_v4();
        let payload = b"hello vectored world";
        let mut t = Trickle(Vec::new());
        write_data(&mut t, id, 77, payload).await.unwrap();
        let c = read_data(&mut &t.0[..]).await.unwrap();
        assert_eq!((c.file_id, c.offset), (id, 77));
        assert_eq!(c.data, payload);
    }
    #[tokio::test]
    async fn data_into_reuses_buffer() {
        let id = Uuid::new_v4();
        let mut buf = Vec::<u8>::new();
        write_data(&mut buf, id, 12, b"hello").await.unwrap();
        let mut scratch = vec![0u8; 16];
        let (fid, off, len) = read_data_into(&mut &buf[..], &mut scratch).await.unwrap();
        assert_eq!((fid, off, len), (id, 12, 5));
        assert_eq!(&scratch[..len], b"hello");
        assert_eq!(&scratch[len..], &[0u8; 11][..]);
    }
    #[tokio::test]
    async fn data_into_rejects_small_buffer() {
        let id = Uuid::new_v4();
        let mut buf = Vec::<u8>::new();
        write_data(&mut buf, id, 0, b"hello").await.unwrap();
        let mut scratch = vec![0u8; 4];
        let err = read_data_into(&mut &buf[..], &mut scratch).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
    #[tokio::test]
    async fn bad_magic_rejected() {
        let buf = [0x00u8, PROTO_VER, 0x01, 0, 0, 0, 0];
        let err = read_control(&mut &buf[..]).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
    #[tokio::test]
    async fn oversize_payload_rejected() {
        let mut buf = Vec::<u8>::new();
        let big = vec![0u8; (MAX_CONTROL_PAYLOAD + 1) as usize];
        let err = write_control(&mut buf, MsgType::Manifest, &big).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
