import Foundation
import SwiftUI

// @convention(c) 回调不能捕获上下文 → 全局 sink + 顶层 trampoline
private var eventSink: ((String) -> Void)?

private func sendsentEventTrampoline(_ ptr: UnsafePointer<CChar>?) {
    guard let ptr else { return }
    let json = String(cString: ptr)
    eventSink?(json)
}

@MainActor
final class Core: ObservableObject {
    static let shared = Core()

    @Published var peers: [Peer] = []
    @Published var progress: [String: TransferProgress] = [:]
    @Published var history: [HistoryRecord] = []
    @Published private(set) var requests: [TransferRequest] = []
    private var incoming: [String: Peer] = [:]
    private var outgoing: [String: Peer] = [:]
    private var releaseFiles: [String: () -> Void] = [:]
    private var receiveFolders: [String: FolderAccess] = [:]
    private var dismissToast: Task<Void, Never>?
    @Published var identity: Identity?
    @Published var addresses: [MyAddress] = []
    @Published var toast: String?
    @Published var ready = false
    /// 用户手动删除(隐藏)的设备。保留在 peers 里但不出现在列表,
    /// 这样 mDNS 重新广播也不会把它顶回来;重启后清空。
    @Published var hidden: Set<String> = []

    var visiblePeers: [Peer] {
        peers.filter { !hidden.contains($0.device_id) }
    }

    let port: UInt16 = 52225
    let saveDir: URL
    @Published private(set) var chosenPath = UserDefaults.standard.string(forKey: "receiveFolder")

    var folderLabel: String {
        chosenPath.map { URL(fileURLWithPath: $0).lastPathComponent } ?? "SendSent / sendsent（默认）"
    }

    func chooseFolder(_ url: URL?) throws {
        if let url {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            guard url.isFileURL, FileManager.default.isWritableFile(atPath: url.path) else {
                throw FFIError.message("此文件夹不可写，请选择其他位置")
            }
            try rememberFolder(url, key: url.path)
        }
        chosenPath = url?.path
        UserDefaults.standard.set(chosenPath, forKey: "receiveFolder")
        flash(url == nil ? "已恢复默认保存位置" : "已更新文件保存位置")
    }

    // 旧记录仍需使用接收时的文件夹授权。
    private func rememberFolder(_ url: URL, key: String) throws {
        let bookmark = try url.bookmarkData(options: .minimalBookmark, includingResourceValuesForKeys: nil, relativeTo: nil)
        UserDefaults.standard.set(bookmark, forKey: "folderBookmark:" + key)
    }

    func accessFolder(_ path: String?) throws -> FolderAccess {
        guard let path, let data = UserDefaults.standard.data(forKey: "folderBookmark:" + path) else {
            return FolderAccess(url: saveDir, scoped: false)
        }
        var stale = false
        let url = try URL(resolvingBookmarkData: data, options: [.withoutUI], relativeTo: nil, bookmarkDataIsStale: &stale)
        let access = FolderAccess(url: url, scoped: url.startAccessingSecurityScopedResource())
        guard FileManager.default.isReadableFile(atPath: url.path) else {
            throw FFIError.message("无法访问保存位置，请在设置中重新选择文件夹")
        }
        if stale || path != url.path {
            try rememberFolder(url, key: path)
            if path != url.path { try rememberFolder(url, key: url.path) }
        }
        return access
    }

    private init() {
        let fm = FileManager.default
        let docs = fm.urls(for: .documentDirectory, in: .userDomainMask)[0]
        let support = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        saveDir = docs.appendingPathComponent("sendsent", isDirectory: true)
        let dataDir = support.appendingPathComponent("sendsent", isDirectory: true)
        try? fm.createDirectory(at: saveDir, withIntermediateDirectories: true)
        try? fm.createDirectory(at: dataDir, withIntermediateDirectories: true)

        eventSink = { [weak self] json in
            Task { @MainActor in self?.handle(json) }
        }
        let rc = dataDir.path.withCString { d in
            saveDir.path.withCString { s in
                sendsent_ios_init(d, s, port, sendsentEventTrampoline)
            }
        }
        ready = rc == 0
        if rc != 0 { toast = "初始化失败 (\(rc))" }
        if ready { reloadAll() }
    }

    func reloadAll() {
        reloadIdentity(); reloadPeers(); reloadAddresses(); reloadHistory()
    }
    func reloadIdentity() { identity = try? ffiIdentity() }
    func reloadPeers() { peers = (try? ffiPeers()) ?? [] }
    func reloadAddresses() { addresses = (try? ffiAddresses()) ?? [] }
    func reloadHistory() { history = (try? ffiHistory()) ?? [] }

    func handle(_ json: String) {
        guard let data = json.data(using: .utf8),
              let k = try? JSONDecoder().decode(KindOnly.self, from: data) else { return }
        switch k.kind {
        case "peer_found":
            if let e = try? JSONDecoder().decode(PeerFoundEvent.self, from: data) {
                if let i = peers.firstIndex(where: { $0.id == e.peer.id }) {
                    peers[i] = e.peer
                } else { peers.append(e.peer) }
            }
        case "peer_lost":
            if let e = try? JSONDecoder().decode(PeerLostEvent.self, from: data) {
                peers.removeAll { $0.device_id == e.device_id }
            }
        case "Request":
            if let request = try? JSONDecoder().decode(TransferRequest.self, from: data),
               incoming[request.id] == nil {
                incoming[request.id] = request.sender
                requests.append(request)
            }
        case "Progress":
            if var e = try? JSONDecoder().decode(TransferProgress.self, from: data) {
                e.receiving = incoming[e.id] != nil
                let peer = incoming[e.id] ?? outgoing[e.id]
                e.peerID = peer?.id
                e.peerName = peer?.name ?? "未知设备"
                progress[e.session_id] = e
            }
        case "Finished":
            if let e = try? JSONDecoder().decode(TransferFinished.self, from: data) {
                let id = e.session_id
                progress.removeValue(forKey: id)
                requests.removeAll { $0.id == id }
                releaseFiles.removeValue(forKey: id)?()
                receiveFolders.removeValue(forKey: id)
                let sender = incoming.removeValue(forKey: id)
                let recipient = outgoing.removeValue(forKey: id)
                let name = (sender ?? recipient)?.name ?? "未知设备"
                switch e.state {
                case "completed": flash(sender == nil ? "已发送给 \(name)" : "已接收来自 \(name) 的文件")
                case "rejected": flash(sender == nil ? "\(name) 拒绝了传输" : "已拒绝 \(name) 的请求")
                case "cancelled": flash("\(name) · 传输已取消")
                default: flash("\(name) · 传输失败，\(e.error?.message ?? "请检查连接后重试")")
                }
            }
        case "Recorded":
            if let e = try? JSONDecoder().decode(HistoryRecord.self, from: data) {
                history.removeAll { $0.session_id == e.session_id }
                history.insert(e, at: 0)
                if history.count > 200 { history.removeLast() }
            }
        default:
            break
        }
    }

    func flash(_ text: String) {
        dismissToast?.cancel()
        toast = text
        dismissToast = Task {
            try? await Task.sleep(for: .seconds(3))
            if !Task.isCancelled { toast = nil }
        }
    }

    func send(peer: Peer, files: [URL], secure: Bool, verify: Bool, cleanup: @escaping () -> Void = {}) {
        let accessed = files.filter { $0.startAccessingSecurityScopedResource() }
        let release = {
            accessed.forEach { $0.stopAccessingSecurityScopedResource() }
            cleanup()
        }
        do {
            let id = try ffiSend(peerId: peer.id, files: files.map(\.path), secure: secure, verify: verify)
            outgoing[id] = peer
            releaseFiles[id] = release
        } catch {
            release()
            flash("发送失败，\(error.localizedDescription)")
        }
    }

    func respond(id: String, accept: Bool) throws {
        guard requests.first?.id == id else { return }
        var access: FolderAccess?
        if accept, chosenPath != nil {
            do {
                let selected = try accessFolder(chosenPath)
                guard FileManager.default.isWritableFile(atPath: selected.url.path) else {
                    throw FFIError.message("保存位置不可写")
                }
                access = selected
            } catch {
                flash("保存位置不可用，本次将保存到默认文件夹")
            }
        }
        try ffiRespond(sessionId: id, accept: accept, directory: access?.url ?? saveDir)
        receiveFolders[id] = access
        requests.removeFirst()
    }

    func hide(_ peer: Peer) {
        hidden.insert(peer.device_id)
        flash("已删除 \(peer.name)")
    }

    func clearHistory() {
        do { try ffiClearHistory(); history = [] } catch { flash("清空失败") }
    }

    func deleteHistory(_ id: String) {
        do {
            try ffiDeleteHistory(sessionId: id)
            history.removeAll { $0.session_id == id }
        } catch {
            flash("删除失败")
        }
    }

    func rename(_ name: String) {
        do { try ffiSetDisplayName(name); reloadIdentity() }
        catch { flash("改名失败: \(error.localizedDescription)") }
    }

    /// 从后台回到前台:重新广播,让其它设备重新发现本机。
    func reactivate() {
        try? ffiReactivate()
        reloadPeers()
    }

    func setConfig(conns: UInt32, chunkKb: UInt64, splitMb: UInt64, zerocopy: Bool) {
        do { try ffiSetConfig(conns: conns, chunkKb: chunkKb, splitMb: splitMb, zerocopy: zerocopy); flash("已保存") }
        catch { flash("保存失败: \(error.localizedDescription)") }
    }

    // MARK: - 查询

    func history(for peer: Peer) -> [HistoryRecord] {
        history.filter { $0.peer_name == peer.name }
    }
}

/// 一笔接收或一次预览持有一份系统授权，设置变化不打断当前操作。
final class FolderAccess {
    let url: URL
    private let scoped: Bool

    init(url: URL, scoped: Bool) {
        self.url = url
        self.scoped = scoped
    }

    deinit {
        if scoped { url.stopAccessingSecurityScopedResource() }
    }
}
