use crate::discovery::{platform_from_str, Discovery, Peer, PeerEvent, PeerRegistry, Platform};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Mutex, Notify};

const SERVICE_TYPE: &str = "_sendsent._tcp.local.";
/// 无设备时更快地重发查询;已有设备时降低频率,避免无谓流量。
const REBROWSE_EMPTY: Duration = Duration::from_secs(2);
const REBROWSE_ACTIVE: Duration = Duration::from_secs(6);
/// 因探活失败/服务移除而删掉的设备短期保留"墓碑";mdns 缓存重放时需再探活才恢复。
const REMOVED_TTL: Duration = Duration::from_secs(120);
const PROBE_TIMEOUT: Duration = Duration::from_millis(600);

pub struct MdnsDiscovery {
    daemon: Mutex<Option<ServiceDaemon>>,
    registry: Arc<Mutex<PeerRegistry>>,
    tx: mpsc::UnboundedSender<PeerEvent>,
    identity: Mutex<crate::store::Identity>,
    last_fullname: Mutex<Option<String>>,
    port: u16,
    /// 最近被移除的 device_id -> 移除时间,防止 mdns 缓存重放把已下线设备反复加回来。
    removed: Arc<StdMutex<HashMap<String, Instant>>>,
    rescan_requested: Arc<AtomicBool>,
    rescan_notify: Arc<Notify>,
}

impl MdnsDiscovery {
    pub fn new(
        identity: crate::store::Identity,
        port: u16,
        tx: mpsc::UnboundedSender<PeerEvent>,
    ) -> Self {
        Self {
            daemon: Mutex::new(None),
            registry: Arc::new(Mutex::new(PeerRegistry::new())),
            tx,
            identity: Mutex::new(identity),
            last_fullname: Mutex::new(None),
            port,
            removed: Arc::new(StdMutex::new(HashMap::new())),
            rescan_requested: Arc::new(AtomicBool::new(false)),
            rescan_notify: Arc::new(Notify::new()),
        }
    }
}

fn build_info(id: &crate::store::Identity, port: u16) -> Result<ServiceInfo> {
    let host_name = format!("{}.local.", id.name.replace(' ', "-"));
    let ips = local_lan_ipv4s();
    if ips.is_empty() {
        return Err(anyhow!("no usable ipv4"));
    }
    let mut props = HashMap::<String, String>::new();
    props.insert("v".into(), "1".into());
    props.insert("id".into(), id.device_id.clone());
    props.insert("name".into(), id.name.clone());
    props.insert("plat".into(), id.platform.clone());
    props.insert("port".into(), port.to_string());
    props.insert("ip".into(), ips[0].to_string());
    // 广播所有局域网 IPv4;避免默认路由被 VPN(TUN) 接管时只广播到虚拟网卡地址。
    ServiceInfo::new(SERVICE_TYPE, &id.name, &host_name, ips.as_slice(), port, props)
        .map_err(|e| anyhow!("mdns info: {e}"))
}

#[async_trait]
impl Discovery for MdnsDiscovery {
    async fn start(&self) -> Result<()> {
        let daemon = ServiceDaemon::new().map_err(|e| anyhow!("mdns daemon: {e}"))?;
        let id = self.identity.lock().await.clone();
        let info = build_info(&id, self.port)?;
        let fullname = info.get_fullname().to_string();
        daemon.register(info).map_err(|e| anyhow!("mdns register: {e}"))?;
        *self.last_fullname.lock().await = Some(fullname);

        let registry = self.registry.clone();
        let tx = self.tx.clone();
        let our_id = id.device_id.clone();
        let removed = self.removed.clone();
        let daemon_browse = daemon.clone();
        let rescan_requested = self.rescan_requested.clone();
        let rescan_notify = self.rescan_notify.clone();
        tokio::spawn(async move {
            // 周期性重新 browse:mdns-sd 的查询退避是指数增长的(1s/2s/4s/…/1h),
            // 长时间无新设备后,新打开的 Android/iOS 设备可能几分钟都发现不了。
            // 这里每个周期重订阅一次,立即重发 mDNS 查询并重放缓存,保证秒级发现。
            loop {
                let recv = match daemon_browse.browse(SERVICE_TYPE) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::warn!("mdns browse failed: {e}");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                let has_peers = !registry.lock().await.list().is_empty();
                let wait = if has_peers { REBROWSE_ACTIVE } else { REBROWSE_EMPTY };
                let deadline = tokio::time::sleep(wait);
                tokio::pin!(deadline);
                loop {
                    let notified = rescan_notify.notified();
                    tokio::pin!(notified);
                    if rescan_requested.swap(false, Ordering::AcqRel) {
                        break;
                    }
                    tokio::select! {
                        _ = &mut deadline => break,
                        _ = &mut notified => {
                            rescan_requested.store(false, Ordering::Release);
                            break;
                        }
                        ev = recv.recv_async() => {
                            match ev {
                                Ok(ServiceEvent::ServiceResolved(info)) => {
                                    if let Some(ev) = handle_resolved(&registry, &removed, &info, &our_id).await {
                                        let _ = tx.send(ev);
                                    }
                                }
                                Ok(ServiceEvent::ServiceRemoved(instance, _fullname)) => {
                                    if let Some(ev) = handle_removed(&registry, &removed, &instance).await {
                                        let _ = tx.send(ev);
                                    }
                                }
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                    }
                }
            }
        });

        let registry = self.registry.clone();
        let tx = self.tx.clone();
        let removed = self.removed.clone();
        tokio::spawn(async move {
            // mdns-sd 会从自己的缓存里反复重发 ServiceResolved,单看 last_seen 感知不到
            // 设备下线(iOS/Android 用系统 mDNS 能秒感知,桌面不能)。这里主动 TCP 探活:
            // 连不上对端接收端口即视为下线,连续 miss 若干次后移除。
            let mut misses: HashMap<String, u8> = HashMap::new();
            let mut t = tokio::time::interval(Duration::from_secs(10));
            loop {
                t.tick().await;
                // 注意:必须先把列表取出来放变量,释放 mutex 后再进循环。
                // 若写成 `for p in registry.lock().await.list()`,guard 临时量会活到循环结束,
                // 循环体里再 lock 就死锁(任务卡死、永不移除)。
                let peers = registry.lock().await.list();
                for p in peers {
                    let id = p.device_id.clone();
                    if probe_alive(&p.addrs).await {
                        misses.remove(&id);
                        registry.lock().await.touch(&id);
                    } else {
                        let c = misses.entry(id.clone()).or_insert(0);
                        *c += 1;
                        if *c >= 2 {
                            misses.remove(&id);
                            if let Some(ev) = registry.lock().await.remove(&id) {
                                tombstone(&removed, &id);
                                tracing::info!("peer {id} unreachable, removed");
                                let _ = tx.send(ev);
                            }
                        }
                    }
                }
                // 兜底:长时间没被 touch 的也清掉。
                let stale = registry.lock().await.sweep();
                for ev in stale {
                    if let PeerEvent::Lost(ref id) = ev {
                        tombstone(&removed, id);
                    }
                    let _ = tx.send(ev);
                }
            }
        });

        *self.daemon.lock().await = Some(daemon);
        Ok(())
    }

    async fn peers(&self) -> Vec<Peer> { self.registry.lock().await.list() }

    async fn set_display_name(&self, name: &str) -> Result<()> {
        {
            let mut id = self.identity.lock().await;
            id.name = name.to_string();
        }
        let daemon_guard = self.daemon.lock().await;
        let Some(daemon) = daemon_guard.as_ref() else { return Ok(()) };
        if let Some(old) = self.last_fullname.lock().await.take() {
            let _ = daemon.unregister(&old);
        }
        let id = self.identity.lock().await.clone();
        let info = build_info(&id, self.port)?;
        let fullname = info.get_fullname().to_string();
        daemon.register(info).map_err(|e| anyhow!("mdns register: {e}"))?;
        *self.last_fullname.lock().await = Some(fullname);
        Ok(())
    }

    async fn rescan(&self) -> Result<()> {
        self.rescan_requested.store(true, Ordering::Release);
        self.rescan_notify.notify_one();
        Ok(())
    }

    async fn add_manual_peer(&self, addr: std::net::SocketAddr) -> Result<()> {
        let id = format!("manual-{}", uuid::Uuid::new_v4());
        let p = Peer {
            device_id: id, name: format!("{}:{}", addr.ip(), addr.port()),
            platform: Platform::Unknown, proto_version: 1,
            addrs: vec![addr], port: addr.port(), last_seen_ms: 0,
        };
        if let Some(ev) = self.registry.lock().await.upsert(p) {
            let _ = self.tx.send(ev);
        }
        Ok(())
    }
}

fn tombstone(removed: &StdMutex<HashMap<String, Instant>>, id: &str) {
    let mut map = removed.lock().unwrap_or_else(|e| e.into_inner());
    map.insert(id.to_string(), Instant::now());
    if map.len() > 64 {
        map.retain(|_, t| t.elapsed() <= REMOVED_TTL);
    }
}

fn clear_tombstone(removed: &StdMutex<HashMap<String, Instant>>, id: &str) {
    removed.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
}

fn is_tombstoned(removed: &StdMutex<HashMap<String, Instant>>, id: &str) -> bool {
    let mut map = removed.lock().unwrap_or_else(|e| e.into_inner());
    match map.get(id) {
        Some(t) if t.elapsed() <= REMOVED_TTL => true,
        Some(_) => {
            map.remove(id);
            false
        }
        None => false,
    }
}

async fn handle_resolved(
    reg: &Arc<Mutex<PeerRegistry>>,
    removed: &Arc<StdMutex<HashMap<String, Instant>>>,
    info: &ResolvedService,
    our_id: &str,
) -> Option<PeerEvent> {
    let device_id = info.get_property_val_str("id")?.to_string();
    if device_id.is_empty() || device_id == our_id { return None; }
    let name = info.get_property_val_str("name").unwrap_or("?").to_string();
    let platform = platform_from_str(info.get_property_val_str("plat").unwrap_or(""));
    let port: u16 = info.get_property_val_str("port")
        .and_then(|s| s.parse().ok()).unwrap_or(52225);
    let proto_version: u16 = info.get_property_val_str("v")
        .and_then(|s| s.parse().ok()).unwrap_or(1);
    // IPv4 排前,过滤无法直接连接的 IPv6 link-local(缺少 scope id)。
    let mut addrs: Vec<SocketAddr> = info.get_addresses().iter()
        .filter_map(|ip| {
            let ip = ip.to_ip_addr();
            if matches!(ip, IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80) {
                return None;
            }
            Some(SocketAddr::new(ip, port))
        })
        .collect();
    addrs.sort_by_key(|a| !a.is_ipv4());

    if is_tombstoned(removed, &device_id) {
        // 可能只是 mdns 缓存重放,确认端口真的能连上才恢复。
        if !probe_alive(&addrs).await {
            return None;
        }
        clear_tombstone(removed, &device_id);
    }

    let peer = Peer { device_id, name, platform, proto_version, addrs, port, last_seen_ms: 0 };
    let ev = reg.lock().await.upsert(peer);
    if let Some(PeerEvent::Found(ref p)) = ev {
        tracing::info!("peer found: {} ({}) at {:?}", p.name, p.device_id, p.addrs);
    }
    ev
}

async fn handle_removed(
    reg: &Arc<Mutex<PeerRegistry>>,
    removed: &Arc<StdMutex<HashMap<String, Instant>>>,
    instance: &str,
) -> Option<PeerEvent> {
    let mut r = reg.lock().await;
    // mDNS 实例名 = 设备显示名(与 TXT `name` 一致)。之前用 fullname 首段和
    // `name.replace(' ','-')` 比对,空格/转义对不上,导致下线设备删不掉。
    let hit = r.list().into_iter()
        .find(|p| p.name == instance || p.name.replace(' ', "-") == instance);
    if let Some(p) = hit {
        tombstone(removed, &p.device_id);
        r.remove(&p.device_id)
    } else { None }
}

/// 主动探活:能否 TCP 连上对端任一地址(其接收监听端口)。用于感知设备下线。
/// IPv4 优先,跳过未带 scope 的 IPv6 link-local,避免串行超时拖慢探测。
async fn probe_alive(addrs: &[SocketAddr]) -> bool {
    let mut ordered: Vec<SocketAddr> = addrs.iter().copied()
        .filter(|a| !matches!(a.ip(), IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80))
        .collect();
    ordered.sort_by_key(|a| !a.is_ipv4());
    for a in ordered {
        if tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(a))
            .await
            .is_ok_and(|r| r.is_ok())
        {
            return true;
        }
    }
    false
}

/// 本机可用于局域网互通的 IPv4 列表。排除 loopback/link-local 与常见虚拟网卡
/// (VPN utun、Docker/VM bridge 等),避免 VPN TUN 模式默认路由把对端引到错误地址。
fn local_lan_ipv4s() -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    if let Ok(ifaces) = get_if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() { continue; }
            let get_if_addrs::IfAddr::V4(v4) = iface.addr else { continue };
            let ip = v4.ip;
            if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() { continue; }
            if is_virtual_iface(&iface.name) { continue; }
            out.push(IpAddr::V4(ip));
        }
    }
    out.sort_by_key(|ip| match ip {
        IpAddr::V4(v4) => !v4.is_private(),
        IpAddr::V6(_) => true,
    });
    out.dedup();
    if out.is_empty()
        && let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0")
        && s.connect("8.8.8.8:80").is_ok()
        && let Ok(addr) = s.local_addr()
    {
        out.push(addr.ip());
    }
    out
}

fn is_virtual_iface(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["utun", "tun", "tap", "awdl", "llw", "anpi", "bridge", "vmenet", "vmnet", "docker", "vethernet"]
        .iter()
        .any(|p| n.starts_with(p))
}
