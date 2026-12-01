// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.repeatOnLifecycle
import be.alwyapps.watch.core.CoreException
import be.alwyapps.watch.core.keep.RemoteAction
import be.alwyapps.watch.core.keep.RemoteKey
import be.alwyapps.watch.core.keep.RemoteState
import be.alwyapps.watch.player.formatTime
import be.alwyapps.watch.remote.RemotePhone
import be.alwyapps.watch.ui.Accent
import be.alwyapps.watch.ui.ActionButton
import be.alwyapps.watch.ui.ChoiceDialog
import be.alwyapps.watch.ui.Group
import be.alwyapps.watch.ui.IconAction
import be.alwyapps.watch.ui.Icons
import be.alwyapps.watch.ui.ListRow
import be.alwyapps.watch.ui.LocalCore
import be.alwyapps.watch.ui.LocalDimens
import be.alwyapps.watch.ui.LocalNavigator
import be.alwyapps.watch.ui.Muted
import be.alwyapps.watch.ui.PageTitle
import be.alwyapps.watch.ui.Route
import be.alwyapps.watch.ui.Value
import be.alwyapps.watch.ui.poster
import be.alwyapps.watch.ui.tr
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * The mini remote of a TV (Play on the TV): what it plays, where it is, pause, jump, tracks
 * and stop. Follows the TV's reports (a long poll); with no [deviceId], the list of my TVs.
 */
@Composable
fun RemoteScreen(deviceId: String?) {
    val core = LocalCore.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val scope = rememberCoroutineScope()
    val devices = RemotePhone.devices
    LaunchedEffect(Unit) { RemotePhone.refresh(core) }
    // One TV: straight to it.
    val id = deviceId ?: devices.singleOrNull()?.id
    if (id == null) {
        Column(
            Modifier
                .fillMaxSize()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = d.gutter, vertical = 16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            PageTitle(tr("Play on the TV"))
            if (devices.isEmpty()) {
                Text(tr("No TV here. Open AlwyWatch on the TV, with this profile, and it shows here."), color = Muted)
            } else {
                Group(null) {
                    devices.forEach { tv ->
                        ListRow(
                            tv.name,
                            subtitle = tv.title.ifEmpty { tr("Nothing is playing.") },
                            icon = Icons.Tv,
                            onClick = { nav.push(Route.Remote(tv.id)) },
                        )
                    }
                }
            }
        }
        return
    }
    val name = devices.firstOrNull { it.id == id }?.name ?: tr("TV")
    var state by remember(id) { mutableStateOf<RemoteState?>(null) }
    var gone by remember(id) { mutableStateOf(false) }
    // The position shown: the TV's, moving on while it plays (or where the slider is dragged).
    var now by remember(id) { mutableLongStateOf(0L) }
    val clock =
        remember(id) {
            be.alwyapps.watch.remote
                .RemoteClock()
        }
    var playing by remember(id) { mutableStateOf(false) }
    var dragging by remember { mutableStateOf<Float?>(null) }
    var picking by remember { mutableStateOf<RemoteAction?>(null) }
    // An offset changed here, until the TV reports it (shown meanwhile; sent once taps stop).
    var subOffset by remember(id) { mutableStateOf<Int?>(null) }
    var audioOffset by remember(id) { mutableStateOf<Int?>(null) }
    var offsetJob by remember(id) { mutableStateOf<kotlinx.coroutines.Job?>(null) }
    // Only while the app is in front: the long poll and the clock ran in the background too.
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(id) {
        var after = 0uL
        var failures = 0
        lifecycle.repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.STARTED) {
            while (true) {
                try {
                    val s = core.remoteState(id, after)
                    clock.take(s)
                    state = s
                    after = s.version
                    gone = false
                    failures = 0
                } catch (_: CoreException.NotFound) {
                    gone = true
                    delay(5_000)
                } catch (_: CoreException) {
                    failures++
                    delay((failures * 2_000L).coerceAtMost(15_000))
                }
            }
        }
    }
    LaunchedEffect(id) {
        lifecycle.repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.STARTED) {
            while (true) {
                now = clock.now()
                playing = clock.playing
                delay(200)
            }
        }
    }

    fun send(
        action: RemoteAction,
        position: Long? = null,
        index: Int? = null,
    ) {
        when (action) {
            RemoteAction.PAUSE -> clock.acted(playing = false)
            RemoteAction.RESUME -> clock.acted(playing = true)
            RemoteAction.SEEK -> clock.acted(position = position)
            else -> {}
        }
        now = clock.now()
        playing = clock.playing
        scope.launch { runCatching { core.remoteControl(id, action, position, index) } }
    }

    // Keys go one after the other, in the order pressed.
    val keys = remember(id) { kotlinx.coroutines.channels.Channel<RemoteKey>(kotlinx.coroutines.channels.Channel.UNLIMITED) }
    LaunchedEffect(id) {
        for (k in keys) runCatching { core.remoteKey(id, k) }
    }
    // The phone's volume buttons: the TV's sound, while this remote is open on a TV that takes keys.
    val takesKeys = state?.report?.keys == true
    androidx.compose.runtime.DisposableEffect(id, takesKeys) {
        if (takesKeys) {
            RemotePhone.volumeKeys = { up -> keys.trySend(if (up) RemoteKey.VOLUME_UP else RemoteKey.VOLUME_DOWN) }
        }
        onDispose { RemotePhone.volumeKeys = null }
    }

    fun offset(
        audio: Boolean,
        ms: Int,
    ) {
        if (audio) audioOffset = ms else subOffset = ms
        offsetJob?.cancel()
        offsetJob =
            scope.launch {
                delay(300)
                runCatching { core.remoteOffset(id, audio, ms) }
                // No report with it (an older TV, a lost command): the TV's value again.
                delay(5_000)
                if (audio) audioOffset = null else subOffset = null
            }
    }

    val r = state?.report
    LaunchedEffect(r?.subtitleOffsetMs, r?.audioOffsetMs) {
        if (r?.subtitleOffsetMs == subOffset) subOffset = null
        if (r?.audioOffsetMs == audioOffset) audioOffset = null
    }
    Column(
        Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = d.gutter, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        PageTitle(name, tr("Play on the TV"))
        when {
            gone -> Text(tr("This TV isn't there anymore: AlwyWatch was closed on it."), color = Muted)
            r == null -> Text(tr("Connecting…"), color = Muted)
            else -> {
                r.error?.let { Text(it, color = Accent) }
                if (r.title.isEmpty()) {
                    if (r.keys) {
                        // Nothing plays: a remote for the TV's menus, like Google TV's.
                        Text(tr("Nothing playing. Browse the TV from here, or pick a title, then Play and this TV."), color = Muted)
                        RemoteKeypad { key -> keys.trySend(key) }
                    } else {
                        Text(tr("Nothing playing. Pick a title, then Play and this TV."), color = Muted)
                    }
                } else {
                    Row(horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically) {
                        RemotePoster(r.serverId, r.itemId)
                        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Text(r.title, style = MaterialTheme.typography.headlineSmall)
                            r.subtitle?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodyMedium) }
                            if (r.loading) Text(tr("Loading…"), color = Muted, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    val duration = r.durationMs.coerceAtLeast(1)
                    Column {
                        Slider(
                            value = dragging ?: (now.toFloat() / duration).coerceIn(0f, 1f),
                            onValueChange = { dragging = it },
                            onValueChangeFinished = {
                                dragging?.let { send(RemoteAction.SEEK, (it * duration).toLong()) }
                                dragging = null
                            },
                            colors = SliderDefaults.colors(thumbColor = Accent, activeTrackColor = Accent),
                        )
                        Row(Modifier.fillMaxWidth()) {
                            Text(formatTime(dragging?.let { (it * duration).toLong() } ?: now), color = Muted, style = MaterialTheme.typography.bodySmall)
                            Spacer(Modifier.weight(1f))
                            Text(formatTime(r.durationMs), color = Muted, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    // Previous and next episode: for an episode on a TV that takes them (it
                    // reports its offsets), dimmed when there is none; a movie's suggestion too.
                    val episodes = r.subtitleOffsetMs != null && (r.subtitle != null || r.hasNext)
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(if (episodes) 8.dp else 16.dp, Alignment.CenterHorizontally),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (episodes) {
                            IconAction(
                                Icons.SkipPrevious,
                                tr("Previous episode"),
                                { if (r.hasPrevious) send(RemoteAction.PREVIOUS) },
                                Modifier.alpha(if (r.hasPrevious) 1f else 0.35f),
                            )
                        }
                        IconAction(Icons.Replay10, tr("Back 10 seconds"), { send(RemoteAction.SEEK, (now - 10_000).coerceAtLeast(0)) })
                        // A fixed width: the jump buttons stay put when Pause turns into Play.
                        androidx.compose.foundation.layout.Box(Modifier.width(if (episodes) 132.dp else 150.dp), contentAlignment = Alignment.Center) {
                            if (playing) {
                                ActionButton(tr("Pause"), { send(RemoteAction.PAUSE) }, primary = true, icon = Icons.Pause)
                            } else {
                                ActionButton(tr("Play"), { send(RemoteAction.RESUME) }, primary = true, icon = Icons.Play)
                            }
                        }
                        IconAction(Icons.Forward30, tr("Forward 30 seconds"), { send(RemoteAction.SEEK, (now + 30_000).coerceAtMost(r.durationMs)) })
                        if (episodes) {
                            IconAction(
                                Icons.SkipNext,
                                tr("Next episode"),
                                { if (r.hasNext) send(RemoteAction.NEXT) },
                                Modifier.alpha(if (r.hasNext) 1f else 0.35f),
                            )
                        }
                    }
                    if (r.keys) VolumeRow { keys.trySend(it) }
                    skipLabel(r.skip)?.let { label ->
                        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
                            ActionButton(label, { send(RemoteAction.SKIP) }, icon = Icons.SkipNext)
                        }
                    }
                    Group(null) {
                        if (r.audio.size > 1) {
                            // The track under its name: a long one no longer squeezes the name out.
                            ListRow(
                                tr("Audio"),
                                subtitle = r.audio.firstOrNull { it.index == r.audioIndex }?.label,
                                icon = Icons.Volume,
                                onClick = { picking = RemoteAction.AUDIO },
                            )
                        }
                        ListRow(
                            tr("Subtitles"),
                            subtitle = r.subtitles.firstOrNull { it.index == r.subtitleIndex }?.label ?: tr("Off"),
                            icon = Icons.Subtitles,
                            onClick = { picking = RemoteAction.SUBTITLES },
                        )
                        val subMs = subOffset ?: r.subtitleOffsetMs
                        if (subMs != null && r.subtitleIndex != null) {
                            ListRow(
                                tr("Subtitle offset"),
                                icon = Icons.Subtitles,
                                onClick = { picking = RemoteAction.SUBTITLE_OFFSET },
                                trailing = {
                                    Value(
                                        be.alwyapps.watch.player
                                            .offsetLabel(subMs),
                                    )
                                },
                            )
                        }
                        val audioMs = audioOffset ?: r.audioOffsetMs
                        if (audioMs != null) {
                            ListRow(
                                tr("Audio offset"),
                                icon = Icons.Volume,
                                onClick = { picking = RemoteAction.AUDIO_OFFSET },
                                trailing = {
                                    Value(
                                        be.alwyapps.watch.player
                                            .offsetLabel(audioMs),
                                    )
                                },
                            )
                        }
                        ListRow(tr("Stop"), icon = Icons.Close, onClick = { send(RemoteAction.STOP) })
                    }
                }
            }
        }
        Spacer(Modifier.height(8.dp))
    }
    val report = r
    when (picking) {
        RemoteAction.AUDIO ->
            if (report != null) {
                ChoiceDialog(
                    tr("Audio"),
                    report.audio.map { it.index.toString() to it.label },
                    report.audioIndex?.toString(),
                    onPick = {
                        send(RemoteAction.AUDIO, index = it.toInt())
                        picking = null
                    },
                    onDismiss = { picking = null },
                )
            }
        RemoteAction.SUBTITLES ->
            if (report != null) {
                ChoiceDialog(
                    tr("Subtitles"),
                    listOf("" to tr("Off")) + report.subtitles.map { it.index.toString() to it.label },
                    report.subtitleIndex?.toString() ?: "",
                    onPick = {
                        send(RemoteAction.SUBTITLES, index = it.toIntOrNull())
                        picking = null
                    },
                    onDismiss = { picking = null },
                )
            }
        RemoteAction.SUBTITLE_OFFSET, RemoteAction.AUDIO_OFFSET ->
            if (report != null) {
                val audio = picking == RemoteAction.AUDIO_OFFSET
                val ms = (if (audio) audioOffset ?: report.audioOffsetMs else subOffset ?: report.subtitleOffsetMs) ?: 0
                androidx.compose.material3.AlertDialog(
                    onDismissRequest = { picking = null },
                    text = {
                        if (audio) {
                            be.alwyapps.watch.player.OffsetRow(
                                tr("Audio offset"),
                                if (report.audioOffsetLocked) {
                                    tr("Not available with tunneled playback: turn it off in Settings → Playback")
                                } else {
                                    tr("+ plays the sound later")
                                },
                                ms,
                                enabled = !report.audioOffsetLocked,
                            ) { offset(true, it) }
                        } else {
                            be.alwyapps.watch.player.OffsetRow(tr("Subtitle offset"), tr("+ shows them later"), ms, enabled = true) {
                                offset(false, it)
                            }
                        }
                    },
                    confirmButton = { ActionButton(tr("Close"), { picking = null }) },
                    containerColor = be.alwyapps.watch.ui.Background,
                )
            }
        else -> {}
    }
}

/**
 * The poster of what the TV plays (an episode: its show's), beside its title: when this phone
 * is signed in to the TV's server (from the cache, else asked once); nothing otherwise.
 */
@Composable
private fun RemotePoster(
    serverId: String?,
    itemId: String?,
) {
    if (serverId == null || itemId == null) return
    val core = LocalCore.current
    var found by remember(serverId, itemId) { mutableStateOf<Pair<String, be.alwyapps.watch.core.media.Item>?>(null) }
    LaunchedEffect(serverId, itemId) {
        found =
            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                val account = runCatching { core.accounts().firstOrNull { it.serverId == serverId }?.id }.getOrNull()
                if (account == null) {
                    null
                } else {
                    val item =
                        runCatching { core.cachedItem(account, itemId)?.item }.getOrNull()
                            ?: runCatching { core.refreshItem(account, itemId, false).item }.getOrNull()
                    item?.let { account to it }
                }
            }
    }
    val (account, item) = found ?: return
    val ref = item.poster() ?: return
    androidx.compose.runtime.CompositionLocalProvider(be.alwyapps.watch.ui.LocalAccount provides account) {
        be.alwyapps.watch.ui.RemoteImage(
            item.id,
            ref,
            88.dp,
            Modifier
                .width(88.dp)
                .aspectRatio(2f / 3f)
                .clip(
                    androidx.compose.foundation.shape
                        .RoundedCornerShape(8.dp),
                ),
        )
    }
}

/** The D-pad (arrows around OK), then Back and Home, as on a TV remote. */
@Composable
private fun RemoteKeypad(onKey: (RemoteKey) -> Unit) {
    val haptic = androidx.compose.ui.platform.LocalHapticFeedback.current
    val press: (RemoteKey) -> Unit = {
        haptic.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
        onKey(it)
    }
    Column(
        Modifier.fillMaxWidth().padding(top = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(28.dp),
    ) {
        androidx.compose.foundation.layout.Box(
            Modifier
                .size(264.dp)
                .clip(CircleShape)
                .background(be.alwyapps.watch.ui.SurfaceColor),
        ) {
            KeyArrow(Icons.ChevronUp, tr("Up"), Alignment.TopCenter, 0f) { press(RemoteKey.UP) }
            KeyArrow(Icons.ChevronDown, tr("Down"), Alignment.BottomCenter, 0f) { press(RemoteKey.DOWN) }
            KeyArrow(Icons.ChevronRight, tr("Left"), Alignment.CenterStart, 180f) { press(RemoteKey.LEFT) }
            KeyArrow(Icons.ChevronRight, tr("Right"), Alignment.CenterEnd, 0f) { press(RemoteKey.RIGHT) }
            androidx.compose.foundation.layout.Box(
                Modifier
                    .align(Alignment.Center)
                    .size(104.dp)
                    .clip(CircleShape)
                    .background(be.alwyapps.watch.ui.SurfaceHigh)
                    .clickable { press(RemoteKey.OK) },
                contentAlignment = Alignment.Center,
            ) {
                Text(tr("OK"), style = MaterialTheme.typography.titleMedium)
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(48.dp)) {
            KeyButton(Icons.Back, tr("Back")) { press(RemoteKey.BACK) }
            KeyButton(Icons.Home, tr("Home")) { press(RemoteKey.HOME) }
        }
        VolumeRow(onKey)
    }
}

/** The TV's sound: −, mute, + in one pill (the phone's volume buttons do − and + too). */
@Composable
private fun VolumeRow(onKey: (RemoteKey) -> Unit) {
    val haptic = androidx.compose.ui.platform.LocalHapticFeedback.current
    val press: (RemoteKey) -> Unit = {
        haptic.performHapticFeedback(androidx.compose.ui.hapticfeedback.HapticFeedbackType.TextHandleMove)
        onKey(it)
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center) {
        Row(
            Modifier
                .clip(CircleShape)
                .background(be.alwyapps.watch.ui.SurfaceColor),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            VolumeKey(tr("Volume down"), { press(RemoteKey.VOLUME_DOWN) }) {
                Text("\u2212", style = MaterialTheme.typography.headlineSmall)
            }
            VolumeKey(tr("Mute"), { press(RemoteKey.MUTE) }) {
                androidx.compose.material3.Icon(Icons.Volume, null, Modifier.size(24.dp))
            }
            VolumeKey(tr("Volume up"), { press(RemoteKey.VOLUME_UP) }) {
                Text("+", style = MaterialTheme.typography.headlineSmall)
            }
        }
    }
}

@Composable
private fun VolumeKey(
    label: String,
    onClick: () -> Unit,
    content: @Composable () -> Unit,
) {
    androidx.compose.foundation.layout.Box(
        Modifier
            .size(width = 76.dp, height = 56.dp)
            .clip(CircleShape)
            .clickable(onClickLabel = label, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { content() }
}

/** One arrow of the D-pad: a large touch area on its side of the circle. */
@Composable
private fun androidx.compose.foundation.layout.BoxScope.KeyArrow(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    at: Alignment,
    turn: Float,
    onClick: () -> Unit,
) {
    androidx.compose.foundation.layout.Box(
        Modifier
            .align(at)
            .size(80.dp)
            .clip(CircleShape)
            .clickable(onClickLabel = label, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        androidx.compose.material3.Icon(icon, label, Modifier.size(36.dp).rotate(turn))
    }
}

@Composable
private fun KeyButton(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    onClick: () -> Unit,
) {
    androidx.compose.foundation.layout.Box(
        Modifier
            .size(64.dp)
            .clip(CircleShape)
            .background(be.alwyapps.watch.ui.SurfaceColor)
            .clickable(onClickLabel = label, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        androidx.compose.material3.Icon(icon, label, Modifier.size(28.dp))
    }
}

/** "Skip intro" for what the TV says Skip skips now (null: nothing to skip). */
private fun skipLabel(kind: String?): String? =
    when (kind) {
        null -> null
        "intro" -> tr("Skip intro")
        "credits" -> tr("Skip credits")
        "recap" -> tr("Skip recap")
        "preview" -> tr("Skip preview")
        "commercial" -> tr("Skip ad")
        else -> tr("Skip")
    }

/** "Where to play?": this phone or one of my TVs (shown while [RemotePhone.asking] is set). */
@Composable
fun RemotePlayChooser() {
    val pending = RemotePhone.asking ?: return
    val core = LocalCore.current
    val nav = LocalNavigator.current
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var error by remember(pending) { mutableStateOf<String?>(null) }
    val here = "\u0000here"
    ChoiceDialog(
        tr("Play on"),
        listOf(here to tr("This phone")) + RemotePhone.devices.map { it.id to it.name },
        null,
        onPick = { key ->
            if (key == here) {
                RemotePhone.asking = null
                RemotePhone.here(ctx, pending.account, pending.itemId, pending.startMs)
            } else {
                scope.launch {
                    try {
                        core.remotePlay(key, pending.account, pending.itemId, pending.startMs)
                        RemotePhone.asking = null
                        nav.push(Route.Remote(key))
                    } catch (e: CoreException) {
                        error = e.message
                    }
                }
            }
        },
        onDismiss = { RemotePhone.asking = null },
        mark = { key ->
            androidx.compose.material3.Icon(
                if (key == here) Icons.Play else Icons.Tv,
                null,
                tint = Muted,
            )
        },
    )
    error?.let {
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { error = null },
            text = { Text(it) },
            confirmButton = { ActionButton(tr("Close"), { error = null }) },
            containerColor = be.alwyapps.watch.ui.Background,
        )
    }
}
