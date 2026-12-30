// 在 gen/apple 下运行，不需要 iOS 模拟器。
// xcrun swiftc Sources/sendsent/Models.swift Tests/TransferModels.swift -o /tmp/sendsent-model-tests && /tmp/sendsent-model-tests
import Foundation

@main
struct TransferModelTests {
    static func main() throws {
        let decoder = JSONDecoder()
        for (state, title) in [
            ("connecting", "正在连接"), ("awaiting_accept", "等待对方接受"),
            ("transferring", "正在发送"), ("finalizing", "正在完成传输")
        ] {
            let json = """
            {"kind":"Progress","session_id":"test","state":"\(state)",
             "bytes_done":3,"bytes_total":4,"files_done":0,"files_total":1,"speed_bps":1024}
            """
            var progress = try decoder.decode(TransferProgress.self, from: Data(json.utf8))
            precondition(progress.title == title && progress.fraction == 0.75)
            progress.receiving = true
            precondition(progress.title == (state == "transferring" ? "正在接收" : title))
        }

        let request = """
        {"kind":"Request","session_id":"test",
         "sender":{"device_id":"peer","name":"Mac","platform":"macos","proto_version":1,"addrs":[],"port":0},
         "manifest":{"session_id":"test","total_count":2,"total_size":4,"files":[
            {"name":"a","rel_path":"a","kind":"Dir","size":0},
            {"name":"b","rel_path":"a/b","kind":"File","size":4}]}}
        """
        let incoming = try decoder.decode(TransferRequest.self, from: Data(request.utf8))
        precondition(incoming.manifest.files.map(\.kind) == ["Dir", "File"])

        let history = """
        {"session_id":"test","direction":"recv","peer_name":"Mac","status":"completed",
         "files":[{"name":"b","rel_path":"a/b","size":4}],"total_size":4,"bytes_done":4,
         "started_at_ms":1,"ended_at_ms":2}
        """
        let legacy = try decoder.decode(HistoryRecord.self, from: Data(history.utf8))
        precondition(legacy.has_local_paths == nil)
        let updated = history.dropLast() + ",\"has_local_paths\":true}"
        let current = try decoder.decode(HistoryRecord.self, from: Data(updated.utf8))
        precondition(current.has_local_paths == true)
    }
}
