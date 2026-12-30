package com.mankong.sendsent.ui

import android.annotation.SuppressLint
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.zxing.BinaryBitmap
import com.google.zxing.MultiFormatReader
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import java.util.concurrent.Executors

/** CameraX + ZXing 扫码；解出首个二维码后回调一次。 */
@Composable
fun ScannerScreen(onError: () -> Unit, onDecoded: (String) -> Unit) {
    val ctx = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val preview = remember(ctx) { PreviewView(ctx) }
    AndroidView(factory = { preview }, modifier = Modifier.fillMaxSize())
    DisposableEffect(preview, owner) {
        val main = ContextCompat.getMainExecutor(ctx)
        val executor = Executors.newSingleThreadExecutor()
        val reader = MultiFormatReader()
        val previewUse = Preview.Builder().build().also { it.setSurfaceProvider(preview.surfaceProvider) }
        val analysis = ImageAnalysis.Builder()
            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST).build()
        var provider: ProcessCameraProvider? = null
        var disposed = false
        var handled = false
        val future = ProcessCameraProvider.getInstance(ctx)
        future.addListener({
            if (!disposed) runCatching {
                val camera = future.get()
                provider = camera
                analysis.setAnalyzer(executor) { image ->
                    try {
                        if (handled) return@setAnalyzer
                        val source = image.toLuminance() ?: return@setAnalyzer
                        val text = reader.decodeWithState(BinaryBitmap(HybridBinarizer(source))).text
                        handled = true
                        main.execute { if (!disposed) onDecoded(text) }
                    } catch (_: NotFoundException) {
                        // 本帧没有二维码。
                    } finally {
                        reader.reset()
                        image.close()
                    }
                }
                camera.bindToLifecycle(owner, CameraSelector.DEFAULT_BACK_CAMERA, previewUse, analysis)
            }.onFailure { onError() }
        }, main)
        onDispose {
            disposed = true
            analysis.clearAnalyzer()
            provider?.unbind(previewUse, analysis)
            executor.shutdown()
        }
    }
}

@SuppressLint("UnsafeOptInUsageError")
private fun ImageProxy.toLuminance(): PlanarYUVLuminanceSource? {
    if (planes.isEmpty()) return null
    val buffer = planes[0].buffer
    val data = ByteArray(buffer.remaining())
    buffer.get(data)
    return PlanarYUVLuminanceSource(data, planes[0].rowStride, height, 0, 0, width, height, false)
}
