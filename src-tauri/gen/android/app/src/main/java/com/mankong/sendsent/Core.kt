package com.mankong.sendsent

import android.content.Context
import android.net.Uri
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.withContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

data class Peer(val id: String, val name: String, val platform: String, val addrs: List<String>, val port: Int)
data class Progress(
    val sessionId: String, val bytesDone: Long, val bytesTotal: Long,
    val filesDone: Long, val filesTotal: Long, val speedBps: Long,
    val state: String, val peerName: String, val receiving: Boolean, val peerId: String?,
) {
    val fraction: Float get() = if (bytesTotal <= 0) {
        if (state == "finalizing") 1f else 0f
    } else (bytesDone.toDouble() / bytesTotal).toFloat().coerceIn(0f, 1f)

    val title: String get() = when (state) {
        "connecting" -> "正在连接"
        "awaiting_accept" -> "等待对方接受"
        "finalizing" -> "正在完成传输"
        else -> if (receiving) "正在接收" else "正在发送"
    }
}

data class FileInfo(val path: String, val bytes: Long, val directory: Boolean)
data class HistoryItem(
    val sessionId: String, val direction: String, val peerName: String, val status: String,
    val files: List<FileInfo>, val bytes: Long, val endedAtMs: Long, val error: String?, val hasLocalPaths: Boolean,
    val saveDir: String?,
) {
    val firstFile get() = files.firstOrNull()?.path?.substringAfterLast('/') ?: "—"
    val fileCount get() = files.size
}
data class RequestInfo(val sessionId: String, val senderName: String, val files: List<FileInfo>, val size: Long)
data class Identity(val deviceId: String, val name: String, val platform: String)
data class Config(val conns: Int, val chunkKb: Long, val splitMb: Long, val zerocopy: Boolean = false)
data class MyAddr(val iface: String, val ip: String)

class Core private constructor() {
    companion object { val shared = Core() }

    /** NsdManager 广播桥(MainActivity 注入)。改名后需要用它重新广播新名字。 */
    var nsd: NsdBridge? = null
    var port: Int = 52225

    private val _peers = MutableStateFlow<List<Peer>>(emptyList())
    val peers: StateFlow<List<Peer>> = _peers

    /** 用户手动删除(隐藏)的设备 id。 */
    private val _hidden = MutableStateFlow<Set<String>>(emptySet())
    val hidden: StateFlow<Set<String>> = _hidden
    fun hide(id: String) { _hidden.value = _hidden.value + id }

    private val _progress = MutableStateFlow<Map<String, Progress>>(emptyMap())
    val progress: StateFlow<Map<String, Progress>> = _progress

    private val _history = MutableStateFlow<List<HistoryItem>>(emptyList())
    val history: StateFlow<List<HistoryItem>> = _history

    private val _requests = MutableStateFlow<List<RequestInfo>>(emptyList())
    val requests: StateFlow<List<RequestInfo>> = _requests
    private val sessionPeers = mutableMapOf<String, String>()
    private val incoming = mutableMapOf<String, String>()
    private val outgoing = mutableMapOf<String, String>()
    private val scope = MainScope()
    lateinit var storage: ReceiveStorage
        private set
    private val _saving = MutableStateFlow<Set<String>>(emptySet())
    val saving: StateFlow<Set<String>> = _saving

    fun attachStorage(context: Context, home: java.io.File) {
        if (!::storage.isInitialized) storage = ReceiveStorage(context, home)
    }

    fun chooseFolder(tree: Uri?) {
        scope.launch {
            runCatching { withContext(Dispatchers.IO) { storage.choose(tree) } }
                .onSuccess { flash(if (tree == null) "已恢复默认保存位置" else "已更新文件保存位置") }
                .onFailure { flash("无法使用此文件夹，请选择可写入的位置") }
        }
    }

    fun export(record: HistoryItem) {
        val id = record.sessionId
        if (id in saving.value || !storage.pending(id)) return
        _saving.value += id
        scope.launch {
            runCatching { withContext(Dispatchers.IO) { storage.export(record) } }
                .onSuccess { flash("已保存来自 " + record.peerName + " 的文件") }
                .onFailure { flash("保存到所选文件夹失败，文件已留在应用内，可在传输详情重试") }
            _saving.value -= id
        }
    }

    private val _preparing = MutableStateFlow(false)
    val preparing: StateFlow<Boolean> = _preparing

    private val _identity = MutableStateFlow<Identity?>(null)
    val identity: StateFlow<Identity?> = _identity

    private val _addresses = MutableStateFlow<List<MyAddr>>(emptyList())
    val addresses: StateFlow<List<MyAddr>> = _addresses

    private val _toast = MutableStateFlow<String?>(null)
    val toast: StateFlow<String?> = _toast

    fun refresh() {
        runCatching { parseIdentity(Native.nativeIdentity()) }.getOrNull()?.let { _identity.value = it }
        runCatching { _peers.value = parsePeers(Native.nativePeers()) }
        runCatching { _history.value = parseHistory(Native.nativeHistory()) }
        runCatching { _addresses.value = parseAddresses(Native.nativeAddresses()) }
    }

    fun start(scope: CoroutineScope) {
        scope.launch {
            while (isActive) {
                pollOnce()
                delay(100)
            }
        }
    }

    private fun pollOnce() {
        val raw = runCatching { Native.nativePollEvents() }.getOrNull() ?: return
        val arr = runCatching { JSONArray(raw) }.getOrNull() ?: return
        for (i in 0 until arr.length()) {
            val o = runCatching { JSONObject(arr.getString(i)) }.getOrNull() ?: continue
            when (o.optString("kind")) {
                "peer_found" -> {
                    val p = parsePeer(o.optJSONObject("peer") ?: continue)
                    val existing = _peers.value
                    _peers.value = if (existing.none { it.id == p.id }) existing + p
                        else existing.map { if (it.id == p.id) p else it }
                }
                "peer_lost" -> {
                    val id = o.optString("device_id")
                    _peers.value = _peers.value.filterNot { it.id == id }
                }
                "Request" -> {
                    val sender = o.optJSONObject("sender")
                    val manifest = o.optJSONObject("manifest")
                    val id = o.getString("session_id")
                    if (id in incoming) continue
                    val name = sender?.optString("name") ?: "未知设备"
                    incoming[id] = name
                    sender?.optString("device_id")?.let { sessionPeers[id] = it }
                    _requests.value += RequestInfo(
                        id, name, parseFiles(manifest?.optJSONArray("files")), manifest?.optLong("total_size") ?: 0,
                    )
                }
                "Progress" -> {
                    val id = o.getString("session_id")
                    val p = Progress(
                        id, o.optLong("bytes_done"), o.optLong("bytes_total"),
                        o.optLong("files_done"), o.optLong("files_total"), o.optLong("speed_bps"),
                        o.optString("state"), incoming[id] ?: outgoing[id] ?: "未知设备", id in incoming, sessionPeers[id],
                    )
                    _progress.value = _progress.value + (id to p)
                }
                "Finished" -> {
                    val id = o.getString("session_id")
                    sessionPeers.remove(id)
                    _progress.value -= id
                    _requests.value = _requests.value.filterNot { it.sessionId == id }
                    val sender = incoming.remove(id)
                    val name = sender ?: outgoing.remove(id) ?: "未知设备"
                    if (sender != null && storage.pending(id)) {
                        if (o.optString("state") == "completed") continue
                        storage.forget(id)
                    }
                    val reason = o.optJSONObject("error")?.optString("message")
                    flash(when (o.optString("state")) {
                        "completed" -> if (sender != null) "已接收来自 $name 的文件" else "已发送给 $name"
                        "rejected" -> if (sender != null) "已拒绝 $name 的请求" else "$name 拒绝了传输"
                        "cancelled" -> "$name · 传输已取消"
                        else -> "$name · 传输失败，" + (reason ?: "请检查连接后重试")
                    })
                }
                "Recorded" -> {
                    val record = parseRecord(o)
                    if (record.direction == "recv" && record.status == "completed") export(record)
                    _history.value = (listOf(record) + _history.value.filterNot { it.sessionId == record.sessionId }).take(200)
                }
            }
        }
    }

    private fun checkResponse(raw: String?) {
        if (raw != null) error(JSONObject(raw).optString("error", "操作失败"))
    }

    fun addPeer(addr: String): String? = runCatching {
        checkResponse(Native.nativeAddPeer(addr))
        flash("已添加设备")
    }.exceptionOrNull()?.let { it.message ?: "添加失败" }

    fun send(context: Context, peerId: String, uris: List<Uri>, secure: Boolean, verify: Boolean) {
        if (_preparing.value) return
        _preparing.value = true
        scope.launch {
            try {
                val picker = SafPicker(context)
                picker.use {
                    val files = withContext(Dispatchers.IO) { picker.filesJson(uris) }
                    val name = peers.value.firstOrNull { it.id == peerId }?.name ?: error("设备已离线，请重新选择")
                    val result = JSONObject(Native.nativeSend(peerId, files, secure, verify) ?: error("无法启动传输"))
                    if (result.has("error")) error(result.getString("error"))
                    val session = result.getString("session_id")
                    outgoing[session] = name
                    sessionPeers[session] = peerId
                }
            } catch (e: Exception) {
                flash("发送失败，" + (e.message ?: "请重新选择文件"))
            } finally {
                _preparing.value = false
            }
        }
    }

    fun respond(sid: String, accept: Boolean): String? {
        if (requests.value.firstOrNull()?.sessionId != sid) return null
        return runCatching {
            checkResponse(Native.nativeRespond(sid, accept, accept && storage.prepare(sid)))
            _requests.value = _requests.value.drop(1)
        }.onFailure { storage.forget(sid) }.exceptionOrNull()?.let { it.message ?: "响应失败，请重试" }
    }
    fun deleteHistory(id: String) {
        if (id in saving.value) return flash("文件保存中，请稍后再删除记录")
        runCatching { checkResponse(Native.nativeDeleteHistory(id)) }
            .onSuccess { storage.forget(id); _history.value = _history.value.filterNot { it.sessionId == id } }
            .onFailure { flash("删除失败，请重试") }
    }
    fun clearHistory() {
        if (saving.value.isNotEmpty()) return flash("文件保存中，请稍后再清空记录")
        runCatching { Native.nativeClearHistory() }
            .onSuccess {
                _history.value.forEach { storage.forget(it.sessionId) }
                _history.value = emptyList()
            }
            .onFailure { flash("清空失败，请重试") }
    }
    fun rename(name: String) {
        runCatching { checkResponse(Native.nativeSetDisplayName(name)) }
            .onFailure { flash("改名失败，请重试"); return }
        refresh()
        // 广播名字不会自动变:重新向 NsdManager 注册,别的设备无需重启即可看到新名字。
        val id = _identity.value
        nsd?.register(name, id?.deviceId ?: "", id?.platform ?: "android", port, "")
        flash("已保存")
    }
    fun setConfig(conns: Int, chunkKb: Long, splitMb: Long, zerocopy: Boolean) {
        runCatching { checkResponse(Native.nativeSetConfig(conns, chunkKb, splitMb, zerocopy)) }
            .onSuccess { flash("已保存") }.onFailure { flash("保存失败，请重试") }
    }
    fun config(): Config? =
        runCatching {
            val o = JSONObject(Native.nativeGetConfig())
            Config(o.optInt("conns"), o.optLong("chunk_size") / 1024, o.optLong("split_threshold") / 1048576, o.optBoolean("zerocopy"))
        }.getOrNull()

    fun qrBase64(): String? =
        runCatching { org.json.JSONTokener(Native.nativeQr(1024)).nextValue() as String }.getOrNull()

    fun flash(msg: String) { _toast.value = msg }
    fun clearToast() { _toast.value = null }

    private fun parseIdentity(raw: String?): Identity? {
        val o = JSONObject(raw ?: return null)
        return Identity(o.optString("device_id"), o.optString("name"), o.optString("platform"))
    }
    private fun parsePeer(o: JSONObject): Peer {
        val addrs = o.optJSONArray("addrs")?.let { a -> (0 until a.length()).map { a.optString(it) } } ?: emptyList()
        return Peer(o.optString("device_id"), o.optString("name"), o.optString("platform"), addrs, o.optInt("port"))
    }
    private fun parsePeers(raw: String?): List<Peer> {
        val a = JSONArray(raw ?: return emptyList())
        return (0 until a.length()).map { parsePeer(a.getJSONObject(it)) }
    }
    private fun parseAddresses(raw: String?): List<MyAddr> {
        val a = JSONArray(raw ?: return emptyList())
        return (0 until a.length()).map { MyAddr(a.getJSONObject(it).optString("interface"), a.getJSONObject(it).optString("ip")) }
    }
    private fun parseHistory(raw: String?): List<HistoryItem> {
        val a = JSONArray(raw ?: return emptyList())
        return (0 until a.length()).map { parseRecord(a.getJSONObject(it)) }
    }
    private fun parseFiles(files: JSONArray?): List<FileInfo> {
        if (files == null) return emptyList()
        return (0 until files.length()).map { i ->
            val f = files.getJSONObject(i)
            FileInfo(f.optString("rel_path", f.optString("name")), f.optLong("size"), f.optString("kind") == "Dir")
        }
    }

    private fun parseRecord(o: JSONObject) = HistoryItem(
        o.optString("session_id"), o.optString("direction"), o.optString("peer_name"),
        o.optString("status"), parseFiles(o.optJSONArray("files")), o.optLong("bytes_done"),
        o.optLong("ended_at_ms"), if (o.isNull("error")) null else o.optString("error"), o.optBoolean("has_local_paths"),
        if (o.isNull("save_dir")) null else o.optString("save_dir"),
    )
}
