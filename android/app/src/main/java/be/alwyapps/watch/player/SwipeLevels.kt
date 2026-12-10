// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.player

import android.app.Activity
import android.content.Context
import android.media.AudioManager
import android.provider.Settings
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import be.alwyapps.watch.ui.Icons
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

/**
 * Sliding a finger up or down on the picture, as in VLC: on the left half the screen's
 * brightness, on the right half the sound. The brightness is this window's own (the system's
 * setting is left alone, so it comes back when the player closes; kept for the next video
 * while the app runs); the sound is the phone's media volume, shown by our own bar rather
 * than the system's.
 */
@Stable
class SwipeLevels {
    /** What the bar shows: brightness (left) or sound (right), 0..1. */
    var brightness by mutableStateOf(false)
        private set
    var level by mutableFloatStateOf(0f)
        private set

    /** Counts gestures and steps, so the bar shows and fades out after the last one. */
    var shownN by mutableIntStateOf(0)
        private set
    var dragging by mutableStateOf(false)
        private set

    private var steps = 0

    fun start(
        activity: Activity,
        left: Boolean,
    ) {
        brightness = left
        level = if (left) currentBrightness(activity) else currentVolume(activity)
        steps = -1
        dragging = true
        shownN++
    }

    /** [delta] is the share of the full range (positive: up). */
    fun move(
        activity: Activity,
        delta: Float,
    ) {
        level = (level + delta).coerceIn(0f, 1f)
        if (brightness) {
            // Never quite black: 0 would leave nothing to see (Android takes 0 as its dimmest).
            val v = level.coerceAtLeast(0.01f)
            activity.window.attributes = activity.window.attributes.apply { screenBrightness = v }
            kept = v
        } else {
            val audio = activity.getSystemService(Context.AUDIO_SERVICE) as AudioManager
            val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
            val step = (level * max).roundToInt()
            if (step != steps) {
                steps = step
                runCatching { audio.setStreamVolume(AudioManager.STREAM_MUSIC, step, 0) }
            }
        }
        shownN++
    }

    fun end() {
        dragging = false
        shownN++
    }

    private fun currentVolume(activity: Activity): Float {
        val audio = activity.getSystemService(Context.AUDIO_SERVICE) as AudioManager
        val max = audio.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
        return audio.getStreamVolume(AudioManager.STREAM_MUSIC).toFloat() / max
    }

    private fun currentBrightness(activity: Activity): Float {
        val own = activity.window.attributes.screenBrightness
        if (own >= 0f) return own
        // Following the system: start from its setting (0..255), a fair guess even when the
        // automatic brightness moves it.
        val system =
            runCatching {
                Settings.System.getInt(activity.contentResolver, Settings.System.SCREEN_BRIGHTNESS)
            }.getOrDefault(128)
        return (system / 255f).coerceIn(0f, 1f)
    }

    companion object {
        /** The brightness last chosen, for the next video while the app runs (-1: the system's). */
        var kept = -1f

        /** Puts the brightness chosen before back on a new player window. */
        fun restore(activity: Activity) {
            if (kept >= 0f) activity.window.attributes = activity.window.attributes.apply { screenBrightness = kept }
        }
    }
}

/**
 * The slide itself. It starts only away from the top and bottom edges (the system's
 * notification shade and navigation gestures live there), and once the finger has moved
 * vertically past the touch slop, so taps and double taps stay what they were.
 */
fun Modifier.swipeLevels(
    levels: SwipeLevels,
    activity: Activity?,
    enabled: Boolean,
): Modifier =
    if (activity == null || !enabled) {
        this
    } else {
        pointerInput(levels) {
            var active = false
            detectVerticalDragGestures(
                onDragStart = { o ->
                    val edge = size.height * 0.1f
                    active = o.y > edge && o.y < size.height - edge
                    if (active) levels.start(activity, o.x < size.width / 2f)
                },
                onDragEnd = { if (active) levels.end() },
                onDragCancel = { if (active) levels.end() },
                onVerticalDrag = { change, dy ->
                    if (active) {
                        change.consume()
                        // The whole range in about 60 % of the picture's height.
                        levels.move(activity, -dy / (size.height * 0.6f))
                    }
                },
            )
        }
    }

/** The bar on the side being slid: the icon, how full, and the percentage. */
@Composable
fun SwipeLevelBar(levels: SwipeLevels) {
    var shown by androidx.compose.runtime.remember { mutableStateOf(false) }
    LaunchedEffect(levels.shownN) {
        if (levels.shownN == 0) return@LaunchedEffect
        shown = true
        if (!levels.dragging) {
            delay(700)
            shown = false
        }
    }
    val alpha by animateFloatAsState(if (shown) 1f else 0f, tween(if (shown) 90 else 250), label = "swipe-level")
    if (alpha == 0f) return
    val tv = be.alwyapps.watch.ui.LocalDimens.current.isTv
    Box(Modifier.fillMaxSize().graphicsLayer { this.alpha = alpha }) {
        Column(
            Modifier
                // On the side the finger is: brightness on the left, sound on the right.
                .align(if (levels.brightness) Alignment.CenterStart else Alignment.CenterEnd)
                .padding(horizontal = if (tv) 120.dp else 40.dp)
                .width(56.dp)
                .background(Color.Black.copy(alpha = 0.55f), RoundedCornerShape(28.dp))
                .padding(vertical = 14.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(
                if (levels.brightness) Icons.Brightness else Icons.Volume,
                null,
                Modifier.size(24.dp),
                tint = Color.White,
            )
            Box(
                Modifier
                    .width(6.dp)
                    .height(140.dp)
                    .clip(RoundedCornerShape(3.dp))
                    .background(Color.White.copy(alpha = 0.25f)),
            ) {
                Box(
                    Modifier
                        .align(Alignment.BottomCenter)
                        .fillMaxWidth()
                        .fillMaxHeight(levels.level)
                        .background(Color.White),
                )
            }
            Text(
                "${(levels.level * 100).roundToInt()}",
                style = MaterialTheme.typography.labelLarge,
                color = Color.White,
            )
        }
    }
}
