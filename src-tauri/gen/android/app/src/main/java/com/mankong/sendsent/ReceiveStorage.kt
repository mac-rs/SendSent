package com.mankong.sendsent

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONObject
import java.io.File

/** SAF 文件夹授权与接收记录的文件映射。默认目录由 Rust 直接写入。 */
class ReceiveStorage(private val context: Context, private val home: File) {
    private val prefs = context.getSharedPreferences("receive-storage", Context.MODE_PRIVATE)
    private val resolver = context.contentResolver
    private val current = MutableStateFlow(prefs.getString("folder", null)?.let(Uri::parse))
    val folder: StateFlow<Uri?> = current

    fun choose(tree: Uri?) {
        if (tree != null) {
            val flags = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            resolver.takePersistableUriPermission(tree, flags)
            val uri = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))
            resolver.query(uri, arrayOf(Document.COLUMN_FLAGS), null, null, null).use { cursor ->
                require(cursor != null && cursor.moveToFirst() &&
                    cursor.getInt(0) and Document.FLAG_DIR_SUPPORTS_CREATE != 0) { "文件夹不可写" }
            }
        }
        check(prefs.edit().putString("folder", tree?.toString()).commit())
        current.value = tree
    }

    // 在接受请求时记录目标。即使传输期间更改设置，旧任务仍写入原文件夹。
    fun prepare(id: String): Boolean {
        val tree = current.value ?: return false
        prefs.edit().putString("target:$id", tree.toString()).apply()
        return true
    }

    fun pending(id: String) = prefs.contains("target:$id")

    fun forget(id: String) {
        prefs.edit().remove("target:$id").remove("files:$id").apply()
    }

    private fun stage(id: String) = File(home, ".exports/$id")

    private fun local(root: File, info: FileInfo): File {
        val file = File(root, info.path).canonicalFile
        require(file.startsWith(root.canonicalFile) && file.isFile && file.length() == info.bytes)
        return file
    }

    /** 全部文件成功并持久化 URI 后才移除本次暂存。错误时保留本机文件供打开和分享。 */
    fun export(record: HistoryItem) {
        val id = record.sessionId
        val tree = Uri.parse(requireNotNull(prefs.getString("target:$id", null)))
        val root = stage(id)
        require(root.isDirectory && record.saveDir == root.absolutePath && record.hasLocalPaths)
        val dirs = mutableMapOf("" to DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree)))
        val created = mutableListOf<Uri>()
        val files = JSONObject()
        fun create(parent: Uri, type: String, name: String): Uri {
            val uri = checkNotNull(DocumentsContract.createDocument(resolver, parent, type, name))
            created.add(uri)
            return uri
        }
        try {
            // 按父目录顺序创建，保留空文件夹；provider 负责为重名项分配新名称。
            for (dir in root.walkTopDown().filter { it != root && it.isDirectory }) {
                val parent = dirs.getValue(dir.parentFile!!.relativeTo(root).path)
                dirs[dir.relativeTo(root).path] = create(parent, Document.MIME_TYPE_DIR, dir.name)
            }
            val buffer = ByteArray(256 * 1024)
            for (info in record.files) {
                val src = local(root, info)
                val parent = dirs.getValue(File(info.path).parent ?: "")
                val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(src.extension.lowercase())
                    ?: "application/octet-stream"
                val dest = create(parent, mime, src.name)
                src.inputStream().use { input ->
                    checkNotNull(resolver.openOutputStream(dest, "w")).use { output ->
                        var copied = 0L
                        while (true) {
                            val n = input.read(buffer)
                            if (n < 0) break
                            output.write(buffer, 0, n)
                            copied += n
                        }
                        check(copied == info.bytes)
                    }
                }
                files.put(info.path, dest.toString())
            }
            check(prefs.edit().putString("files:$id", files.toString()).remove("target:$id").commit())
        } catch (e: Exception) {
            // 只回滚本次创建的文档，原文件仍在暂存目录。
            for (uri in created.asReversed()) runCatching { DocumentsContract.deleteDocument(resolver, uri) }
            throw e
        }
        // 只删除清单内已导出的文件，再移除空目录。
        for (info in record.files) File(root, info.path).delete()
        root.walkBottomUp().filter { it.isDirectory }.forEach { it.delete() }
    }

    fun fileUri(record: HistoryItem, info: FileInfo): Uri {
        require(record.hasLocalPaths && record.direction == "recv" && record.status == "completed")
        val saved = prefs.getString("files:" + record.sessionId, null)
        if (saved != null) return Uri.parse(JSONObject(saved).getString(info.path))
        val temp = stage(record.sessionId)
        val root = if (record.saveDir == temp.absolutePath) temp else home
        return FileProvider.getUriForFile(context, context.packageName + ".fileprovider", local(root, info))
    }
}
