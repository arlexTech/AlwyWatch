// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.remote

import android.content.Context
import android.content.Intent
import android.os.Build
import android.provider.Settings
import be.alwyapps.watch.core.AlwyWatch
import be.alwyapps.watch.core.CoreException
import be.alwyapps.watch.core.keep.RemoteAction
import be.alwyapps.watch.core.keep.RemoteCommand
import be.alwyapps.watch.core.keep.RemoteReport
import be.alwyapps.watch.player.PlayerActivity
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock

/**
 * Play on the TV, the TV side (docs/keep-protocol.md "Play on the TV"): while AlwyWatch is open
 * on an Android TV with a profile connected to an AlwyWatch server, it listens there, so the
 * person's phones see it and can start a title on it. A Play opens the player; the other
 * commands go to the player that is open ([commands]), which reports what it plays ([report]).
 */
object RemoteTv {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val commandFlow = MutableSharedFlow<RemoteCommand>(extraBufferCapacity = 8)

    /** Pause, seek, tracks, stop: for the player in front. */
    val commands: SharedFlow<RemoteCommand> = commandFlow

    private var started = 0
    private var job: Job? = null
    private var core: AlwyWatch? = null
    private var context: Context? = null

    /** Set by the app's screens: whether they show the home with nothing under it, and going there. */
    @Volatile var atHome: (() -> Boolean)? = null

    @Volatile var home: (() -> Unit)? = null

    /** The AlwyWatch screen in front (the phone's keys go there). */
    private var front: java.lang.ref.WeakReference<android.app.Activity>? = null

    /** What the player said last (sent again with each report, and cleared when it closes). */
    @Volatile private var last: RemoteReport? = null
    private val sending = kotlinx.coroutines.sync.Mutex()

    /** MainActivity or PlayerActivity in front, on a TV. */
    fun activityStarted(
        ctx: Context,
        core: AlwyWatch?,
    ) {
        context = ctx.applicationContext
        if (ctx is android.app.Activity) front = java.lang.ref.WeakReference(ctx)
        if (core != null) this.core = core
        started++
        ensure()
    }

    fun activityStopped() {
        started = (started - 1).coerceAtLeast(0)
        if (started > 0) return
        job?.cancel()
        job = null
        // Gone from the phones' list at once (else after a minute without listening).
        val c = core ?: return
        if (runCatching { c.keepActive() }.getOrDefault(false)) {
            CoroutineScope(Dispatchers.IO).launch { runCatching { c.remoteLeave() } }
        }
    }

    fun setCore(core: AlwyWatch) {
        this.core = core
        ensure()
    }

    /** The player's state (an empty title: nothing playing). Sent when it changes. */
    fun report(
        r: RemoteReport,
        force: Boolean = false,
    ) {
        if (r == last && !force) return
        last = r
        val c = core ?: return
        // One at a time, in order: a slow older report never lands after a newer one.
        scope.launch(Dispatchers.IO) {
            sending.withLock { runCatching { if (c.keepActive() && last === r) c.remoteReport(r) } }
        }
    }

    /** Nothing plays: the phone shows its D-pad for this TV's menus. */
    private fun idle(error: String? = null) = RemoteReport("", null, null, null, false, false, 0, 0, emptyList(), emptyList(), null, null, error, keys = true)

    /** The player closed. */
    fun stopped() = report(idle())

    /** "Living room TV": the name set in the TV's settings, else its model. */
    private fun deviceName(ctx: Context): String =
        runCatching { Settings.Global.getString(ctx.contentResolver, "device_name") }.getOrNull()?.takeIf { it.isNotBlank() }
            ?: Build.MODEL

    private fun ensure() {
        if (started == 0 || job?.isActive == true) return
        job =
            scope.launch {
                var after = 0uL
                var failures = 0
                while (isActive) {
                    val c = core
                    val ctx = context
                    if (c == null || ctx == null || !runCatching { c.keepActive() }.getOrDefault(false)) {
                        delay(10_000)
                        continue
                    }
                    val r =
                        try {
                            c.remoteListen(deviceName(ctx), after)
                        } catch (_: CoreException) {
                            failures++
                            delay((failures * 3_000L).coerceAtMost(30_000))
                            continue
                        }
                    failures = 0
                    // The first answer only says where the queue stands: nothing old is replayed.
                    val fresh = after != 0uL
                    // Just there (again): the phones learn it takes keys while nothing plays.
                    if (!fresh && last?.title.isNullOrEmpty()) report(last ?: idle(), force = true)
                    after = r.lastSeq
                    if (fresh) r.commands.forEach { take(c, ctx, it) }
                }
            }
    }

    private suspend fun take(
        core: AlwyWatch,
        ctx: Context,
        cmd: RemoteCommand,
    ) {
        if (cmd.action == RemoteAction.KEY) {
            cmd.key?.let { press(ctx, it) }
            return
        }
        if (cmd.action != RemoteAction.PLAY) {
            commandFlow.tryEmit(cmd)
            return
        }
        val play =
            try {
                core.remoteResolve(cmd)
            } catch (_: CoreException) {
                null
            }
        if (play == null) {
            val title = cmd.media?.title ?: ""
            report(
                RemoteReport(
                    title,
                    null,
                    null,
                    null,
                    false,
                    false,
                    0,
                    0,
                    emptyList(),
                    emptyList(),
                    null,
                    null,
                    be.alwyapps.watch.ui
                        .tr("Not on this TV's servers"),
                    keys = true,
                ),
            )
            return
        }
        // No position from the phone: where this TV's server says (resume, or the start).
        val start =
            play.positionMs ?: runCatching {
                core.refreshItem(play.accountId, play.itemId, false).item.user.let { u ->
                    if (u.played) 0L else u.positionMs.toLong()
                }
            }.getOrDefault(0L)
        ctx.startActivity(
            PlayerActivity
                .intent(ctx, play.accountId, play.itemId, start)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    /**
     * A key from the phone, as if pressed on the TV's remote in the AlwyWatch screen in front
     * (down then up, so Back acts on its release like a real press). Home goes to
     * AlwyWatch's home.
     */
    private fun press(
        ctx: Context,
        key: be.alwyapps.watch.core.keep.RemoteKey,
    ) {
        val code =
            when (key) {
                be.alwyapps.watch.core.keep.RemoteKey.UP -> android.view.KeyEvent.KEYCODE_DPAD_UP
                be.alwyapps.watch.core.keep.RemoteKey.DOWN -> android.view.KeyEvent.KEYCODE_DPAD_DOWN
                be.alwyapps.watch.core.keep.RemoteKey.LEFT -> android.view.KeyEvent.KEYCODE_DPAD_LEFT
                be.alwyapps.watch.core.keep.RemoteKey.RIGHT -> android.view.KeyEvent.KEYCODE_DPAD_RIGHT
                be.alwyapps.watch.core.keep.RemoteKey.OK -> android.view.KeyEvent.KEYCODE_DPAD_CENTER
                be.alwyapps.watch.core.keep.RemoteKey.BACK -> {
                    // Never out of AlwyWatch from the phone: on its home, Back does nothing
                    // (the TV's "Quit?" question would take the TV's own remote to answer).
                    if (front?.get() !is be.alwyapps.watch.player.PlayerActivity && atHome?.invoke() == true) return
                    android.view.KeyEvent.KEYCODE_BACK
                }
                be.alwyapps.watch.core.keep.RemoteKey.HOME -> {
                    // AlwyWatch's home (out of the player first), not the TV's.
                    (front?.get() as? be.alwyapps.watch.player.PlayerActivity)?.finish()
                    home?.invoke()
                    return
                }
                be.alwyapps.watch.core.keep.RemoteKey.VOLUME_UP -> return volume(ctx, android.media.AudioManager.ADJUST_RAISE)
                be.alwyapps.watch.core.keep.RemoteKey.VOLUME_DOWN -> return volume(ctx, android.media.AudioManager.ADJUST_LOWER)
                be.alwyapps.watch.core.keep.RemoteKey.UNKNOWN -> return
            }
        val activity = front?.get()?.takeIf { !it.isFinishing && !it.isDestroyed } ?: return
        val t = android.os.SystemClock.uptimeMillis()
        val src = android.view.InputDevice.SOURCE_DPAD
        activity.dispatchKeyEvent(android.view.KeyEvent(t, t, android.view.KeyEvent.ACTION_DOWN, code, 0, 0, -1, 0, 0, src))
        activity.dispatchKeyEvent(android.view.KeyEvent(t, t + 1, android.view.KeyEvent.ACTION_UP, code, 0, 0, -1, 0, 0, src))
    }

    /**
     * The sound, as the remote's volume keys do: on a TV box with fixed volume (HDMI), Android
     * passes it on to the TV or amplifier through HDMI-CEC; the volume bar shows on the TV.
     */
    private fun volume(
        ctx: Context,
        direction: Int,
    ) {
        val audio = ctx.getSystemService(Context.AUDIO_SERVICE) as? android.media.AudioManager ?: return
        audio.adjustStreamVolume(android.media.AudioManager.STREAM_MUSIC, direction, android.media.AudioManager.FLAG_SHOW_UI)
    }
}
