package com.mankong.sendsent.ui

import android.content.Context
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowLeft
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.mankong.sendsent.Core
import com.mankong.sendsent.Peer
import com.mankong.sendsent.Progress
import com.mankong.sendsent.R

private val Pine = Color(0xFF006B59)
private val Mint = Color(0xFFBDF2DF)
private val Ink = Color(0xFF102E2B)
private val points = listOf(
    emptyList(), listOf(Offset(.5f, .24f)),
    listOf(Offset(.25f, .31f), Offset(.75f, .31f)),
    listOf(Offset(.5f, .20f), Offset(.19f, .45f), Offset(.81f, .45f)),
    listOf(Offset(.27f, .20f), Offset(.73f, .20f), Offset(.17f, .46f), Offset(.83f, .46f)),
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun RadarScreen(core: Core, dark: Boolean, snackbar: SnackbarHostState, navigate: (Int) -> Unit) {
    val context = LocalContext.current
    val haptic = LocalHapticFeedback.current
    val all by core.peers.collectAsState()
    val hidden by core.hidden.collectAsState()
    val peers = remember(all, hidden) { all.filterNot { it.id in hidden } }
    val identity by core.identity.collectAsState()
    val preparing by core.preparing.collectAsState()
    val tasks by core.progress.collectAsState()
    val saving by core.saving.collectAsState()
    val requests by core.requests.collectAsState()
    var page by rememberSaveable { mutableIntStateOf(0) }
    var adding by rememberSaveable { mutableStateOf(false) }
    var choosing by rememberSaveable { mutableStateOf(false) }
    var selectedId by rememberSaveable { mutableStateOf<String?>(null) }
    val selected = peers.firstOrNull { it.id == selectedId }
    var draft by rememberSaveable { mutableStateOf(arrayListOf<Uri>()) }
    val files = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) {
        if (it.isNotEmpty()) draft = ArrayList(it)
    }
    val photos = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(30)) {
        if (it.isNotEmpty()) draft = ArrayList(it)
    }
    val lastPage = maxOf(0, peers.size - 1) / 4
    val current = minOf(page, lastPage)
    val visible = peers.drop(current * 4).take(4)
    LaunchedEffect(peers) {
        page = current
        if (selectedId != null && selected == null && core.identity.value != null) {
            selectedId = null
            core.flash("所选设备已离线，请重新选择")
        }
    }
    fun reset() { draft = arrayListOf(); selectedId = null }
    BackHandler(enabled = draft.isNotEmpty() || selected != null) { reset() }
    val choose: (Peer) -> Unit = { peer ->
        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        if (tasks.values.any { it.peerId == peer.id }) navigate(1)
        else if (!preparing) {
            selectedId = if (selectedId == peer.id) null else peer.id
            if (selectedId != null && draft.isEmpty()) choosing = true
        }
    }
    val sky = if (dark) listOf(Color(0xFF0B3134), Color(0xFF214846), Color(0xFF466D67))
        else listOf(Color(0xFFB8E5DA), Color(0xFFEFFBF3), Color(0xFFFFF4D1))
    val ink = if (dark) Color.White else Ink
    CompositionLocalProvider(LocalContentColor provides ink) {
        Box(Modifier.fillMaxSize().background(Brush.verticalGradient(sky))) {
            Image(painterResource(R.drawable.forest), null, Modifier.matchParentSize(),
                contentScale = ContentScale.FillBounds, alpha = if (dark) .55f else 1f)
            Column(Modifier.fillMaxSize().safeDrawingPadding()) {
                Row(Modifier.fillMaxWidth().padding(start = 22.dp, end = 12.dp, top = 8.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    Text("SendSent", Modifier.weight(1f), style = MaterialTheme.typography.headlineSmall,
                        fontWeight = FontWeight.Medium, maxLines = 1)
                    IconButton({ adding = true }) { Icon(Icons.Default.QrCodeScanner, "扫码或输入地址") }
                    IconButton({ navigate(3) }) {
                        Box {
                            Image(painterResource(R.drawable.avatar_woods), "设置", Modifier.size(36.dp).clip(CircleShape))
                            Box(Modifier.align(Alignment.BottomEnd).size(10.dp).background(Color.White, CircleShape)
                                .padding(1.dp).background(if (identity != null) Color(0xFF19BE86) else Color.Gray, CircleShape))
                        }
                    }
                }
                BoxWithConstraints(Modifier.weight(1f).fillMaxWidth()) {
                    val compact = maxHeight < 420.dp || LocalDensity.current.fontScale > 1.35f
                    val positions = if (compact) emptyList() else points[visible.size]
                    val accent = if (dark) Mint else Pine
                    val center = Offset(.5f, .63f)
                    RadarBackdrop(center, accent, !adding && !choosing && requests.isEmpty())
                    if (compact) {
                        LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(14.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            if (peers.isEmpty()) item { Text("正在搜索同一局域网内的设备…") }
                            items(peers, key = { it.id }) { peer ->
                                Surface({ choose(peer) }, shape = RoundedCornerShape(20.dp)) {
                                    Row(Modifier.fillMaxWidth().padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                                        Hardware(peer.platform, Modifier.size(44.dp))
                                        Text(peer.name, Modifier.weight(1f).padding(start = 10.dp))
                                        if (selectedId == peer.id) Icon(Icons.Default.Check, "已选择")
                                    }
                                }
                            }
                            item { FilledTonalButton({ navigate(2) }) { Text("我的设备与二维码") } }
                        }
                    } else {
                        if (lastPage > 0) {
                            Row(Modifier.align(Alignment.TopCenter), verticalAlignment = Alignment.CenterVertically) {
                                IconButton({ page = current - 1 }, enabled = current > 0) {
                                    Icon(Icons.AutoMirrored.Filled.KeyboardArrowLeft, "上一组")
                                }
                                Text("附近设备 ${current + 1} / ${lastPage + 1}")
                                IconButton({ page = current + 1 }, enabled = current < lastPage) {
                                    Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, "下一组")
                                }
                            }
                        } else Text(when {
                            peers.isEmpty() -> "正在搜索同一局域网内的设备…"
                            draft.isNotEmpty() -> "轻点接收设备"
                            else -> "轻点附近设备发送"
                        }, Modifier.align(Alignment.TopCenter).padding(top = 10.dp),
                            style = MaterialTheme.typography.bodyMedium, color = ink.copy(alpha = .78f))
                        if (peers.isEmpty()) {
                            TextButton({ adding = true }, Modifier.align(Alignment.TopCenter).offset(y = maxHeight * .24f)) {
                                Text("找不到设备？", color = accent)
                            }
                        }
                        visible.forEachIndexed { index, peer ->
                            key(peer.id) {
                                val point = positions[index]
                                val active = tasks.values.firstOrNull { it.peerId == peer.id }
                                val width = minOf(146.dp, maxWidth * .32f)
                                val dx = minOf(maxWidth, 700.dp) * (point.x - .5f)
                                if (active?.state == "transferring") {
                                    Packet(center, point, active.receiving, accent)
                                }
                                Column(Modifier.width(width).offset(x = (maxWidth - width) / 2 + dx,
                                    y = maxHeight * point.y - 36.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                                    Surface({ choose(peer) }, Modifier.size(72.dp).semantics { contentDescription = peer.name }, shape = RoundedCornerShape(25.dp),
                                        color = if (dark) Color(0xFF29534C) else Color(0xFFEFFFF9),
                                        shadowElevation = 4.dp) {
                                        Box(contentAlignment = Alignment.Center) {
                                            Hardware(peer.platform, Modifier.size(57.dp))
                                            if (active != null) {
                                                if (active.state == "transferring") CircularProgressIndicator(
                                                    progress = { active.fraction }, Modifier.size(67.dp), color = accent, strokeWidth = 3.dp)
                                                else CircularProgressIndicator(Modifier.size(67.dp), color = accent, strokeWidth = 3.dp)
                                            } else if (peer.id == selectedId) {
                                                Icon(Icons.Default.CheckCircle, "已选择", Modifier.align(Alignment.BottomEnd)
                                                    .background(Color.White, CircleShape), tint = Pine)
                                            }
                                        }
                                    }
                                    Text(peer.name, modifier = Modifier.padding(top = 6.dp), maxLines = 1,
                                        overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge)
                                    if (active != null) Text(if (active.state == "transferring") "${(active.fraction * 100).toInt()}%"
                                        else active.title, style = MaterialTheme.typography.labelSmall, color = accent)
                                }
                            }
                        }
                        Column(Modifier.align(Alignment.TopCenter).offset(y = maxHeight * center.y - 34.dp),
                            horizontalAlignment = Alignment.CenterHorizontally) {
                            Surface({ navigate(2) }, Modifier.size(68.dp).semantics { contentDescription = "我的设备与二维码" }, shape = CircleShape, shadowElevation = 6.dp) {
                                Hardware("android", Modifier.padding(8.dp))
                            }
                            Spacer(Modifier.height(10.dp))
                            Surface({ navigate(2) }, shape = CircleShape) {
                                Text(identity?.name ?: "Android", Modifier.widthIn(max = 240.dp).padding(horizontal = 14.dp, vertical = 5.dp),
                                    maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.labelLarge)
                            }
                        }
                    }
                    SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter))
                }
                Box(Modifier.align(Alignment.CenterHorizontally).widthIn(max = 540.dp).fillMaxWidth().padding(bottom = 16.dp)) {
                    when {
                        preparing -> Surface(Modifier.align(Alignment.Center), shape = CircleShape) {
                            Text("正在准备文件…", Modifier.padding(16.dp))
                        }
                        draft.isNotEmpty() -> Surface(Modifier.padding(horizontal = 16.dp), shape = RoundedCornerShape(22.dp)) {
                            Row(Modifier.fillMaxWidth().padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
                                IconButton({ reset() }) { Icon(Icons.Default.Close, "取消发送") }
                                Column(Modifier.weight(1f)) {
                                    Text(selected?.name ?: "选择接收设备", maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Text("已选 ${draft.size} 项", style = MaterialTheme.typography.bodySmall)
                                }
                                Button({
                                    selected?.let {
                                        val prefs = context.getSharedPreferences("sendsent_ui", Context.MODE_PRIVATE)
                                        core.send(context.applicationContext, it.id, draft, prefs.getBoolean("secure", false),
                                            prefs.getBoolean("verify", false))
                                        reset()
                                    }
                                }, enabled = selected != null, colors = ButtonDefaults.buttonColors(containerColor = Pine, contentColor = Color.White)) {
                                    Text("发送")
                                }
                            }
                        }
                        tasks.isNotEmpty() -> ActiveBanner(tasks.values.first()) { navigate(1) }
                        saving.isNotEmpty() -> FilledTonalButton({ navigate(1) }, Modifier.align(Alignment.Center)) { Text("正在保存文件…") }
                        else -> Row(Modifier.fillMaxWidth().padding(horizontal = 18.dp), horizontalArrangement = Arrangement.SpaceBetween) {
                            FilledTonalButton({ navigate(1) }, Modifier.heightIn(min = 54.dp), shape = RoundedCornerShape(17.dp),
                                colors = ButtonDefaults.filledTonalButtonColors(containerColor = Ink.copy(alpha = .82f), contentColor = Color.White),
                                contentPadding = PaddingValues(horizontal = 12.dp)) {
                                Icon(Icons.Default.History, null)
                                Text("传输记录", Modifier.padding(start = 6.dp))
                            }
                            ExtendedFloatingActionButton(onClick = { choosing = true }, containerColor = Mint, contentColor = Ink) {
                                Icon(Icons.Default.Add, null)
                                Text("选择文件", Modifier.padding(start = 6.dp))
                            }
                        }
                    }
                }
            }
        }
    }
    if (adding) AddDeviceSheet(core) { adding = false }
    if (choosing && requests.isEmpty()) ModalBottomSheet(onDismissRequest = { choosing = false }) {
        Column(Modifier.navigationBarsPadding().padding(horizontal = 20.dp, vertical = 12.dp)) {
            Text(selected?.let { "发送给 " + it.name } ?: "选择内容", style = MaterialTheme.typography.titleLarge)
            TextButton({
                choosing = false
                photos.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageAndVideo))
            }, Modifier.fillMaxWidth().heightIn(min = 54.dp)) {
                Icon(Icons.Default.Image, null)
                Text("照片和视频", Modifier.padding(start = 10.dp))
            }
            TextButton({ choosing = false; files.launch(arrayOf("*/*")) }, Modifier.fillMaxWidth().heightIn(min = 54.dp)) {
                Icon(Icons.Default.Folder, null)
                Text("浏览文件", Modifier.padding(start = 10.dp))
            }
        }
    }
}

@Composable
private fun Hardware(platform: String, modifier: Modifier) {
    val resource = when (platform) {
        "macos" -> R.drawable.peer_macos
        "windows" -> R.drawable.peer_windows
        "linux" -> R.drawable.peer_linux
        "ios" -> R.drawable.peer_ios
        "android" -> R.drawable.peer_android
        else -> null
    }
    if (resource == null) Icon(Icons.Default.DevicesOther, "设备", modifier)
    else Image(painterResource(resource), null, modifier)
}

@Composable
private fun RadarBackdrop(center: Offset, color: Color, scanning: Boolean) {
    val turn = if (scanning) rememberInfiniteTransition(label = "radar").animateFloat(
        0f, 360f, infiniteRepeatable(tween(11000, easing = LinearEasing)), label = "sweep") else null
    Canvas(Modifier.fillMaxSize()) {
        val origin = Offset(size.width * center.x, size.height * center.y)
        val radius = minOf(size.width * .95f, size.height * .7f)
        for (i in 1..5) drawCircle(color.copy(alpha = .23f - i * .027f), radius * i / 5, origin, style = Stroke(1.dp.toPx()))
        if (turn != null) {
            withTransform(
                transformBlock = { rotate(turn.value, origin) },
            ) {
                drawCircle(Brush.sweepGradient(0f to Color.Transparent, .76f to color.copy(alpha = 0f),
                    1f to color.copy(alpha = .14f), center = origin), radius, origin)
            }
        }
    }
}

@Composable
private fun Packet(me: Offset, peer: Offset, receiving: Boolean, accent: Color) {
    val phase = rememberInfiniteTransition(label = "data").animateFloat(0f, 1f,
        infiniteRepeatable(tween(1600)), label = "packet")
    Canvas(Modifier.fillMaxSize()) {
        val from = Offset(size.width * me.x, size.height * me.y)
        val to = Offset(from.x + minOf(size.width, 700.dp.toPx()) * (peer.x - .5f), size.height * peer.y)
        val at = from + (to - from) * (if (receiving) 1f - phase.value else phase.value)
        drawCircle(accent.copy(alpha = .15f), 9.dp.toPx(), at)
        drawCircle(accent, 3.dp.toPx(), at)
    }
}
