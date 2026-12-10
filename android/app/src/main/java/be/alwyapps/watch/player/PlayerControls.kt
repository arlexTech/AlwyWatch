// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.player

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.media3.common.C
import androidx.media3.common.Player
import androidx.media3.common.TrackSelectionOverride
import be.alwyapps.watch.together.people
import be.alwyapps.watch.ui.Accent
import be.alwyapps.watch.ui.I18n
import be.alwyapps.watch.ui.Icons
import be.alwyapps.watch.ui.LocalDimens
import be.alwyapps.watch.ui.Muted
import be.alwyapps.watch.ui.Subtle
import be.alwyapps.watch.ui.tr
import be.alwyapps.watch.ui.trn
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** Overlay state shared between the activity (keys, player events) and the Compose controls. */
class PlayerUi {
    private var shown by mutableStateOf(true)

    /** Controls shown. Hiding records when, so a Back pressed right after isn't taken as "leave". */
    var visible: Boolean
        get() = shown
        set(v) {
            if (shown && !v) hiddenAt = android.os.SystemClock.uptimeMillis()
            shown = v
        }

    /** Uptime (ms) the controls last hid. */
    var hiddenAt = 0L
        private set

    /** Hidden on purpose (Back, tap): no grace period, the next Back leaves. */
    fun dismiss() {
        shown = false
        hiddenAt = 0L
    }

    var tracksOpen by mutableStateOf(false)

    /** The subtitle look in use (the panel shows and changes it). */
    var subtitleLook by mutableStateOf(SubtitleLook())

    /** The playing item's subtitle and audio offsets (the panel shows and changes them). */
    var offsets by mutableStateOf(
        be.alwyapps.watch.core
            .SyncOffsets(0, 0),
    )

    /** Tunneled playback is on: the audio offset can't apply (the panel says so). */
    var tunneling by mutableStateOf(false)

    /**
     * Playing the server's conversion: the file's tracks and the ones it carries (its stream
     * has one audio track and burned-in subtitles, so the panel lists the file's and a pick
     * asks the server again). Null for direct play (the player's own tracks).
     */
    var serverTracks by mutableStateOf<ServerTracks?>(null)
    var title by mutableStateOf("")
    var subtitle by mutableStateOf("")
    var hasNext by mutableStateOf(false)
    var hasPrevious by mutableStateOf(false)

    /** Playing an episode: a missing previous or next one shows greyed (a movie has none). */
    var episode by mutableStateOf(false)

    /** "Skip intro", "Skip credits"… while inside a skippable segment, else null. */
    var skipLabel by mutableStateOf<String?>(null)

    /** A movie's suggestion (the next film of its saga, or one like it), else null. */
    var upNextMovie by mutableStateOf<be.alwyapps.watch.core.UpNextMovie?>(null)

    /** The core, for [upNextMovie]'s poster (the overlay is outside the app's screens). */
    var core: be.alwyapps.watch.core.AlwyWatch? = null

    /** A movie's last minutes (its credits): the controls show [upNextMovie] with its poster. */
    var movieEnding by mutableStateOf(false)

    /** Seconds before the next episode starts by itself (during the credits), else null. */
    var upNextIn by mutableStateOf<Int?>(null)

    /** The floating "Skip intro" / "Next episode" has been shown 10 s with the controls hidden. */
    var promptExpired by mutableStateOf(false)
    var playing by mutableStateOf(false)
    var buffering by mutableStateOf(true)

    /** In a picture-in-picture window: no controls at all (the system draws its own). */
    var pip by mutableStateOf(false)

    /** Last seconds of an episode with a next one: show the "Next episode" prompt. */
    var nearEnd by mutableStateOf(false)

    /** Watch together: the room (null: watching alone, nothing shown) and who is in it. */
    var togetherCode by mutableStateOf<String?>(null)
    var togetherMembers by mutableStateOf<List<be.alwyapps.watch.core.keep.TogetherMember>>(emptyList())

    /** Watching alone with an AlwyWatch server: "Watch together" opens a room with this title. */
    var canWatchTogether by mutableStateOf(false)

    /** A short line about the room ("Ana paused"), shown a few seconds even with hidden controls. */
    var togetherNote by mutableStateOf<String?>(null)

    /** The room waits before playing ("Waiting for Bo…"): shown as long as it lasts. */
    var togetherWaiting by mutableStateOf<String?>(null)

    /** "Watch together" pressed while watching alone: the room dialog over the paused video. */
    var roomDialog by mutableStateOf(false)

    /** Seeking with ←/→ while the controls are hidden: where it goes, and a counter per press. */
    var seekTarget by mutableStateOf<Long?>(null)
    var seekFlash by mutableIntStateOf(0)

    /** The quality menu; None for a downloaded file (nothing to convert). */
    var quality by mutableStateOf<QualityInfo?>(null)

    /**
     * The "+30" / "−10" bubble (double taps, remote, media keys): its side (true = forward)
     * and the seconds added up while presses follow each other, bumped once per press.
     */
    var seekBubble by mutableStateOf<Pair<Boolean, Int>?>(null)
    var seekBubbleN by mutableIntStateOf(0)
    private var seekBubbleAt = 0L

    /** Whether a press on that side now adds to the bubble shown (taps that follow a double tap). */
    fun seekBubbleActive(forward: Boolean) = seekBubble?.first == forward && android.os.SystemClock.uptimeMillis() - seekBubbleAt < SEEK_BUBBLE_MS

    fun bubble(
        forward: Boolean,
        seconds: Int,
    ) {
        val soFar = if (seekBubbleActive(forward)) seekBubble?.second ?: 0 else 0
        seekBubble = forward to soFar + seconds
        seekBubbleAt = android.os.SystemClock.uptimeMillis()
        seekBubbleN++
    }

    /** Paused after hours without the remote: "Are you still watching?". */
    var stillWatching by mutableStateOf(false)

    /** Bumped on every interaction: restarts the auto-hide timer. */
    var touch by mutableIntStateOf(0)

    fun poke() {
        visible = true
        touch++
    }
}

/** The quality menu: what plays now, the choices (original first), the size picked. */
data class QualityInfo(
    val label: String,
    val choices: List<be.alwyapps.watch.core.media.QualityChoice>,
    val chosen: be.alwyapps.watch.core.media.Quality?,
)

/** The file's streams and the selection the conversion was asked with. */
data class ServerTracks(
    val streams: List<be.alwyapps.watch.core.media.MediaStream>,
    val selection: be.alwyapps.watch.core.media.TrackSelection,
)

fun formatTime(ms: Long): String {
    val s = (ms / 1000).coerceAtLeast(0)
    val h = s / 3600
    val m = (s % 3600) / 60
    val sec = s % 60
    return if (h > 0) "%d:%02d:%02d".format(h, m, sec) else "%d:%02d".format(m, sec)
}

@Composable
fun PlayerOverlay(
    ui: PlayerUi,
    player: () -> Player?,
    onBack: () -> Unit,
    onNext: () -> Unit,
    onPrevious: () -> Unit,
    onSkip: () -> Unit,
    onPip: (() -> Unit)? = null,
    onLeaveTogether: () -> Unit = {},
    onStartTogether: () -> Unit = {},
    onTrackPicked: (Int, androidx.media3.common.Format?) -> Unit = { _, _ -> },
    onServerTrackPicked: (be.alwyapps.watch.core.media.StreamKind, Long?) -> Unit = { _, _ -> },
    onQualityPicked: (be.alwyapps.watch.core.media.Quality?) -> Unit = {},
    onSubtitleLook: (SubtitleLook) -> Unit = {},
    onOffsets: (be.alwyapps.watch.core.SyncOffsets) -> Unit = {},
    onStillWatching: () -> Unit = {},
    onCancelCountdown: () -> Unit = {},
    onToggleFill: () -> Unit = {},
) {
    if (ui.stillWatching && !ui.pip) {
        androidx.compose.material3.AlertDialog(
            // Back closes the question and leaves the film paused (it pressed play again).
            onDismissRequest = {
                ui.stillWatching = false
                ui.poke()
            },
            containerColor = be.alwyapps.watch.ui.Background,
            title = { Text(tr("Are you still watching?")) },
            text = { Text(ui.title, color = Muted) },
            confirmButton = {
                be.alwyapps.watch.ui
                    .ActionButton(tr("Continue"), onStillWatching, primary = true)
            },
            dismissButton = {
                be.alwyapps.watch.ui
                    .ActionButton(tr("Stop"), onBack)
            },
        )
    }
    if (ui.pip) return
    var roomDialog by remember { mutableStateOf(false) }
    if (roomDialog) {
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { roomDialog = false },
            containerColor = be.alwyapps.watch.ui.Background,
            title = { Text(tr("Watch together")) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(tr("Watching now"), color = Muted, style = MaterialTheme.typography.bodySmall)
                    for ((m, devices) in ui.togetherMembers.people()) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            be.alwyapps.watch.ui
                                .Avatar(m.avatar, m.name, m.userKey, 36.dp)
                            Text(
                                if (devices > 1) trn("{name} · {n} device", "{name} · {n} devices", devices, "name" to m.name) else m.name,
                                style = MaterialTheme.typography.titleMedium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                    Text(
                        tr("Play, pause and seeking follow everyone. Leaving is for good: you'd need a new invitation to come back."),
                        color = Muted,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            },
            confirmButton = {
                be.alwyapps.watch.ui
                    .ActionButton(tr("Close"), { roomDialog = false }, primary = true)
            },
            dismissButton = {
                be.alwyapps.watch.ui.ActionButton(tr("Leave"), {
                    roomDialog = false
                    onLeaveTogether()
                })
            },
        )
    }
    val tv = LocalDimens.current.isTv
    var position by remember { mutableLongStateOf(0L) }
    var duration by remember { mutableLongStateOf(0L) }
    var buffered by remember { mutableLongStateOf(0L) }
    // Positions refresh only while the controls are shown.
    LaunchedEffect(ui.visible) {
        while (ui.visible) {
            player()?.let {
                position = it.currentPosition
                duration = it.duration.coerceAtLeast(0)
                buffered = it.bufferedPosition
            }
            delay(250)
        }
    }
    // Auto-hide after 4 s without interaction while playing.
    LaunchedEffect(ui.touch, ui.playing, ui.tracksOpen) {
        if (ui.playing && !ui.tracksOpen) {
            delay(4000)
            ui.visible = false
        }
    }
    val playFocus = remember { FocusRequester() }
    val upNextFocus = remember { FocusRequester() }
    val tracksFocus = remember { FocusRequester() }
    // TV: the panel closed (Back or Close), the focus goes back to the button that opened it.
    var tracksWereOpen by remember { mutableStateOf(false) }
    LaunchedEffect(ui.tracksOpen) {
        if (ui.tracksOpen) {
            tracksWereOpen = true
        } else if (tracksWereOpen) {
            tracksWereOpen = false
            if (tv) runCatching { tracksFocus.requestFocus() }
        }
    }
    // Touch, in thirds as on the other apps (a slide up or down sets the brightness on the
    // left half, the sound on the right: SwipeLevels): a double tap on the left third goes back 10 s, on
    // the right third forward 30 s, on the middle one fills the screen or fits the picture
    // again (the phone's full screen). Each further tap on the same side soon after repeats
    // the jump, so taps add up (−10, −20…), counted in the bubble on that side.
    val seekByTap = { forward: Boolean ->
        player()?.let { p ->
            val step = if (forward) p.seekForwardIncrement else -p.seekBackIncrement
            val base = ui.seekTarget ?: p.currentPosition
            val dur = p.duration.takeIf { it > 0 } ?: Long.MAX_VALUE
            val target = (base + step).coerceIn(0, dur)
            ui.seekTarget = target
            p.seekTo(target)
            ui.seekFlash++
            ui.bubble(forward, (kotlin.math.abs(step) / 1000).toInt())
        }
    }
    val levels = remember { SwipeLevels() }
    val activity = androidx.compose.ui.platform.LocalContext.current as? android.app.Activity
    Box(
        Modifier
            .fillMaxSize()
            .swipeLevels(levels, activity, enabled = !tv && !ui.tracksOpen)
            .pointerInput(Unit) {
                detectTapGestures(
                    onDoubleTap = { o ->
                        when {
                            o.x < size.width / 3f -> seekByTap(false)
                            o.x > size.width * 2 / 3f -> seekByTap(true)
                            else -> onToggleFill()
                        }
                    },
                    onTap = { o ->
                        val side = o.x < size.width / 3f || o.x > size.width * 2 / 3f
                        val forward = o.x > size.width / 2
                        when {
                            side && ui.seekBubbleActive(forward) -> seekByTap(forward)
                            ui.visible -> ui.dismiss()
                            else -> ui.poke()
                        }
                    },
                )
            },
    ) {
        SeekBubble(ui)
        SwipeLevelBar(levels)
        AnimatedVisibility(ui.visible, enter = fadeIn(), exit = fadeOut()) {
            LaunchedEffect(Unit) { runCatching { playFocus.requestFocus() } }
            Box(Modifier.fillMaxSize()) {
                Box(
                    Modifier
                        .fillMaxSize()
                        .background(
                            Brush.verticalGradient(
                                0f to Color.Black.copy(alpha = 0.7f),
                                0.25f to Color.Transparent,
                                0.6f to Color.Transparent,
                                1f to Color.Black.copy(alpha = 0.85f),
                            ),
                        ),
                )
                Column(Modifier.fillMaxSize().safeDrawingPadding().padding(horizontal = if (tv) 56.dp else 20.dp, vertical = if (tv) 36.dp else 16.dp)) {
                    // Top: what is playing on the left; picture-in-picture and close on the right.
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Column(Modifier.weight(1f)) {
                            Text(
                                ui.title,
                                style = if (tv) MaterialTheme.typography.titleSmall else MaterialTheme.typography.titleMedium,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            if (ui.subtitle.isNotEmpty()) {
                                Text(ui.subtitle, style = MaterialTheme.typography.bodySmall, color = Muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                        if (!tv) {
                            onPip?.let { RoundButton(Icons.PictureInPicture, tr("Picture in picture"), it, size = 44) }
                            RoundButton(Icons.Close, tr("Close"), onBack, size = 44)
                        }
                    }
                    Spacer(Modifier.weight(1f))
                    // Center transport (also the D-pad home position).
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(if (tv) 28.dp else 36.dp, Alignment.CenterHorizontally),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        val small = if (tv) 44 else 52
                        // An empty slot when there is none, so play/pause stays in the middle.
                        if (ui.hasPrevious) {
                            RoundButton(Icons.SkipPrevious, tr("Previous episode"), onPrevious, size = small)
                        } else if (ui.episode) {
                            DimmedButton(Icons.SkipPrevious, tr("Previous episode"), small)
                        } else {
                            Spacer(Modifier.size(small.dp))
                        }
                        // No −10 s / +30 s buttons: ←/→ seek on TV, a double tap on the left or
                        // right half of the picture does on touch screens.
                        RoundButton(
                            if (ui.playing) Icons.PauseFilled else Icons.Play,
                            if (ui.playing) tr("Pause") else tr("Play"),
                            {
                                player()?.let { if (it.isPlaying) it.pause() else it.play() }
                                ui.poke()
                            },
                            size = if (tv) 60 else 72,
                            modifier = Modifier.focusRequester(playFocus),
                            emphasized = true,
                            loading = ui.buffering,
                        )
                        if (ui.hasNext) {
                            RoundButton(Icons.SkipNext, tr("Next episode"), onNext, size = small)
                        } else if (ui.episode) {
                            DimmedButton(Icons.SkipNext, tr("Next episode"), small)
                        } else {
                            Spacer(Modifier.size(small.dp))
                        }
                    }
                    Spacer(Modifier.weight(1f))
                    // A movie ending (its credits): what to watch next, with its poster, in place of
                    // "Skip credits" (which would only end it).
                    val core = ui.core
                    val suggestion = ui.upNextMovie?.takeIf { ui.movieEnding && core != null }
                    if (suggestion != null && core != null) {
                        Row(Modifier.fillMaxWidth().padding(bottom = 12.dp), horizontalArrangement = Arrangement.End) {
                            androidx.compose.runtime.CompositionLocalProvider(be.alwyapps.watch.ui.LocalCore provides core) {
                                be.alwyapps.watch.ui
                                    .UpNextCard(suggestion, onNext, Modifier.focusRequester(upNextFocus))
                            }
                            // Takes the focus from Play/Pause when it shows (after it, in the
                            // tree): OK on a remote starts it, ↑/← go back to the buttons.
                            LaunchedEffect(Unit) { runCatching { upNextFocus.requestFocus() } }
                        }
                    }
                    // "Skip intro" / "Next episode": above the seek bar, at the right (where it
                    // floats when the controls hide). Same place on every platform.
                    val upNext = ui.nearEnd
                    val skip = ui.skipLabel
                    if (suggestion == null && (upNext || skip != null)) {
                        Row(Modifier.fillMaxWidth().padding(bottom = 12.dp), horizontalArrangement = Arrangement.End) {
                            if (upNext) {
                                PillButton(Icons.SkipNext, ui.nextLabel(), onNext)
                            } else if (skip != null) {
                                PillButton(Icons.SkipNext, skip, onSkip)
                            }
                        }
                    }
                    // Bottom: seek bar, times, extra actions.
                    SeekBar(position, buffered, duration, player()?.seekBackIncrement ?: 10_000L, player()?.seekForwardIncrement ?: 10_000L, onSeek = {
                        player()?.seekTo(it)
                        position = it
                        ui.poke()
                    })
                    Row(Modifier.fillMaxWidth().padding(top = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(
                            "${formatTime(position)}  /  ${formatTime(duration)}",
                            style = MaterialTheme.typography.bodySmall,
                            color = Muted,
                        )
                        if (duration > 0) {
                            Text(
                                "  ·  " +
                                    tr(
                                        "ends at {time}",
                                        "time" to
                                            java.text.DateFormat
                                                .getTimeInstance(java.text.DateFormat.SHORT, java.util.Locale.forLanguageTag(I18n.language))
                                                .format(java.util.Date(System.currentTimeMillis() + duration - position)),
                                    ),
                                style = MaterialTheme.typography.bodySmall,
                                color = Subtle,
                            )
                        }
                        Spacer(Modifier.weight(1f))
                        // Only in a room (started from the title's page): nothing while watching alone.
                        if (ui.togetherCode != null) {
                            val n = ui.togetherMembers.people().size
                            PillButton(
                                be.alwyapps.watch.ui.Icons.Group,
                                if (n <= 1) tr("Only you so far") else trn("{count} watching", "{count} watching", n, "count" to n),
                                {
                                    roomDialog = true
                                    ui.poke()
                                },
                            )
                            Spacer(Modifier.width(10.dp))
                        } else if (ui.canWatchTogether) {
                            PillButton(be.alwyapps.watch.ui.Icons.Group, tr("Watch together"), onStartTogether)
                            Spacer(Modifier.width(10.dp))
                        }
                        PillButton(Icons.Subtitles, tr("Audio, subtitles & quality"), {
                            ui.tracksOpen = true
                            ui.poke()
                        }, Modifier.focusRequester(tracksFocus))
                    }
                }
            }
        }
        // Controls hidden: "Skip intro" / "Next episode" float bottom right and take the focus (OK),
        // for 10 s (the controls still have them; a running countdown stays).
        val promptKey = if (ui.nearEnd) "next" else ui.skipLabel
        LaunchedEffect(promptKey) {
            ui.promptExpired = false
            if (promptKey != null) {
                delay(10_000)
                ui.promptExpired = true
            }
        }
        val prompt =
            when {
                ui.visible || ui.tracksOpen -> null
                ui.promptExpired && ui.upNextIn == null -> null
                ui.nearEnd -> ui.nextLabel()
                else -> ui.skipLabel
            }
        AnimatedVisibility(
            prompt != null,
            Modifier.align(Alignment.BottomEnd).safeDrawingPadding().padding(if (tv) 48.dp else 24.dp),
            enter = fadeIn() + slideInHorizontally { it / 2 },
            exit = fadeOut(),
        ) {
            val focus = remember { FocusRequester() }
            val label = prompt ?: return@AnimatedVisibility
            // Not on every second of the countdown: focus moved to "Keep watching" must stay there.
            LaunchedEffect(if (ui.nearEnd) "next${ui.upNextIn == null}" else label) { runCatching { focus.requestFocus() } }
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                // A running countdown: a visible way to stay on this episode (Back does it too).
                if (ui.nearEnd && ui.upNextIn != null) PillButton(Icons.Close, tr("Keep watching"), onCancelCountdown)
                Box(Modifier.focusRequester(focus)) {
                    if (ui.nearEnd) {
                        PillButton(Icons.SkipNext, label, onNext)
                    } else {
                        PillButton(Icons.SkipNext, label, onSkip)
                    }
                }
            }
        }
        // Hidden controls, ←/→: a slim bar with the time, gone 2 s after the last press.
        val flash = ui.seekFlash
        LaunchedEffect(flash) {
            if (flash > 0) {
                delay(2000)
                ui.seekTarget = null
            }
        }
        val seekTo = ui.seekTarget
        if (seekTo != null && !ui.visible) {
            val dur = player()?.duration?.takeIf { it > 0 } ?: 0L
            Column(
                Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .background(Brush.verticalGradient(0f to Color.Transparent, 1f to Color.Black.copy(alpha = 0.7f)))
                    .padding(horizontal = if (tv) 56.dp else 20.dp, vertical = if (tv) 28.dp else 16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    "${formatTime(seekTo)}  /  ${formatTime(dur)}",
                    style = MaterialTheme.typography.bodySmall,
                    color = Color.White,
                )
                Box(
                    Modifier
                        .fillMaxWidth()
                        .height(4.dp)
                        .clip(RoundedCornerShape(2.dp))
                        .background(Color.White.copy(alpha = 0.25f)),
                ) {
                    Box(
                        Modifier
                            .fillMaxWidth(if (dur > 0) (seekTo.toFloat() / dur).coerceIn(0f, 1f) else 0f)
                            .height(4.dp)
                            .background(be.alwyapps.watch.ui.Accent),
                    )
                }
            }
        }
        // What the room just did, for a few seconds, controls shown or not.
        val note = ui.togetherNote
        LaunchedEffect(note) {
            if (note != null) {
                delay(4000)
                if (ui.togetherNote == note) ui.togetherNote = null
            }
        }
        val waiting = ui.togetherWaiting
        AnimatedVisibility(
            !note.isNullOrEmpty() || !waiting.isNullOrEmpty(),
            Modifier.align(Alignment.TopCenter).safeDrawingPadding().padding(top = if (tv) 28.dp else 16.dp),
            enter = fadeIn(),
            exit = fadeOut(),
        ) {
            Row(
                Modifier
                    .clip(RoundedCornerShape(50))
                    .background(Color.Black.copy(alpha = 0.7f))
                    .padding(horizontal = 16.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                androidx.compose.material3.Icon(be.alwyapps.watch.ui.Icons.Group, null, Modifier.size(16.dp), tint = Color.White)
                Text(waiting ?: note ?: "", style = MaterialTheme.typography.bodySmall, color = Color.White)
            }
        }
        // With the controls open, loading is the ring around play/pause instead (no overlap).
        if (ui.buffering && !ui.visible) {
            Box(
                Modifier
                    .align(Alignment.Center)
                    .size(56.dp)
                    .clip(RoundedCornerShape(50))
                    .background(Color.Black.copy(alpha = 0.4f)),
                contentAlignment = Alignment.Center,
            ) {
                androidx.compose.material3.CircularProgressIndicator(Modifier.size(32.dp), color = Color.White, strokeWidth = 3.dp)
            }
        }
        // Open: a tap anywhere outside the panel closes it (and does nothing else).
        if (ui.tracksOpen) {
            Box(
                Modifier
                    .fillMaxSize()
                    // Touch only: ← from a track row must not land on this invisible layer.
                    .focusProperties { canFocus = false }
                    .clickable(
                        interactionSource =
                            remember {
                                androidx.compose.foundation.interaction
                                    .MutableInteractionSource()
                            },
                        indication = null,
                    ) {
                        ui.tracksOpen = false
                        ui.poke()
                    },
            )
        }
        AnimatedVisibility(
            ui.tracksOpen,
            Modifier.align(Alignment.CenterEnd),
            enter = slideInHorizontally { it } + fadeIn(),
            exit = slideOutHorizontally { it } + fadeOut(),
        ) {
            val close = {
                ui.tracksOpen = false
                ui.poke()
            }
            val server = ui.serverTracks
            if (server != null) {
                ServerTracksPanel(
                    server,
                    ui.quality,
                    ui.offsets,
                    ui.tunneling,
                    onPicked = onServerTrackPicked,
                    onQuality = onQualityPicked,
                    onOffsets = onOffsets,
                    onClose = close,
                )
            } else {
                TracksPanel(
                    player,
                    ui.quality,
                    ui.subtitleLook,
                    ui.offsets,
                    ui.tunneling,
                    onPicked = onTrackPicked,
                    onQuality = onQualityPicked,
                    onLook = onSubtitleLook,
                    onOffsets = onOffsets,
                    onClose = close,
                )
            }
        }
    }
}

@Composable
private fun RoundButton(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit,
    size: Int,
    modifier: Modifier = Modifier,
    emphasized: Boolean = false,
    /** Loading: a spinning ring around the button. */
    loading: Boolean = false,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val bg =
        when {
            focused -> Color.White
            emphasized -> Color.White.copy(alpha = 0.22f)
            else -> Color.Transparent
        }
    Box(
        modifier
            .size(size.dp)
            .clip(RoundedCornerShape(50))
            .background(bg)
            .clickable(interactionSource = interaction, indication = null, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, label, Modifier.size((size * 0.5f).dp), tint = if (focused) Color.Black else Color.White)
        if (loading) {
            androidx.compose.material3.CircularProgressIndicator(
                Modifier.fillMaxSize(),
                color = if (focused) Color.Black.copy(alpha = 0.6f) else Color.White,
                strokeWidth = 3.dp,
            )
        }
    }
}

/** A button with nothing to do (no previous or next episode): greyed, never focused. */
@Composable
private fun DimmedButton(
    icon: ImageVector,
    label: String,
    size: Int,
) {
    Box(Modifier.size(size.dp), contentAlignment = Alignment.Center) {
        Icon(icon, label, Modifier.size((size * 0.5f).dp), tint = Color.White.copy(alpha = 0.3f))
    }
}

@Composable
private fun PillButton(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Row(
        modifier
            .clip(RoundedCornerShape(50))
            .background(if (focused) Color.White else Color.White.copy(alpha = 0.16f))
            .clickable(interactionSource = interaction, indication = null, onClick = onClick)
            .padding(horizontal = 16.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        val fg = if (focused) Color.Black else Color.White
        Icon(icon, null, Modifier.size(18.dp), tint = fg)
        Text(label, style = MaterialTheme.typography.labelMedium, color = fg)
    }
}

/**
 * Thin seek bar: tap/drag on touch screens; on TV it takes focus and ←/→ move by 10 s
 * (holding the key accelerates).
 */
@Composable
private fun SeekBar(
    position: Long,
    buffered: Long,
    duration: Long,
    backMs: Long,
    forwardMs: Long,
    onSeek: (Long) -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    var width by remember { mutableFloatStateOf(1f) }
    var repeat by remember { mutableIntStateOf(0) }
    val frac = if (duration > 0) (position.toFloat() / duration).coerceIn(0f, 1f) else 0f
    val buf = if (duration > 0) (buffered.toFloat() / duration).coerceIn(0f, 1f) else 0f
    Box(
        Modifier
            .fillMaxWidth()
            .height(28.dp)
            .onSizeChanged { width = it.width.toFloat().coerceAtLeast(1f) }
            .pointerInput(duration) {
                detectTapGestures { o -> if (duration > 0) onSeek((o.x / width * duration).toLong()) }
            }.onKeyEvent {
                if (it.type == KeyEventType.KeyUp) {
                    repeat = 0
                    return@onKeyEvent false
                }
                // The Skip back / Skip forward settings, faster while the key is held.
                val speed = 1 + repeat / 8
                when (it.key) {
                    Key.DirectionRight -> {
                        repeat++
                        onSeek((position + forwardMs * speed).coerceAtMost(duration))
                        true
                    }
                    Key.DirectionLeft -> {
                        repeat++
                        onSeek((position - backMs * speed).coerceAtLeast(0))
                        true
                    }
                    else -> false
                }
            }.focusable(interactionSource = interaction),
        contentAlignment = Alignment.CenterStart,
    ) {
        val h = if (focused) 8.dp else 5.dp
        Box(
            Modifier
                .fillMaxWidth()
                .height(h)
                .clip(RoundedCornerShape(50))
                .background(Color.White.copy(alpha = 0.2f)),
        )
        Box(
            Modifier
                .fillMaxWidth(buf)
                .height(h)
                .clip(RoundedCornerShape(50))
                .background(Color.White.copy(alpha = 0.3f)),
        )
        Box(
            Modifier
                .fillMaxWidth(frac)
                .height(h)
                .clip(RoundedCornerShape(50))
                .background(Accent),
        )
        // Thumb.
        Box(
            Modifier
                .fillMaxWidth(frac)
                .height(28.dp),
            contentAlignment = Alignment.CenterEnd,
        ) {
            Box(
                Modifier
                    .size(if (focused) 20.dp else 14.dp)
                    .clip(RoundedCornerShape(50))
                    .background(Color.White)
                    .then(if (focused) Modifier.border(3.dp, Accent, RoundedCornerShape(50)) else Modifier),
            )
        }
    }
}

/** Audio and subtitle tracks of the current media, selectable. */
@Composable
private fun TracksPanel(
    player: () -> Player?,
    quality: QualityInfo?,
    look: SubtitleLook,
    offsets: be.alwyapps.watch.core.SyncOffsets,
    tunneling: Boolean,
    onPicked: (Int, androidx.media3.common.Format?) -> Unit,
    onQuality: (be.alwyapps.watch.core.media.Quality?) -> Unit,
    onLook: (SubtitleLook) -> Unit,
    onOffsets: (be.alwyapps.watch.core.SyncOffsets) -> Unit,
    onClose: () -> Unit,
) {
    val p = player() ?: return
    var version by remember { mutableIntStateOf(0) }
    // The player applies a selection asynchronously: redraw when its tracks actually change
    // (reading them right after a pick showed the previous one).
    androidx.compose.runtime.DisposableEffect(p) {
        val l =
            object : Player.Listener {
                override fun onTracksChanged(t: androidx.media3.common.Tracks) {
                    version++
                }
            }
        p.addListener(l)
        onDispose { p.removeListener(l) }
    }
    val tracks = remember(version) { p.currentTracks }
    val firstFocus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { firstFocus.requestFocus() } }

    fun select(
        type: Int,
        group: androidx.media3.common.Tracks.Group?,
        index: Int,
    ) {
        val b = p.trackSelectionParameters.buildUpon()
        if (group == null) {
            b.setTrackTypeDisabled(type, true)
        } else {
            b.setTrackTypeDisabled(type, false).setOverrideForType(TrackSelectionOverride(group.mediaTrackGroup, index))
        }
        p.trackSelectionParameters = b.build()
        version++
        onPicked(type, group?.getTrackFormat(index))
    }

    data class Option(
        val label: String,
        val selected: Boolean,
        val pick: () -> Unit,
    )

    fun options(type: Int): List<Option> {
        val out = mutableListOf<Option>()
        for (g in tracks.groups.filter { it.type == type }) {
            for (i in 0 until g.length) {
                if (!g.isTrackSupported(i)) continue
                val f = g.getTrackFormat(i)
                val label = trackLabel(f, type, i)
                out += Option(label, g.isTrackSelected(i)) { select(type, g, i) }
            }
        }
        return out
    }
    val audio = options(C.TRACK_TYPE_AUDIO)
    val subs = options(C.TRACK_TYPE_TEXT)
    val subsOff = p.trackSelectionParameters.disabledTrackTypes.contains(C.TRACK_TYPE_TEXT) || subs.none { it.selected }
    Column(
        Modifier
            .fillMaxHeight()
            .width(if (LocalDimens.current.isTv) 340.dp else 320.dp)
            .background(Color(0xF2111116))
            // Taps on the panel itself stay here (the layer behind closes it).
            .pointerInput(Unit) { detectTapGestures { } }
            .safeDrawingPadding()
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(tr("Audio, subtitles & quality"), Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
            RoundButton(Icons.Close, tr("Close"), onClose, size = 36)
        }
        LazyColumn(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            item { Section(tr("Audio")) }
            items(audio.withIndex().toList()) { (i, o) -> TrackRow(o.label, o.selected, o.pick, if (i == 0) Modifier.focusRequester(firstFocus) else Modifier) }
            item { Section(tr("Subtitles")) }
            item { TrackRow(tr("Off"), subsOff, { select(C.TRACK_TYPE_TEXT, null, 0) }) }
            items(subs) { o -> TrackRow(o.label, o.selected && !subsOff, o.pick) }
            // Only with subtitles to look at (the server's conversion burns them in: not there).
            if (subs.isNotEmpty()) subtitleLookItems(look, onLook)
            timingItems(offsets, showSubtitle = !subsOff, tunneling, onOffsets)
            qualityItems(quality, onQuality)
        }
    }
}

/** A track's name in the menus (and on a phone's remote): language or title, channels, format. */
fun trackLabel(
    f: androidx.media3.common.Format,
    type: Int,
    i: Int,
): String =
    listOfNotNull(
        // The language, then the file's own name for the track when it says something more
        // ("French (full)", "English (forced)"): a name alone left two "full" tracks alike.
        run {
            val lang = languageName(f.language?.takeIf { it != "und" })
            val label = f.label?.takeIf { it.isNotBlank() }
            when {
                lang != null && label != null && !label.contains(lang, ignoreCase = true) -> "$lang ($label)"
                else -> label ?: lang
            }
        },
        if (type == C.TRACK_TYPE_AUDIO && f.channelCount > 0) {
            when (f.channelCount) {
                1 -> tr("Mono")
                2 -> tr("Stereo")
                6 -> "5.1"
                8 -> "7.1"
                else -> tr("{count} ch", "count" to f.channelCount)
            }
        } else {
            null
        },
        // Media3 converts subtitles to "x-media3-cues" while extracting; the original format is in codecs.
        friendlyFormat(if (f.sampleMimeType == "application/x-media3-cues") f.codecs else f.sampleMimeType ?: f.codecs),
    ).joinToString(" · ").ifEmpty { tr("Track {number}", "number" to i + 1) }

/**
 * A file's stream in the conversion's menus (and on a phone's remote), built like the detail
 * page's in the app's language; the server's display title (in the server's language) only when
 * nothing better is known.
 */
fun streamLabel(s: be.alwyapps.watch.core.media.MediaStream): String =
    when (s.kind) {
        be.alwyapps.watch.core.media.StreamKind.AUDIO ->
            be.alwyapps.watch.ui.screens
                .audioLabel(s)
        be.alwyapps.watch.core.media.StreamKind.SUBTITLE ->
            be.alwyapps.watch.ui.screens
                .subtitleLabel(s)
        else -> null
    }?.takeIf { it.isNotBlank() && languageName(s.language) != null }
        ?: s.displayTitle
        ?: listOfNotNull(s.title ?: languageName(s.language), s.codec.uppercase().ifEmpty { null }).joinToString(" · ")

/** The conversion's choice among the file's streams; a pick restarts it with the new tracks. */
@Composable
private fun ServerTracksPanel(
    tracks: ServerTracks,
    quality: QualityInfo?,
    offsets: be.alwyapps.watch.core.SyncOffsets,
    tunneling: Boolean,
    onPicked: (be.alwyapps.watch.core.media.StreamKind, Long?) -> Unit,
    onQuality: (be.alwyapps.watch.core.media.Quality?) -> Unit,
    onOffsets: (be.alwyapps.watch.core.SyncOffsets) -> Unit,
    onClose: () -> Unit,
) {
    val firstFocus = remember { FocusRequester() }
    LaunchedEffect(Unit) { runCatching { firstFocus.requestFocus() } }
    val audio = tracks.streams.filter { it.kind == be.alwyapps.watch.core.media.StreamKind.AUDIO }
    val subs = tracks.streams.filter { it.kind == be.alwyapps.watch.core.media.StreamKind.SUBTITLE }
    val sel = tracks.selection
    // Nothing chosen for the audio: the server's default stream plays.
    val audioNow = sel.audioIndex ?: audio.firstOrNull { it.isDefault }?.index ?: audio.firstOrNull()?.index
    val subNow = (sel.subtitle as? be.alwyapps.watch.core.media.SubtitleSelection.Stream)?.index

    fun label(s: be.alwyapps.watch.core.media.MediaStream): String = streamLabel(s)
    Column(
        Modifier
            .fillMaxHeight()
            .width(if (LocalDimens.current.isTv) 340.dp else 320.dp)
            .background(Color(0xF2111116))
            .pointerInput(Unit) { detectTapGestures { } }
            .safeDrawingPadding()
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(tr("Audio, subtitles & quality"), Modifier.weight(1f), style = MaterialTheme.typography.titleSmall)
            RoundButton(Icons.Close, tr("Close"), onClose, size = 36)
        }
        Text(tr("Converted by the server: changing a track restarts the stream"), style = MaterialTheme.typography.labelSmall, color = Subtle)
        LazyColumn(verticalArrangement = Arrangement.spacedBy(4.dp)) {
            item { Section(tr("Audio")) }
            items(audio.withIndex().toList()) { (i, s) ->
                TrackRow(
                    label(s),
                    s.index == audioNow,
                    { if (s.index != audioNow) onPicked(s.kind, s.index) },
                    if (i == 0) Modifier.focusRequester(firstFocus) else Modifier,
                )
            }
            item { Section(tr("Subtitles")) }
            item { TrackRow(tr("Off"), subNow == null, { if (subNow != null) onPicked(be.alwyapps.watch.core.media.StreamKind.SUBTITLE, null) }) }
            items(subs) { s -> TrackRow(label(s), s.index == subNow, { if (s.index != subNow) onPicked(s.kind, s.index) }) }
            // Burned into the picture by the server: only the sound can be moved.
            timingItems(offsets, showSubtitle = false, tunneling, onOffsets)
            qualityItems(quality, onQuality)
        }
    }
}

/**
 * Subtitle look (the settings screen's, synced): the choices shown as chips, the box and the
 * raised position as switches; the playing video shows a change at once.
 */
private fun androidx.compose.foundation.lazy.LazyListScope.subtitleLookItems(
    look: SubtitleLook,
    onLook: (SubtitleLook) -> Unit,
) {
    item { Section(tr("Subtitle look")) }
    item {
        ChipsRow(
            tr("Size"),
            listOf("small" to tr("Small"), "normal" to tr("Normal"), "large" to tr("Large"), "huge" to tr("Huge")),
            look.size.takeIf { it in SubtitleLook.SIZES } ?: "normal",
        ) { onLook(look.copy(size = it)) }
    }
    item {
        ChipsRow(tr("Colour"), listOf("white" to tr("White"), "yellow" to tr("Yellow")), if (look.color == "yellow") "yellow" else "white") {
            onLook(look.copy(color = it))
        }
    }
    item { SwitchRow(tr("Background box"), look.background) { onLook(look.copy(background = it)) } }
    item { SwitchRow(tr("Raise subtitles"), look.raised) { onLook(look.copy(raised = it)) } }
}

/**
 * Timing: the subtitle offset (when subtitles show and are not burned in) and the audio offset
 * (not with tunneling), each a stepper of 50 ms; applied at once.
 */
private fun androidx.compose.foundation.lazy.LazyListScope.timingItems(
    offsets: be.alwyapps.watch.core.SyncOffsets,
    showSubtitle: Boolean,
    tunneling: Boolean,
    onOffsets: (be.alwyapps.watch.core.SyncOffsets) -> Unit,
) {
    item { Section(tr("Timing")) }
    if (showSubtitle) {
        item {
            OffsetRow(tr("Subtitle offset"), tr("+ shows them later"), offsets.subtitleMs, enabled = true) {
                onOffsets(offsets.copy(subtitleMs = it))
            }
        }
    }
    item {
        OffsetRow(
            tr("Audio offset"),
            if (tunneling) tr("Not available with tunneled playback: turn it off in Settings → Playback") else tr("+ plays the sound later"),
            offsets.audioMs,
            enabled = !tunneling,
        ) { onOffsets(offsets.copy(audioMs = it)) }
    }
}

/** "+150 ms", "0 ms", "−1.25 s" (the app's decimal separator). */
fun offsetLabel(ms: Int): String {
    val sign =
        when {
            ms > 0 -> "+"
            ms < 0 -> "\u2212"
            else -> ""
        }
    val a = kotlin.math.abs(ms)
    if (a < 1000) return sign + tr("{n} ms", "n" to a)
    val f =
        java.text.NumberFormat
            .getNumberInstance()
            .apply { maximumFractionDigits = 2 }
    return sign + tr("{n} s", "n" to f.format(a / 1000.0))
}

/**
 * An offset: its name and value, − and + (OK held repeats on a remote), and Reset when not
 * zero. Disabled: dimmed, no buttons, [hint] saying why.
 */
@Composable
internal fun OffsetRow(
    label: String,
    hint: String,
    ms: Int,
    enabled: Boolean,
    onChange: (Int) -> Unit,
) {
    val plusFocus = remember { FocusRequester() }
    val current by androidx.compose.runtime.rememberUpdatedState(ms)
    val change by androidx.compose.runtime.rememberUpdatedState(onChange)

    fun step(by: Int) {
        val next = (current + by).coerceIn(-MAX_OFFSET_MS, MAX_OFFSET_MS)
        if (next != current) change(next)
    }
    // Disabled, the row itself takes the focus: a remote still scrolls to it and reads why.
    val rowInteraction = remember { MutableInteractionSource() }
    val rowFocused by rowInteraction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(12.dp)
    Column(
        Modifier
            .fillMaxWidth()
            .then(
                if (enabled) {
                    Modifier
                } else {
                    Modifier
                        .clip(shape)
                        .then(if (rowFocused) Modifier.border(2.dp, Color.White, shape) else Modifier)
                        .focusable(interactionSource = rowInteraction)
                },
            ).padding(horizontal = 12.dp, vertical = 4.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Row(Modifier.graphicsLayer { alpha = if (enabled) 1f else 0.5f }, verticalAlignment = Alignment.CenterVertically) {
            Text(label, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall, color = Color.White)
            if (enabled) Text(offsetLabel(ms), style = MaterialTheme.typography.bodySmall, color = if (ms == 0) Muted else Accent)
        }
        if (enabled) {
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalAlignment = Alignment.CenterVertically) {
                StepButton("\u2212", tr("Earlier"), ms > -MAX_OFFSET_MS, { step(-OFFSET_STEP_MS) }, Modifier.weight(1f))
                StepButton("+", tr("Later"), ms < MAX_OFFSET_MS, { step(OFFSET_STEP_MS) }, Modifier.weight(1f).focusRequester(plusFocus))
                if (ms != 0) {
                    PanelChip(
                        tr("Reset"),
                        false,
                        {
                            // The focused Reset goes away: the focus moves to + first, not off the panel.
                            runCatching { plusFocus.requestFocus() }
                            change(0)
                        },
                        Modifier.weight(1.4f),
                    )
                }
            }
        }
        Text(hint, style = MaterialTheme.typography.labelSmall, color = Subtle)
    }
}

/**
 * − or + of [OffsetRow]: a tap steps once; OK on a remote steps on every key repeat while held.
 * At the limit it stays focusable (dimmed) so the focus doesn't jump away.
 */
@Composable
private fun StepButton(
    glyph: String,
    description: String,
    active: Boolean,
    onStep: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(50)
    Box(
        modifier
            .clip(shape)
            .background(if (focused) Color.White.copy(alpha = 0.3f) else Color.White.copy(alpha = 0.12f))
            .then(if (focused) Modifier.border(2.dp, Color.White, shape) else Modifier)
            .onPreviewKeyEvent { e ->
                val ok = e.key == Key.DirectionCenter || e.key == Key.Enter || e.key == Key.NumPadEnter
                if (!ok) return@onPreviewKeyEvent false
                // Each key down (the first and the held repeats) steps; the release does nothing.
                if (e.type == KeyEventType.KeyDown) onStep()
                true
            }.semantics { contentDescription = description }
            .clickable(interactionSource = interaction, indication = null, onClick = onStep)
            .padding(vertical = 5.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            glyph,
            color = if (active) Color.White else Muted,
            style = MaterialTheme.typography.titleMedium,
        )
    }
}

/** Quality: what plays now, then the original and the sizes the server converts to. */
private fun androidx.compose.foundation.lazy.LazyListScope.qualityItems(
    quality: QualityInfo?,
    onQuality: (be.alwyapps.watch.core.media.Quality?) -> Unit,
) {
    quality ?: return
    item { Section(tr("Quality")) }
    item {
        Text(
            tr("Now: {quality}", "quality" to quality.label),
            Modifier.padding(horizontal = 12.dp, vertical = 2.dp),
            style = MaterialTheme.typography.labelSmall,
            color = Muted,
        )
    }
    items(quality.choices) { c -> TrackRow(c.label, c.quality == quality.chosen, { onQuality(c.quality) }) }
}

@Composable
private fun Section(title: String) {
    Text(title.uppercase(), Modifier.padding(top = 14.dp, bottom = 4.dp), style = MaterialTheme.typography.labelSmall, color = Subtle)
}

@Composable
private fun TrackRow(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Row(
        modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(if (focused) Color.White else Color.Transparent)
            .clickable(interactionSource = interaction, indication = null, onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        val fg = if (focused) Color.Black else Color.White
        Text(label, Modifier.weight(1f), color = fg, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
        if (selected) Icon(Icons.Check, tr("Selected"), Modifier.size(18.dp), tint = if (focused) Color.Black else Accent)
    }
}

/** A setting in the panel with a few values: its name, then every choice as a chip (←/→, OK). */
@Composable
private fun ChipsRow(
    label: String,
    options: List<Pair<String, String>>,
    value: String,
    onPick: (String) -> Unit,
) {
    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(label, style = MaterialTheme.typography.bodySmall, color = Color.White)
        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for ((v, name) in options) PanelChip(name, v == value, { if (v != value) onPick(v) }, Modifier.weight(1f))
        }
    }
}

/** A chip of [ChipsRow]: the chosen one filled with the accent, the focused one outlined in white. */
@Composable
private fun PanelChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(50)
    Box(
        modifier
            .clip(shape)
            .background(
                when {
                    selected -> Accent
                    focused -> Color.White.copy(alpha = 0.3f)
                    else -> Color.White.copy(alpha = 0.12f)
                },
            ).then(if (focused) Modifier.border(2.dp, Color.White, shape) else Modifier)
            .clickable(interactionSource = interaction, indication = null, onClick = onClick)
            .padding(horizontal = 6.dp, vertical = 7.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            color = if (selected) Color.Black else Color.White,
            style = MaterialTheme.typography.labelMedium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** An on/off setting in the panel: its name and the settings' switch; OK flips it. */
@Composable
private fun SwitchRow(
    label: String,
    checked: Boolean,
    onChange: (Boolean) -> Unit,
) {
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    Row(
        Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(if (focused) Color.White else Color.Transparent)
            .clickable(interactionSource = interaction, indication = null, onClick = { onChange(!checked) })
            .padding(horizontal = 12.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            label,
            Modifier.weight(1f),
            color = if (focused) Color.Black else Color.White,
            style = MaterialTheme.typography.bodySmall,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        be.alwyapps.watch.ui
            .Switch(checked)
    }
}

/** "Dolby Digital+", "TrueHD", "SRT"… instead of MIME types. */
private fun friendlyFormat(mime: String?): String? {
    val m = mime?.lowercase() ?: return null
    return when {
        "eac3-joc" in m -> "Dolby Atmos"
        "eac3" in m || "ec-3" in m -> "Dolby Digital+"
        "ac3" in m || "ac-3" in m -> "Dolby Digital"
        "truehd" in m -> "TrueHD"
        "dts" in m -> if ("hd" in m) "DTS-HD" else "DTS"
        "mp4a" in m || "aac" in m -> "AAC"
        "opus" in m -> "Opus"
        "flac" in m -> "FLAC"
        "vorbis" in m -> "Vorbis"
        "mpeg" in m && "audio" in m -> "MP3"
        "subrip" in m -> "SRT"
        "ssa" in m || "ass" in m -> "ASS"
        "pgs" in m -> "PGS"
        "vtt" in m -> "WebVTT"
        "ttml" in m -> "TTML"
        "dvb" in m -> "DVB"
        "vobsub" in m || "dvd" in m -> "VobSub"
        "raw" in m -> null
        else -> m.substringAfterLast('/').uppercase()
    }
}

/** How long a seek bubble stays, and presses on its side keep adding to it. */
private const val SEEK_BUBBLE_MS = 900L

/**
 * "+30" / "−10" on the side seeked to, under an arrow that turns once per press, fading
 * quickly; presses that follow each other add up (+30, +60…).
 */
@Composable
private fun SeekBubble(ui: PlayerUi) {
    val (forward, seconds) = ui.seekBubble ?: return
    var shown by remember { mutableStateOf(false) }
    val spin =
        remember {
            androidx.compose.animation.core
                .Animatable(0f)
        }
    LaunchedEffect(ui.seekBubbleN) {
        if (ui.seekBubbleN == 0) return@LaunchedEffect
        shown = true
        launch {
            spin.snapTo(0f)
            spin.animateTo(
                if (forward) 360f else -360f,
                androidx.compose.animation.core
                    .tween(450),
            )
        }
        delay(SEEK_BUBBLE_MS - 250)
        shown = false
    }
    val alpha by androidx.compose.animation.core.animateFloatAsState(
        if (shown) 1f else 0f,
        androidx.compose.animation.core
            .tween(if (shown) 90 else 250),
        label = "seek-bubble",
    )
    val tv = LocalDimens.current.isTv
    Box(Modifier.fillMaxSize().graphicsLayer { this.alpha = alpha }) {
        Column(
            Modifier
                .align(if (forward) Alignment.CenterEnd else Alignment.CenterStart)
                .padding(horizontal = if (tv) 120.dp else 48.dp)
                .size(if (tv) 112.dp else 96.dp)
                .background(Color.Black.copy(alpha = 0.45f), androidx.compose.foundation.shape.CircleShape),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            Icon(
                Icons.Refresh,
                null,
                Modifier
                    .size(if (tv) 40.dp else 34.dp)
                    // The arrow turns clockwise forward; mirrored, it turns back.
                    .graphicsLayer {
                        rotationZ = spin.value
                        scaleX = if (forward) 1f else -1f
                    },
                tint = Color.White,
            )
            Text(
                if (forward) "+$seconds" else "−$seconds",
                style = MaterialTheme.typography.titleMedium,
                color = Color.White,
            )
        }
    }
}

/** The prompt near an episode's end, with its countdown. */
private fun PlayerUi.nextLabel(): String = upNextIn?.let { tr("Next episode in {seconds} s", "seconds" to it) } ?: tr("Next episode")
