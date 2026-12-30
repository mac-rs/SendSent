package com.mankong.sendsent

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.lifecycle.lifecycleScope
import com.mankong.sendsent.ui.App
import org.json.JSONObject
import java.io.File

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val dataDir = File(filesDir, "sendsent").apply { mkdirs() }
        val saveDir = File(getExternalFilesDir(null) ?: filesDir, "sendsent").apply { mkdirs() }
        val rc = Native.nativeInit(dataDir.absolutePath, saveDir.absolutePath, 52225)

        val core = Core.shared
        core.attachStorage(applicationContext, saveDir)
        if (rc == 0) {
            val identity = runCatching { JSONObject(Native.nativeIdentity()) }.getOrNull()
            val name = identity?.optString("name")?.takeIf { it.isNotEmpty() } ?: "Android"
            val nsd = core.nsd ?: NsdBridge(applicationContext)
            nsd.register(name, identity?.optString("device_id") ?: "", "android", 52225, "")
            nsd.browse()
            core.nsd = nsd
            core.port = 52225
            core.refresh()
            core.start(lifecycleScope)
        } else {
            core.flash("初始化失败 ($rc)")
        }

        setContent { App(core) }
    }
}
