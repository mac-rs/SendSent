import Foundation

struct Identity: Codable, Identifiable {
    let device_id: String
    let name: String
    let platform: String
    var id: String { device_id }
}

struct Peer: Codable, Identifiable, Hashable {
    let device_id: String
    let name: String
    let platform: String
    let proto_version: UInt16
    let addrs: [String]
    let port: UInt16
    var id: String { device_id }
}

struct MyAddress: Codable, Identifiable {
    let interface: String
    let ip: String
    var id: String { "\(interface)-\(ip)" }
}

struct TransferConfig: Codable {
    let conns: UInt32
    let chunk_size: UInt64
    let split_threshold: UInt64
    let zerocopy: Bool?
}

// 事件载荷(对齐 Rust serde;内部 tag = kind)
struct KindOnly: Decodable { let kind: String }
struct PeerFoundEvent: Decodable { let peer: Peer }
struct PeerLostEvent: Decodable { let device_id: String }

struct FileMeta: Decodable {
    let kind: String
    let name: String
    let rel_path: String
    let size: UInt64
}
struct Manifest: Decodable {
    let session_id: String
    let files: [FileMeta]
    let total_size: UInt64
    let total_count: UInt64
}
struct TransferRequest: Decodable, Identifiable {
    let session_id: String
    let sender: Peer
    let manifest: Manifest
    var id: String { session_id }
}
struct TransferProgress: Decodable, Identifiable {
    let session_id: String
    let state: String
    let bytes_done: UInt64
    let bytes_total: UInt64
    let files_done: UInt64
    let files_total: UInt64
    let speed_bps: UInt64
    var id: String { session_id }
    // 方向和设备名由本地会话补齐，不属于 Rust 的 Progress 载荷。
    private enum CodingKeys: String, CodingKey {
        case session_id, state, bytes_done, bytes_total, files_done, files_total, speed_bps
    }
    var receiving = false
    var peerName = ""
    var peerID: String?
    var waiting: Bool { state == "connecting" || state == "awaiting_accept" }
    var title: String {
        switch state {
        case "connecting": return "正在连接"
        case "awaiting_accept": return "等待对方接受"
        case "finalizing": return "正在完成传输"
        default: return receiving ? "正在接收" : "正在发送"
        }
    }
    var fraction: Double {
        if bytes_total == 0 { return state == "finalizing" ? 1 : 0 }
        return min(1, Double(bytes_done) / Double(bytes_total))
    }
}
struct ErrorPayload: Decodable { let code: String; let message: String }
struct TransferFinished: Decodable {
    let session_id: String
    let state: String
    let error: ErrorPayload?
}

struct HistoryFile: Decodable { let name: String; let size: UInt64; let rel_path: String }
struct HistoryRecord: Decodable, Identifiable {
    let session_id: String
    let direction: String
    let peer_name: String
    let files: [HistoryFile]
    let total_size: UInt64
    let bytes_done: UInt64
    let status: String
    let started_at_ms: Int64
    let ended_at_ms: Int64
    let save_dir: String?
    let has_local_paths: Bool?
    let error: String?
    var id: String { session_id }
}
