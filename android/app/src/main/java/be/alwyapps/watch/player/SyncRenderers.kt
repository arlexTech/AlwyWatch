// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.player

import android.content.Context
import android.os.Looper
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DataSource
import androidx.media3.exoplayer.DefaultRenderersFactory
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.ForwardingRenderer
import androidx.media3.exoplayer.NoSampleRenderer
import androidx.media3.exoplayer.Renderer
import androidx.media3.exoplayer.RenderersFactory
import androidx.media3.exoplayer.audio.AudioSink
import androidx.media3.exoplayer.audio.ForwardingAudioSink
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.text.TextOutput
import androidx.media3.exoplayer.text.TextRenderer
import androidx.media3.extractor.DefaultExtractorsFactory
import androidx.media3.ui.SubtitleView
import io.github.peerless2012.ass.media.AssHandler
import io.github.peerless2012.ass.media.kt.withAssMkvSupport
import io.github.peerless2012.ass.media.kt.withAssSupport
import io.github.peerless2012.ass.media.parser.AssSubtitleParserFactory
import io.github.peerless2012.ass.media.type.AssRenderType

/** Largest offset either way (the core clamps to it too), and the panel's step. */
const val MAX_OFFSET_MS = 10_000
const val OFFSET_STEP_MS = 50

/**
 * The timing offsets in use, read on the playback thread at every render (no seek needed).
 * [subtitleUs] > 0: subtitles later; [audioUs] > 0: sound later than the picture.
 */
class LiveOffsets {
    @Volatile var subtitleUs = 0L

    @Volatile var audioUs = 0L
}

/**
 * Media3's renderers with the offsets: text renderers see a shifted clock, and the audio sink
 * (the master clock, for the platform and FFmpeg decoders alike) reports a shifted position, so
 * the picture and the subtitles follow it. Delaying the samples themselves would do nothing:
 * the clock follows the samples played.
 */
@OptIn(UnstableApi::class)
class OffsetRenderersFactory(
    context: Context,
    private val offsets: LiveOffsets,
) : DefaultRenderersFactory(context) {
    override fun buildTextRenderers(
        context: Context,
        output: TextOutput,
        outputLooper: Looper,
        extensionRendererMode: Int,
        out: ArrayList<Renderer>,
    ) {
        out.add(OffsetTextRenderer(TextRenderer(output, outputLooper), offsets))
    }

    override fun buildAudioSink(
        context: Context,
        enableFloatOutput: Boolean,
        enableAudioTrackPlaybackParams: Boolean,
    ): AudioSink? = super.buildAudioSink(context, enableFloatOutput, enableAudioTrackPlaybackParams)?.let { OffsetAudioSink(it, offsets) }
}

/**
 * Every subtitle format but libass's (SRT, VTT, TTML, PGS, VobSub…, embedded or not) reaches
 * the text renderer as timed cues: rendered at the shifted time. A delay made longer loses the
 * cues already dropped (at most once, the last few seconds).
 */
@OptIn(UnstableApi::class)
private class OffsetTextRenderer(
    renderer: TextRenderer,
    private val offsets: LiveOffsets,
) : ForwardingRenderer(renderer) {
    override fun render(
        positionUs: Long,
        elapsedRealtimeUs: Long,
    ) = super.render(positionUs - offsets.subtitleUs, elapsedRealtimeUs)
}

/** ass-media's own time renderer (libass draws the events at [AssHandler.videoTime]), shifted. */
@OptIn(UnstableApi::class)
private class OffsetAssRenderer(
    private val handler: AssHandler,
    private val offsets: LiveOffsets,
) : NoSampleRenderer() {
    override fun getName() = "AssRenderer"

    override fun render(
        positionUs: Long,
        elapsedRealtimeUs: Long,
    ) {
        // As ass-media 0.5.1 does (Media3's renderer time starts at 10^12 µs); -1 means unset.
        handler.videoTime = (positionUs - ASS_TIME_BASE_US - offsets.subtitleUs).coerceAtLeast(0)
    }

    private companion object {
        const val ASS_TIME_BASE_US = 1_000_000_000_000L
    }
}

/**
 * Reports the sink's position plus the audio offset: with a positive one the picture runs
 * ahead (the sound comes later), with a negative one it waits. Media3 keeps the clock from
 * going back unless told of a discontinuity, so a smaller offset announces one. No effect with
 * tunneling (the device keeps the picture to the audio itself).
 */
@OptIn(UnstableApi::class)
private class OffsetAudioSink(
    sink: AudioSink,
    private val offsets: LiveOffsets,
) : ForwardingAudioSink(sink) {
    private var listener: AudioSink.Listener? = null
    private var appliedUs = 0L

    override fun setListener(listener: AudioSink.Listener) {
        this.listener = listener
        super.setListener(listener)
    }

    override fun getCurrentPositionUs(sourceEnded: Boolean): Long {
        val p = super.getCurrentPositionUs(sourceEnded)
        if (p == AudioSink.CURRENT_POSITION_NOT_SET) return p
        val want = offsets.audioUs
        if (want != appliedUs) {
            if (want < appliedUs) listener?.onPositionDiscontinuity()
            appliedUs = want
        }
        return p + appliedUs
    }
}

/**
 * The player with libass (ASS/SSA drawn over the video, embedded in MKV or external) and the
 * offsets: ass-media's `buildWithAssSupport`, with our time renderer instead of its own.
 */
@OptIn(UnstableApi::class)
fun ExoPlayer.Builder.buildWithOffsets(
    context: Context,
    offsets: LiveOffsets,
    subtitleView: SubtitleView?,
    dataSourceFactory: DataSource.Factory,
    configure: (DefaultRenderersFactory) -> DefaultRenderersFactory,
): ExoPlayer {
    val ass = AssHandler(AssRenderType.OVERLAY_OPEN_GL)
    val parsers = AssSubtitleParserFactory(ass)
    val sources =
        DefaultMediaSourceFactory(dataSourceFactory, DefaultExtractorsFactory().withAssMkvSupport(parsers, ass))
            // External subtitle files get their parser from this factory directly.
            .setSubtitleParserFactory(parsers)
    val base = configure(OffsetRenderersFactory(context, offsets))
    val renderers =
        object : RenderersFactory {
            override fun createRenderers(
                eventHandler: android.os.Handler,
                videoRendererEventListener: androidx.media3.exoplayer.video.VideoRendererEventListener,
                audioRendererEventListener: androidx.media3.exoplayer.audio.AudioRendererEventListener,
                textRendererOutput: TextOutput,
                metadataRendererOutput: androidx.media3.exoplayer.metadata.MetadataOutput,
            ): Array<Renderer> =
                base.createRenderers(
                    eventHandler,
                    videoRendererEventListener,
                    audioRendererEventListener,
                    textRendererOutput,
                    metadataRendererOutput,
                ) + OffsetAssRenderer(ass, offsets)

            override fun createSecondaryRenderer(
                renderer: Renderer,
                eventHandler: android.os.Handler,
                videoRendererEventListener: androidx.media3.exoplayer.video.VideoRendererEventListener,
                audioRendererEventListener: androidx.media3.exoplayer.audio.AudioRendererEventListener,
                textRendererOutput: TextOutput,
                metadataRendererOutput: androidx.media3.exoplayer.metadata.MetadataOutput,
            ): Renderer? =
                base.createSecondaryRenderer(
                    renderer,
                    eventHandler,
                    videoRendererEventListener,
                    audioRendererEventListener,
                    textRendererOutput,
                    metadataRendererOutput,
                )
        }
    val player = setMediaSourceFactory(sources).setRenderersFactory(renderers).build()
    subtitleView?.withAssSupport(ass)
    ass.init(player)
    return player
}
