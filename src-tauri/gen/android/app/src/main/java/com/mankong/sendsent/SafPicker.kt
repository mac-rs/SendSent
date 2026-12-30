package com.mankong.sendsent

import android.content.Context
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import org.json.JSONArray
import org.json.JSONObject
import java.io.Closeable

/** 打开整批文件。Rust 在 nativeSend 返回前复制 fd，之后即可关闭 SAF 句柄。 */
class SafPicker(private val ctx: Context) : Closeable {
    private val opened = mutableListOf<ParcelFileDescriptor>()

    fun filesJson(uris: List<Uri>): String {
        require(uris.isNotEmpty()) { "请选择文件" }
        val arr = JSONArray()
        for (u in uris) {
            val pfd = ctx.contentResolver.openFileDescriptor(u, "r") ?: error("无法读取所选文件")
            opened.add(pfd)
            val name = ctx.contentResolver.query(u, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
            arr.put(JSONObject().put("fd", pfd.fd).put("name", name ?: "file"))
        }
        return arr.toString()
    }

    override fun close() {
        opened.forEach { runCatching { it.close() } }
        opened.clear()
    }
}
