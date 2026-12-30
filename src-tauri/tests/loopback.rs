use sendsent_lib::events::{FinishedState, TransferEvent};
use sendsent_lib::proto::frame::{read_control, read_data, write_control, write_data};
use sendsent_lib::proto::messages::*;
use sendsent_lib::store::Identity;
use sendsent_lib::transfer::atomic::AtomicWriter;
use sendsent_lib::transfer::manager::DataStream;
use sendsent_lib::transfer::receiver::{run_receiver, Decision};
use sendsent_lib::transfer::sender::run_sender;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

fn identity(name: &str) -> Identity {
    Identity { device_id: Uuid::new_v4().to_string(), name: name.into(), platform: "macos".into() }
}

type TlsCfg = sendsent_lib::transfer::tls::TlsConfig;

fn dummy_tls_config() -> TlsCfg {
    let tmp = std::env::temp_dir().join(format!("ss-dummy-tls-{}", Uuid::new_v4()));
    let cfg = sendsent_lib::transfer::tls::load_or_generate_tls_config(&tmp).unwrap();
    let _ = fs::remove_dir_all(&tmp);
    cfg
}

async fn run_test_server(listener: TcpListener, our: Identity, events: mpsc::UnboundedSender<TransferEvent>, save_dir: PathBuf, tls_cfg: TlsCfg) {
    sendsent_lib::transfer::sock::tune_listener(&listener);
    let mut channels: HashMap<Uuid, (mpsc::Sender<DataStream>, bool)> = HashMap::new();
    loop {
        let (mut stream, _) = match listener.accept().await { Ok(s) => s, Err(_) => break };
        sendsent_lib::transfer::sock::tune_socket(&stream);
        let (ty, buf) = match read_control(&mut stream).await { Ok(x) => x, Err(_) => continue };
        match ty {
            MsgType::Hello => {
                let hello: Hello = match postcard::from_bytes(&buf) { Ok(h) => h, Err(_) => continue };
                let sid = hello.session_id;
                let is_secure = hello.secure;
                let (dtx, drx) = oneshot::channel::<Decision>();
                let (xtx, xrx) = mpsc::channel::<DataStream>(16);
                channels.insert(sid, (xtx, is_secure));
                let _ = dtx.send(Decision { accept: true, save_dir: save_dir.clone(), pin: None });
                let ev = events.clone();
                let our = our.clone();
                let tls = tls_cfg.clone();
                tokio::spawn(async move {
                    let _ = run_receiver(stream, hello, ev, drx, xrx, our, tls).await;
                });
            }
            MsgType::DataOpen => {
                let d: DataOpen = match postcard::from_bytes(&buf) { Ok(d) => d, Err(_) => continue };
                if let Some((xtx, is_secure)) = channels.get(&d.session_id).cloned() {
                    let tls = tls_cfg.clone();
                    tokio::spawn(async move {
                        let ds = if is_secure {
                            let acceptor = tokio_rustls::TlsAcceptor::from(tls);
                            let buf = sendsent_lib::transfer::TLS_STREAM_BUF;
                            let s = acceptor
                                .accept(tokio::io::BufStream::with_capacity(buf, buf, stream)).await
                                .expect("data TLS accept");
                            DataStream::Tls(Box::new(s))
                        } else {
                            DataStream::Plain(stream)
                        };
                        let _ = xtx.send(ds).await;
                    });
                }
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn end_to_end_send_folder() {
    let dir = std::env::temp_dir().join(format!("ss-loop-{}", Uuid::new_v4()));
    let save = dir.join("save");
    let src = dir.join("src");
    let sub = src.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let big: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect(); // > 256KiB chunk
    std::fs::write(src.join("a.txt"), &big).unwrap();
    std::fs::write(sub.join("b.txt"), b"hello b").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let our_recv = identity("recv");
    let tls_cfg_fake = dummy_tls_config();
    let save_clone = save.clone();
    tokio::spawn(run_test_server(listener, our_recv, ev_tx.clone(), save_clone, tls_cfg_fake));

    let session_id = Uuid::new_v4();
    let our_send = identity("send");
    let files = vec![src.to_string_lossy().into_owned()];
    let sender = tokio::spawn(run_sender(session_id, vec![addr], files, our_send, "peer".to_string(), sendsent_lib::discovery::Platform::Macos, ev_tx.clone(), sendsent_lib::store::TransferConfig::defaults(), false, true));

    let mut completed = false;
    let drain = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(ev) = ev_rx.recv().await {
            if let TransferEvent::Finished { state: FinishedState::Completed, .. } = ev {
                completed = true;
                break;
            }
        }
    }).await;
    assert!(drain.is_ok(), "timed out waiting for Completed event");
    assert!(completed, "expected a Completed finished event");

    let _ = sender.await;

    assert_eq!(std::fs::read(save.join("src").join("a.txt")).unwrap(), big);
    assert_eq!(std::fs::read(save.join("src").join("sub").join("b.txt")).unwrap(), b"hello b");
    assert!(!save.join(".sendsent-tmp").exists(), "temp dir should be cleaned");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_handshake_roundtrip() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let conn = tokio::spawn(async move { TcpStream::connect(addr).await.unwrap() });
    let (mut server, _) = listener.accept().await.unwrap();
    let mut client = conn.await.unwrap();

    let hello = Hello { device_id: "A".into(), name: "a".into(), platform: Platform::Macos,
        session_id: Uuid::new_v4(), proto_ver: PROTO_VER, secure: false, verify: false };
    write_control(&mut client, MsgType::Hello, &postcard::to_stdvec(&hello).unwrap()).await.unwrap();
    let (ty, buf) = read_control(&mut server).await.unwrap();
    assert_eq!(ty, MsgType::Hello);
    let back: Hello = postcard::from_bytes(&buf).unwrap();
    assert_eq!(back.device_id, "A");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn data_frame_reassembly() {
    use std::io::{Seek, SeekFrom, Write};
    use tokio::io::AsyncWriteExt;
    let dir = std::env::temp_dir().join(format!("ss-loop2-{}", Uuid::new_v4()));
    let save = dir.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let conn = tokio::spawn(async move { TcpStream::connect(addr).await.unwrap() });
    let (mut server, _) = listener.accept().await.unwrap();
    let mut client = conn.await.unwrap();

    let id = Uuid::new_v4();
    write_data(&mut client, id, 0, b"hello ").await.unwrap();
    write_data(&mut client, id, 6, b"world").await.unwrap();
    client.shutdown().await.unwrap();

    let writer = AtomicWriter::new(&save, "s1").unwrap();
    let pp = writer.part_path("x.txt");
    std::fs::write(&pp, vec![0u8; 11]).unwrap();
    while let Ok(c) = read_data(&mut server).await {
        let mut f = std::fs::OpenOptions::new().write(true).open(&pp).unwrap();
        f.seek(SeekFrom::Start(c.offset)).unwrap();
        f.write_all(&c.data).unwrap();
    }
    let dest = writer.finalize("x.txt").unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello world");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v2_big_file_throughput() {
    let dir = std::env::temp_dir().join(format!("ss-bench-{}", Uuid::new_v4()));
    let save = dir.join("save");
    let src = dir.join("src.bin");
    let size: usize = 10 * 1024 * 1024; // 10 MiB, > split_threshold → exercises multi-conn split
    let big = vec![0u8; size];
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&src, &big).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let our_recv = identity("recv");
    let tls_cfg_fake = dummy_tls_config();
    let save_clone = save.clone();
    tokio::spawn(run_test_server(listener, our_recv, ev_tx.clone(), save_clone, tls_cfg_fake));

    let cfg = sendsent_lib::store::TransferConfig::defaults();
    let our_send = identity("send");
    let sid = Uuid::new_v4();
    let files = vec![src.to_string_lossy().into_owned()];
    let sender = tokio::spawn(async move {
        run_sender(sid, vec![addr], files, our_send, "peer".to_string(), sendsent_lib::discovery::Platform::Macos, ev_tx.clone(), cfg, false, false).await
    });

    let mut completed = false;
    let drain = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(ev) = ev_rx.recv().await {
            if let TransferEvent::Finished { state: FinishedState::Completed, .. } = ev { completed = true; break; }
        }
    }).await;
    assert!(drain.is_ok(), "timed out");
    assert!(completed, "expected Completed");
    let _ = sender.await;

    let got = std::fs::read(save.join("src.bin")).unwrap();
    assert_eq!(got.len(), size, "size mismatch");
    assert_eq!(got, big, "content mismatch");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v4_pipelined_small_chunks() {
    let dir = std::env::temp_dir().join(format!("ss-v4-{}", Uuid::new_v4()));
    let save = dir.join("save");
    let src = dir.join("src.bin");
    let size: usize = 2 * 1024 * 1024;
    let data: Vec<u8> = (0..size as u32).map(|i| ((i * 7) % 251) as u8).collect();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&src, &data).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let our_recv = identity("recv");
    let save_clone = save.clone();
    tokio::spawn(run_test_server(listener, our_recv, ev_tx.clone(), save_clone, dummy_tls_config()));

    // 64 KiB chunk + 4 conns:每个 segment 多块,覆盖发送/接收双缓冲流水线。
    let cfg = sendsent_lib::store::TransferConfig { conns: 4, chunk_size: 64 * 1024, split_threshold: 4 * 1024 * 1024, zerocopy: false };
    let our_send = identity("send");
    let sid = Uuid::new_v4();
    let files = vec![src.to_string_lossy().into_owned()];
    let sender = tokio::spawn(async move {
        run_sender(sid, vec![addr], files, our_send, "peer".to_string(), sendsent_lib::discovery::Platform::Macos, ev_tx.clone(), cfg, false, true).await
    });

    let mut completed = false;
    let drain = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(ev) = ev_rx.recv().await {
            if let TransferEvent::Finished { state: FinishedState::Completed, .. } = ev { completed = true; break; }
        }
    }).await;
    assert!(drain.is_ok(), "timed out");
    assert!(completed, "expected Completed");
    let _ = sender.await;

    assert_eq!(std::fs::read(save.join("src.bin")).unwrap(), data);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v5_zerocopy_dynamic_queue() {
    let dir = std::env::temp_dir().join(format!("ss-v5-{}", Uuid::new_v4()));
    let save = dir.join("save");
    let src = dir.join("src.bin");
    let size: usize = 4 * 1024 * 1024;
    let data: Vec<u8> = (0..size as u32).map(|i| ((i * 13) % 251) as u8).collect();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&src, &data).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let our_recv = identity("recv");
    let save_clone = save.clone();
    tokio::spawn(run_test_server(listener, our_recv, ev_tx.clone(), save_clone, dummy_tls_config()));

    // 零拷贝路径 + 动态队列 + 每 segment 多块。
    let cfg = sendsent_lib::store::TransferConfig { conns: 4, chunk_size: 64 * 1024, split_threshold: 2 * 1024 * 1024, zerocopy: true };
    let our_send = identity("send");
    let sid = Uuid::new_v4();
    let files = vec![src.to_string_lossy().into_owned()];
    let sender = tokio::spawn(async move {
        run_sender(sid, vec![addr], files, our_send, "peer".to_string(), sendsent_lib::discovery::Platform::Macos, ev_tx.clone(), cfg, false, true).await
    });

    let mut completed = false;
    let drain = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(ev) = ev_rx.recv().await {
            if let TransferEvent::Finished { state: FinishedState::Completed, .. } = ev { completed = true; break; }
        }
    }).await;
    assert!(drain.is_ok(), "timed out");
    assert!(completed, "expected Completed");
    let _ = sender.await;

    assert_eq!(std::fs::read(save.join("src.bin")).unwrap(), data);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v6_many_small_files() {
    let dir = std::env::temp_dir().join(format!("ss-v6-{}", Uuid::new_v4()));
    let save = dir.join("save");
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    let mut expected = Vec::new();
    for i in 0..80usize {
        let size = if i == 0 { 0 } else { (i * 137) % 1024 + 1 };
        let data: Vec<u8> = (0..size).map(|j| ((i + j) % 251) as u8).collect();
        let rel = if i % 5 == 0 {
            let sub = format!("sub{}", i % 3);
            std::fs::create_dir_all(src.join(&sub)).unwrap();
            format!("{sub}/f{i:03}.bin")
        } else {
            format!("f{i:03}.bin")
        };
        std::fs::write(src.join(&rel), &data).unwrap();
        expected.push((rel, data));
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let our_recv = identity("recv");
    let save_clone = save.clone();
    tokio::spawn(run_test_server(listener, our_recv, ev_tx.clone(), save_clone, dummy_tls_config()));

    let cfg = sendsent_lib::store::TransferConfig::defaults();
    let our_send = identity("send");
    let sid = Uuid::new_v4();
    let files = vec![src.to_string_lossy().into_owned()];
    let sender = tokio::spawn(async move {
        run_sender(sid, vec![addr], files, our_send, "peer".to_string(), sendsent_lib::discovery::Platform::Macos, ev_tx.clone(), cfg, false, true).await
    });

    let mut completed = false;
    let drain = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(ev) = ev_rx.recv().await {
            if let TransferEvent::Finished { state: FinishedState::Completed, .. } = ev { completed = true; break; }
        }
    }).await;
    assert!(drain.is_ok(), "timed out");
    assert!(completed, "expected Completed");
    let _ = sender.await;

    for (rel, data) in expected {
        assert_eq!(std::fs::read(save.join("src").join(&rel)).unwrap(), data, "mismatch {rel}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v7_large_chunk_4mib() {
    let dir = std::env::temp_dir().join(format!("ss-v7-{}", Uuid::new_v4()));
    let save = dir.join("save");
    let src = dir.join("src.bin");
    let size: usize = 16 * 1024 * 1024;
    let data: Vec<u8> = (0..size as u32).map(|i| ((i * 31) % 251) as u8).collect();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&src, &data).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let our_recv = identity("recv");
    let save_clone = save.clone();
    tokio::spawn(run_test_server(listener, our_recv, ev_tx.clone(), save_clone, dummy_tls_config()));

    // conns=1 让整文件作为一个 16 MiB segment,chunk=4 MiB 强制发送 4 个 4 MiB 大帧。
    let cfg = sendsent_lib::store::TransferConfig {
        conns: 1, chunk_size: 4 * 1024 * 1024, split_threshold: 8 * 1024 * 1024, zerocopy: false,
    };
    let our_send = identity("send");
    let sid = Uuid::new_v4();
    let files = vec![src.to_string_lossy().into_owned()];
    let sender = tokio::spawn(async move {
        run_sender(sid, vec![addr], files, our_send, "peer".to_string(), sendsent_lib::discovery::Platform::Macos, ev_tx.clone(), cfg, false, true).await
    });

    let mut completed = false;
    let drain = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(ev) = ev_rx.recv().await {
            if let TransferEvent::Finished { state: FinishedState::Completed, .. } = ev { completed = true; break; }
        }
    }).await;
    assert!(drain.is_ok(), "timed out");
    assert!(completed, "expected Completed");
    let _ = sender.await;

    assert_eq!(std::fs::read(save.join("src.bin")).unwrap(), data);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn v3_secure_transfer() {
    let dir = std::env::temp_dir().join(format!("ss-v3-{}", Uuid::new_v4()));
    let save = dir.join("save");
    let src = dir.join("src.bin");
    let size: usize = 2 * 1024 * 1024;
    let data = vec![0xEEu8; size];
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&src, &data).unwrap();

    let server_tls = dummy_tls_config();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<TransferEvent>();
    let our_recv = identity("recv");
    let save_clone = save.clone();
    let tls_clone = server_tls.clone();
    tokio::spawn(run_test_server(listener, our_recv, ev_tx.clone(), save_clone, tls_clone));

    let cfg = sendsent_lib::store::TransferConfig::defaults();
    let our_send = identity("send");
    let sid = Uuid::new_v4();
    let files = vec![src.to_string_lossy().into_owned()];
    let sender = tokio::spawn(async move {
        run_sender(sid, vec![addr], files, our_send, "peer".to_string(), sendsent_lib::discovery::Platform::Macos, ev_tx.clone(), cfg, true, true).await
    });

    let mut completed = false;
    let drain = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while let Some(ev) = ev_rx.recv().await {
            if let TransferEvent::Finished { state: FinishedState::Completed, .. } = ev { completed = true; break; }
        }
    }).await;
    assert!(drain.is_ok(), "timed out");
    assert!(completed, "expected Completed");
    let _ = sender.await;

    let got = std::fs::read(save.join("src.bin")).unwrap();
    assert_eq!(got, data);
    let _ = std::fs::remove_dir_all(&dir);
}


/// cargo test --release --no-default-features --test loopback transfer_benchmark -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "local TCP and filesystem throughput benchmark"]
async fn transfer_benchmark() {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};

    let root = std::env::temp_dir().join(format!("ss-perf-{}", Uuid::new_v4()));
    let src = root.join("src");
    let save = root.join("save");
    fs::create_dir_all(&src).unwrap();
    let cfg = sendsent_lib::store::load_or_create_transfer_config(&root);
    let tls = dummy_tls_config();
    let block: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
    let mut check = vec![0; block.len()];
    for (label, count, size, secure, verify) in [
        ("plain", 1, 128 * block.len(), false, false),
        ("tls", 1, 128 * block.len(), true, false),
        ("verify", 1, 128 * block.len(), false, true),
        ("tls-verify", 1, 128 * block.len() + 157, true, true),
        ("unaligned", 1, 128 * block.len() + 65563, false, false),
        ("medium", 512, 128 * 1024, false, false),
        ("small", 1000, 4096, false, false),
        ("small-verify", 1000, 4096, false, true),
    ] {
        let mut times = Vec::new();
        for i in 0..count {
            let mut f = fs::File::create(src.join(i.to_string())).unwrap();
            for n in (0..size).step_by(block.len()) {
                f.write_all(&block[..(size - n).min(block.len())]).unwrap();
            }
        }
        for _ in 0..5 {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (tx, mut rx) = mpsc::unbounded_channel();
            let server = tokio::spawn(run_test_server(listener, identity("recv"), tx.clone(), save.clone(), tls.clone()));
            let start = Instant::now();
            tokio::time::timeout(Duration::from_secs(60), async {
                run_sender(Uuid::new_v4(), vec![addr], vec![src.to_string_lossy().into_owned()],
                    identity("send"), "peer".into(), sendsent_lib::discovery::Platform::Macos,
                    tx, cfg.clone(), secure, verify).await.unwrap();
                let mut finished = 0;
                while finished < 2 {
                    if let TransferEvent::Finished { state, error, .. } = rx.recv().await.unwrap() {
                        assert_eq!(state, FinishedState::Completed, "{error:?}");
                        finished += 1;
                    }
                }
            }).await.expect("transfer timed out");
            times.push(start.elapsed());
            server.abort();
            for i in 0..count {
                let mut f = fs::File::open(save.join("src").join(i.to_string())).unwrap();
                assert_eq!(f.metadata().unwrap().len(), size as u64);
                for n in (0..size).step_by(block.len()) {
                    let len = (size - n).min(block.len());
                    f.read_exact(&mut check[..len]).unwrap();
                    assert_eq!(check[..len], block[..len]);
                }
            }
            fs::remove_dir_all(&save).unwrap();
        }
        times.sort();
        let secs = times[times.len() / 2].as_secs_f64();
        eprintln!("{label}: {:.1} ms, {:.1} MiB/s, {times:.1?}", secs * 1000.0, (count * size) as f64 / 1048576.0 / secs);
        fs::remove_dir_all(&src).unwrap();
        fs::create_dir(&src).unwrap();
    }
    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn verified_tls_batches_merge_without_overwriting() {
    let dir = std::env::temp_dir().join(format!("ss-merge-{}", Uuid::new_v4()));
    let src = dir.join("src");
    let save = dir.join("save");
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::create_dir_all(src.join("a")).unwrap();
    fs::create_dir_all(save.join("src")).unwrap();
    fs::write(save.join("src/a_b"), b"old").unwrap();
    fs::write(src.join("a/b"), b"nested").unwrap();
    fs::write(src.join("a_b"), b"flat").unwrap();
    let large = vec![42u8; 5 * 1024 * 1024 + 7];
    fs::write(src.join("big"), &large).unwrap();
    for i in 0..100 {
        fs::write(src.join(i.to_string()), vec![i as u8; i * 161]).unwrap();
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let server = tokio::spawn(run_test_server(listener, identity("recv"), tx.clone(), save.clone(), dummy_tls_config()));
    let mut cfg = sendsent_lib::store::TransferConfig::defaults();
    cfg.conns = 3;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        run_sender(Uuid::new_v4(), vec![addr], vec![src.to_string_lossy().into_owned()],
            identity("send"), "peer".into(), sendsent_lib::discovery::Platform::Macos,
            tx, cfg, true, true).await.unwrap();
        let mut completed = 0;
        while completed < 2 {
            if let TransferEvent::Finished { state, error, .. } = rx.recv().await.unwrap() {
                assert_eq!(state, FinishedState::Completed, "{error:?}");
                completed += 1;
            }
        }
    }).await.unwrap();
    server.abort();
    assert!(save.join("src/empty").is_dir());
    assert_eq!(fs::read(save.join("src/a_b")).unwrap(), b"old");
    assert_eq!(fs::read(save.join("src/a_b (1)")).unwrap(), b"flat");
    assert_eq!(fs::read(save.join("src/a/b")).unwrap(), b"nested");
    assert_eq!(fs::read(save.join("src/big")).unwrap(), large);
    for i in 0..100 {
        assert_eq!(fs::read(save.join("src").join(i.to_string())).unwrap(), vec![i as u8; i * 161]);
    }
    assert!(!save.join(".sendsent-tmp").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_digest_rejects_unpublished_directory() {
    use tokio::io::AsyncWriteExt;

    let dir = std::env::temp_dir().join(format!("ss-bad-hash-{}", Uuid::new_v4()));
    let src = dir.join("src");
    let save = dir.join("save");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("test"), b"ok").unwrap();
    let session_id = Uuid::new_v4();
    let (manifest, files) = sendsent_lib::transfer::sender::build_manifest(
        session_id, &[src.to_string_lossy().into_owned()]).unwrap();
    let file_id = *files.keys().next().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let server = tokio::spawn(run_test_server(listener, identity("recv"), tx, save.clone(), dummy_tls_config()));
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut ctrl = TcpStream::connect(addr).await.unwrap();
        let hello = Hello { device_id: "send".into(), name: "send".into(), platform: Platform::Macos,
            session_id, proto_ver: PROTO_VER, secure: false, verify: true };
        write_control(&mut ctrl, MsgType::Hello, &postcard::to_stdvec(&hello).unwrap()).await.unwrap();
        assert_eq!(read_control(&mut ctrl).await.unwrap().0, MsgType::HelloAck);
        write_control(&mut ctrl, MsgType::Manifest, &postcard::to_stdvec(&manifest).unwrap()).await.unwrap();
        assert_eq!(read_control(&mut ctrl).await.unwrap().0, MsgType::Accept);
        let mut data = TcpStream::connect(addr).await.unwrap();
        write_control(&mut data, MsgType::DataOpen, &postcard::to_stdvec(&DataOpen { session_id }).unwrap()).await.unwrap();
        write_data(&mut data, file_id, 0, b"ok").await.unwrap();
        data.shutdown().await.unwrap();
        let verify = VerifyInfo { hashes: vec![(file_id, "incorrect".into())] };
        write_control(&mut ctrl, MsgType::VerifyInfo, &postcard::to_stdvec(&verify).unwrap()).await.unwrap();
        assert_eq!(read_control(&mut ctrl).await.unwrap().0, MsgType::Error);
        loop {
            if let TransferEvent::Finished { state, .. } = rx.recv().await.unwrap() {
                assert_eq!(state, FinishedState::Failed);
                break;
            }
        }
    }).await.unwrap();
    server.abort();
    assert!(!save.join("src").exists());
    assert!(!save.join(".sendsent-tmp").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn disconnected_sender_withdraws_pending_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
    let (server, _) = listener.accept().await.unwrap();
    let id = Uuid::new_v4();
    let hello = Hello {
        device_id: "a".into(), name: "test".into(), platform: Platform::Android,
        session_id: id, proto_ver: PROTO_VER, secure: false, verify: false,
    };
    let (events, mut rx) = mpsc::unbounded_channel();
    let (_decision, drx) = oneshot::channel();
    let (_streams, streams) = mpsc::channel(1);
    let task = tokio::spawn(run_receiver(server, hello, events, drx, streams, identity("b"), dummy_tls_config()));
    assert_eq!(read_control(&mut client).await.unwrap().0, MsgType::HelloAck);
    let manifest = Manifest { session_id: id, files: vec![], total_count: 0, total_size: 0 };
    write_control(&mut client, MsgType::Manifest, &postcard::to_stdvec(&manifest).unwrap()).await.unwrap();
    assert!(matches!(rx.recv().await, Some(TransferEvent::Request { .. })));
    drop(client);
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await.unwrap();
    assert!(matches!(event, Some(TransferEvent::Finished {
        session_id, state: FinishedState::Cancelled, ..
    }) if session_id == id));
    task.await.unwrap().unwrap();
}
