// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.focus.FocusDirection
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import be.alwyapps.watch.core.media.ImageKind
import be.alwyapps.watch.core.media.Item
import be.alwyapps.watch.core.media.ItemKind
import be.alwyapps.watch.services
import kotlinx.coroutines.launch

// ----- Item helpers ---------------------------------------------------------------------------

/** 2:3 artwork; for an episode, its show's poster (its own primary image is a still). */
fun Item.poster() =
    images.firstOrNull { it.kind == ImageKind.SERIES_PRIMARY }.takeIf { kind == ItemKind.EPISODE }
        ?: images.firstOrNull { it.kind == ImageKind.PRIMARY }

fun Item.backdrop() = images.firstOrNull { it.kind == ImageKind.BACKDROP }

fun Item.logo() = images.firstOrNull { it.kind == ImageKind.LOGO }

/** 16:9 artwork: an episode's own still, otherwise the backdrop. */
fun Item.thumb() =
    if (kind == ItemKind.EPISODE) {
        images.firstOrNull { it.kind == ImageKind.PRIMARY } ?: images.firstOrNull { it.kind == ImageKind.THUMB }
    } else {
        images.firstOrNull { it.kind == ImageKind.THUMB } ?: backdrop()
    } ?: poster()

fun Item.subtitle(): String =
    when (kind) {
        ItemKind.EPISODE ->
            listOfNotNull(
                if (seasonNumber != null && episodeNumber != null) tr("S{season} · E{episode}", "season" to seasonNumber, "episode" to episodeNumber) else null,
                title.takeIf { seriesTitle != null },
            ).joinToString("  ")
        ItemKind.SERIES -> listOfNotNull(year?.toString(), childCount?.let { trn("{n} season", "{n} seasons", it.toLong()) }).joinToString(" · ")
        else -> listOfNotNull(year?.toString(), runtimeMs?.takeIf { it > 0u }?.let { formatRuntime(it.toLong()) }).joinToString(" · ")
    }

fun formatRuntime(ms: Long): String {
    val min = ms / 60_000
    return if (min >= 60) tr("{hours} h {minutes} min", "hours" to min / 60, "minutes" to min % 60) else tr("{minutes} min", "minutes" to min)
}

/** 0..1 when partly watched, else null. */
fun Item.progress(): Float? {
    val runtime = runtimeMs?.toLong() ?: return null
    val pos = user.positionMs.toLong()
    return if (pos > 0 && runtime > 0) (pos.toFloat() / runtime).coerceIn(0f, 1f) else null
}

fun Item.remaining(): String? {
    val runtime = runtimeMs?.toLong() ?: return null
    val left = runtime - user.positionMs.toLong()
    return if (user.positionMs > 0u && left > 0) tr("{time} left", "time" to formatRuntime(left)) else null
}

/** Ambient color of an item's artwork (BlurHash average, no decoding needed). */
fun Item.ambient(): Color? = BlurHash.averageColor((backdrop() ?: poster())?.blurhash)

// ----- Focus ----------------------------------------------------------------------------------

/** The dark line inside the TV focus outline (visible on white posters). */
private val FocusEdge = Color.Black.copy(alpha = 0.7f)

/**
 * Clickable surface with a clear focus state: on TV it scales up, gets a white outline and a
 * soft glow; on touch screens it is a plain clickable. `clickable` handles D-pad center/Enter.
 */
@Composable
fun FocusCard(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    shape: Shape = RoundedCornerShape(LocalDimens.current.radius),
    onFocus: (() -> Unit)? = null,
    onLongClick: (() -> Unit)? = null,
    // The TV focus glow is a shadow: behind see-through content it shows as a grey band.
    glow: Boolean = true,
    // Wide rows grow less (the same ratio on a full-width row reaches under the side menu).
    focusScale: Float? = null,
    content: @Composable BoxScope.() -> Unit,
) {
    val d = LocalDimens.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    if (focused && onFocus != null) LaunchedEffect(Unit) { onFocus() }
    val scale by animateFloatAsState(if (focused) focusScale ?: d.focusScale else 1f, tween(160), label = "scale")
    Box(
        modifier
            .pageFocusTracked(focused)
            // Long press (touch, or holding OK on a remote): the item's menu. Before the layer:
            // the focused element is then measured without its zoom. Inside it, scrolling the
            // focused card into place followed the zoom animation, and every ←/→ lifted the
            // page a little.
            .combinedClickable(interactionSource = interaction, indication = null, onLongClick = onLongClick, onClick = onClick)
            // One layer for the scale and the rounded clip (a clip is a layer of its own
            // otherwise: two per card in every row).
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
                this.shape = shape
                clip = true
            }
            // TV focus: scale and a white border. (A 24 dp white shadow, redrawn on every frame of
            // the scale animation, was too much for Chromecast-class GPUs.) A thin dark line just
            // inside the white keeps the outline visible on white artwork; two flat strokes, no blur.
            .then(if (focused && d.isTv) Modifier.border(2.5.dp, Color.White, shape).border(3.5.dp, FocusEdge, shape) else Modifier),
        content = content,
    )
}

/** The long-press action for items that have a menu (movies, shows, episodes). */
private fun Item.menuable(open: () -> Unit): (() -> Unit)? = if (kind == ItemKind.MOVIE || kind == ItemKind.SERIES || kind == ItemKind.EPISODE) open else null

/**
 * Bumped when an item's state changes from a menu (watched…): screens showing lists reload.
 */
object ItemsChanged {
    var version by androidx.compose.runtime.mutableIntStateOf(0)
        private set
    private var at = 0L

    fun bump() {
        at = android.os.SystemClock.elapsedRealtime()
        version++
    }

    /** Bumped when only the local cache changed (the player stopped): lists show it at once. */
    var local by androidx.compose.runtime.mutableIntStateOf(0)
        private set

    fun bumpLocal() {
        local++
    }

    /**
     * Back to the app after a while: progress may have moved on another device (or another
     * app), and the screens only refreshed when they opened. Skipped when something just
     * asked for the same (the player, when it closes).
     */
    fun bumpAfterAway() {
        if (android.os.SystemClock.elapsedRealtime() - at > 3_000) bump()
    }
}

/**
 * For what a long press on OK opens: the OK still held (its repeats and its release) would
 * click whatever takes the focus. Ignored until OK is pressed again.
 */
@Composable
fun Modifier.ignoreHeldOk(): Modifier {
    var armed by remember { mutableStateOf(false) }
    return onPreviewKeyEvent { e ->
        val ok =
            e.nativeKeyEvent.keyCode == android.view.KeyEvent.KEYCODE_DPAD_CENTER ||
                e.nativeKeyEvent.keyCode == android.view.KeyEvent.KEYCODE_ENTER ||
                e.nativeKeyEvent.keyCode == android.view.KeyEvent.KEYCODE_NUMPAD_ENTER
        when {
            !ok || armed -> false
            e.type == KeyEventType.KeyDown && e.nativeKeyEvent.repeatCount == 0 -> {
                armed = true
                false
            }
            else -> true
        }
    }
}

/** Long-press menu of a movie, show or episode: watched state, show/season, download. */
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun ItemMenu(
    item: Item,
    inContinueWatching: Boolean = false,
    onDismiss: () -> Unit,
) {
    val core = LocalCore.current
    val account = LocalItemOwners.current[item.id] ?: LocalAccount.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val played = item.user.played
    // A whole show: unwatched asks first (it forgets where every episode stopped).
    var confirmUnwatched by remember { mutableStateOf(false) }
    if (confirmUnwatched) {
        MarkAllDialog(item, item.title, null, onDismiss = {
            confirmUnwatched = false
            onDismiss()
        }, askUnwatchedOnly = true)
    }
    // Out of Continue watching asks first, as in every app.
    var confirmRemove by remember { mutableStateOf(false) }
    if (confirmRemove) {
        ConfirmDialog(
            tr("Remove from Continue watching?"),
            if (item.kind == ItemKind.EPISODE) "${item.seriesTitle ?: ""} · ${item.title}" else item.title,
            confirm = tr("Remove"),
            onConfirm = {
                ctx.services.scope.launch {
                    runCatching { core.removeFromContinueWatching(account, item.id) }
                    kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) { ItemsChanged.bump() }
                }
            },
            onDismiss = {
                confirmRemove = false
                onDismiss()
            },
        )
    }
    val series = item.kind == ItemKind.SERIES
    androidx.compose.material3.ModalBottomSheet(
        onDismissRequest = onDismiss,
        // Fully open: half open, the rows below the fold took the focus out of sight (TV).
        sheetState = androidx.compose.material3.rememberModalBottomSheetState(skipPartiallyExpanded = true),
        // On TV a full-width sheet is a wall of empty space: a compact panel instead.
        sheetMaxWidth = if (d.isTv) 460.dp else androidx.compose.material3.BottomSheetDefaults.SheetMaxWidth,
        containerColor = Background,
        // On TV the handle would take the focus first (it is only for touch).
        dragHandle =
            if (d.isTv) {
                null
            } else {
                (
                    {
                        androidx.compose.material3.BottomSheetDefaults
                            .DragHandle()
                    }
                )
            },
    ) {
        Column(
            Modifier
                .ignoreHeldOk()
                .verticalScroll(androidx.compose.foundation.rememberScrollState())
                // TV: clear of the screen's bottom edge (its overscan zone), and the rows inset
                // so the focused one's outline doesn't run into the panel's sides.
                .padding(bottom = if (d.isTv) 48.dp else 24.dp, start = if (d.isTv) 12.dp else 0.dp, end = if (d.isTv) 12.dp else 0.dp)
                .padding(top = if (d.isTv) 8.dp else 0.dp)
                .navigationBarsPadding(),
        ) {
            Text(
                if (item.kind == ItemKind.EPISODE) "${item.seriesTitle ?: ""} · ${item.subtitle()}" else item.title,
                Modifier.padding(horizontal = if (d.isTv) 16.dp else 20.dp, vertical = 8.dp),
                style = MaterialTheme.typography.titleMedium,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )

            // Not tied to the sheet: closing it cancels its scope, and the change with it.
            fun act(block: suspend () -> Unit) {
                onDismiss()
                ctx.services.scope.launch {
                    runCatching { block() }
                    kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) { ItemsChanged.bump() }
                }
            }
            val started = item.user.positionMs > 0u
            if (started && (item.kind == ItemKind.EPISODE || item.kind == ItemKind.MOVIE)) {
                ListRow(
                    tr("Play from start"),
                    subtitle =
                        tr(
                            "Instead of resuming at {time}",
                            "time" to
                                be.alwyapps.watch.player
                                    .formatTime(item.user.positionMs.toLong()),
                        ),
                    icon = Icons.Play,
                    onClick = {
                        onDismiss()
                        be.alwyapps.watch.remote.RemotePhone
                            .start(ctx, account, item.id, 0L)
                    },
                )
            }
            if (series) {
                // Every episode at once (a partly watched show offers both).
                if (!played) {
                    ListRow(tr("Mark all episodes watched"), icon = Icons.Check, onClick = {
                        onDismiss()
                        ctx.services.scope.launch {
                            runCatching { core.setPlayed(account, item.id, true) }
                            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) { ItemsChanged.bump() }
                        }
                    })
                }
                ListRow(tr("Mark all episodes unwatched"), subtitle = tr("Forgets where you stopped"), icon = Icons.Refresh, onClick = {
                    confirmUnwatched = true
                })
            }
            if (!played && !series) {
                ListRow(tr("Mark watched"), icon = Icons.Check, onClick = { act { core.setPlayed(account, item.id, true) } })
            }
            // Watched, or partly watched: back to unwatched (forgets where it stopped).
            if ((played || started) && !series) {
                ListRow(tr("Mark unwatched"), subtitle = if (started && !played) tr("Forgets where you stopped") else null, icon = Icons.Refresh, onClick = {
                    // Started: forgets the place but stays in Continue watching (from the start).
                    act { if (started && !played) core.startOver(account, item.id) else core.setPlayed(account, item.id, false) }
                })
            }
            // Only for what is in that row: started, or shown there (the next episode of a show).
            // (A watched title can sit there too, when it was started again.)
            if ((!played || inContinueWatching) && (started || inContinueWatching) && (item.kind == ItemKind.EPISODE || item.kind == ItemKind.MOVIE)) {
                ListRow(tr("Remove from Continue watching"), icon = Icons.Close, onClick = {
                    confirmRemove = true
                })
            }
            val sid = item.seriesId
            if (item.kind == ItemKind.EPISODE && sid != null) {
                ListRow(tr("Go to the show"), icon = Icons.Tv, onClick = {
                    onDismiss()
                    nav.push(Route.Detail(sid, account = account))
                })
                item.seasonId?.let { season ->
                    ListRow(item.seasonNumber?.let { tr("Go to season {season}", "season" to it) } ?: tr("Go to season"), icon = Icons.Library, onClick = {
                        onDismiss()
                        nav.push(Route.Detail(sid, season, account))
                    })
                }
            }
            // My list (movies and shows), as the title page's bookmark does.
            if (item.kind == ItemKind.MOVIE || series) {
                val listed = remember(item.id) { runCatching { core.isWatchlisted(account, item.id) }.getOrDefault(false) }
                ListRow(
                    if (listed) tr("Remove from my list") else tr("Add to my list"),
                    icon = if (listed) Icons.BookmarkFilled else Icons.Bookmark,
                    onClick = {
                        onDismiss()
                        ctx.services.scope.launch {
                            val r = runCatching { core.setWatchlisted(account, item.id, !listed) }
                            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) {
                                r.onFailure {
                                    android.widget.Toast
                                        .makeText(ctx, tr("My list: {error}", "error" to it.message), android.widget.Toast.LENGTH_LONG)
                                        .show()
                                }
                                ItemsChanged.bump()
                            }
                        }
                    },
                )
            }
            ListRow(tr("Details"), icon = Icons.Info, onClick = {
                onDismiss()
                nav.push(Route.Detail(item.id, account = account))
            })
            if (!d.isTv && (item.kind == ItemKind.MOVIE || item.kind == ItemKind.EPISODE)) {
                ListRow(tr("Download"), icon = Icons.Download, onClick = {
                    act {
                        core.downloadItem(account, item.id, null)
                        be.alwyapps.watch.downloads.DownloadWorker
                            .start(ctx)
                    }
                })
            }
        }
    }
}

// ----- Cards ----------------------------------------------------------------------------------

/** Drawn in one pass (two rounded clips before: two layers on every Continue watching card). */
@Composable
private fun ProgressBar(
    fraction: Float,
    modifier: Modifier = Modifier,
) {
    Spacer(
        modifier
            .fillMaxWidth()
            .height(4.dp)
            .drawBehind {
                val r =
                    androidx.compose.ui.geometry
                        .CornerRadius(size.height / 2)
                drawRoundRect(Color.White.copy(alpha = 0.25f), cornerRadius = r)
                drawRoundRect(Accent, size = size.copy(width = size.width * fraction), cornerRadius = r)
            },
    )
}

@Composable
fun Badge(
    text: String,
    modifier: Modifier = Modifier,
    color: Color = Color.Black.copy(alpha = 0.55f),
    textColor: Color = Color.White,
) {
    // Nothing to say (a Leaving soon title whose deletion is paused): no empty pill.
    if (text.isEmpty()) return
    Text(
        text.uppercase(),
        modifier
            .background(color, RoundedCornerShape(6.dp))
            .padding(horizontal = 7.dp, vertical = 3.dp),
        color = textColor,
        style = MaterialTheme.typography.labelSmall,
        maxLines = 1,
    )
}

@Composable
fun PosterCard(
    item: Item,
    width: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    onFocus: (() -> Unit)? = null,
    cardModifier: Modifier = Modifier,
    showTitle: Boolean = !LocalDimens.current.isTv,
    badge: (@Composable BoxScope.() -> Unit)? = null,
    inContinueWatching: Boolean = false,
    // "Recently added": what is new for this show ("S1 · E6 · Edenia"), as the second line.
    label: String? = null,
) {
    var menu by remember { mutableStateOf(false) }
    if (menu) ItemMenu(item, inContinueWatching) { menu = false }
    Column(modifier.width(width)) {
        FocusCard(onClick = onClick, modifier = cardModifier, onFocus = onFocus, onLongClick = item.menuable { menu = true }) {
            RemoteImage(item.id, item.poster(), width, Modifier.fillMaxWidth().aspectRatio(2f / 3f), contentDescription = item.title)
            ItemServerBadge(item)
            item.progress()?.let { ProgressBar(it, Modifier.align(Alignment.BottomCenter).padding(8.dp)) }
            // Rewatching (a position): the progress bar only, not the watched check.
            if (item.user.played && item.progress() == null) {
                Box(
                    Modifier
                        .align(Alignment.TopEnd)
                        .padding(8.dp)
                        .size(22.dp)
                        .background(Color.Black.copy(alpha = 0.6f), RoundedCornerShape(50)),
                    contentAlignment = Alignment.Center,
                ) { Icon(Icons.Check, tr("Watched"), Modifier.size(15.dp), tint = Accent) }
            }
            badge?.invoke(this)
        }
        if (showTitle) {
            Text(
                if (item.kind == ItemKind.EPISODE) item.seriesTitle ?: item.title else item.title,
                Modifier.padding(top = 8.dp),
                style = MaterialTheme.typography.titleSmall,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                when {
                    label != null -> label
                    item.kind == ItemKind.EPISODE && item.seasonNumber != null && item.episodeNumber != null ->
                        tr("S{season} · E{episode}", "season" to item.seasonNumber, "episode" to item.episodeNumber)
                    else -> item.subtitle()
                },
                style = MaterialTheme.typography.bodySmall,
                color = Muted,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** 16:9 card for "Continue watching": still, progress, time left. */
@Composable
fun LandscapeCard(
    item: Item,
    width: Dp,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    onFocus: (() -> Unit)? = null,
    cardModifier: Modifier = Modifier,
    inContinueWatching: Boolean = false,
) {
    var menu by remember { mutableStateOf(false) }
    if (menu) ItemMenu(item, inContinueWatching) { menu = false }
    Column(modifier.width(width)) {
        FocusCard(onClick = onClick, modifier = cardModifier, onFocus = onFocus, onLongClick = item.menuable { menu = true }) {
            RemoteImage(item.id, item.thumb(), width, Modifier.fillMaxWidth().aspectRatio(16f / 9f), contentDescription = item.title)
            ItemServerBadge(item)
            Box(
                Modifier
                    .matchParentSize()
                    .background(Brush.verticalGradient(0.5f to Color.Transparent, 1f to Color.Black.copy(alpha = 0.75f))),
            )
            Column(Modifier.align(Alignment.BottomStart).padding(12.dp)) {
                Text(
                    if (item.kind == ItemKind.EPISODE) item.seriesTitle ?: item.title else item.title,
                    style = MaterialTheme.typography.titleSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    listOfNotNull(item.subtitle().takeIf { item.kind == ItemKind.EPISODE }, item.remaining()).joinToString(" · "),
                    style = MaterialTheme.typography.bodySmall,
                    color = Muted,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                item.progress()?.let { ProgressBar(it, Modifier.padding(top = 8.dp)) }
            }
        }
    }
}

@Composable
fun SectionHeader(
    title: String,
    modifier: Modifier = Modifier,
    action: String? = null,
    onAction: (() -> Unit)? = null,
    subtitle: String? = null,
    onTitle: (() -> Unit)? = null,
) {
    val d = LocalDimens.current
    Row(
        modifier.fillMaxWidth().padding(horizontal = d.gutter),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(
            Modifier
                .weight(1f)
                .then(if (onTitle != null && !d.isTv) Modifier.clickable(onClick = onTitle) else Modifier),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(title, style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (onTitle != null && !d.isTv) Icon(Icons.ChevronRight, null, Modifier.size(22.dp), tint = Muted)
            }
            subtitle?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = Muted, maxLines = 1, overflow = TextOverflow.Ellipsis) }
        }
        if (action != null && onAction != null) {
            FocusCard(onClick = onAction, shape = RoundedCornerShape(50)) {
                Row(Modifier.padding(horizontal = 10.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(action, style = MaterialTheme.typography.labelMedium, color = Muted)
                    Icon(Icons.ChevronRight, null, Modifier.size(18.dp), tint = Muted)
                }
            }
        }
    }
}

/**
 * True while ← is held (key repeats): a fast run back to the start of a row stops on its
 * first card instead of carrying on into the side menu. A new press opens it.
 */
object HeldLeft {
    @Volatile
    var held = false

    /** The last key pressed was ←: the only way into the TV side menu. */
    @Volatile
    var pressed = false
}

/**
 * TV: the last focused card per screen, so coming back (BACK from a detail page) puts the
 * remote where it was instead of nowhere.
 */
object FocusMemory {
    private val last = mutableMapOf<String, String>()

    operator fun get(screen: String): String? = last[screen]

    fun forget(screen: String) {
        last.remove(screen)
    }

    operator fun set(
        screen: String,
        id: String,
    ) {
        last[screen] = id
    }
}

/**
 * TV: records this element as [screen]'s last focused one, and gives it the focus when the
 * screen is shown again (BACK from what it opened). With nothing remembered, [default] takes it.
 */
@Composable
fun Modifier.rememberFocus(
    screen: String,
    id: String,
    default: Boolean = false,
): Modifier {
    if (!LocalDimens.current.isTv) return this
    val remembered = FocusMemory[screen]
    val restore = remembered == id || (remembered == null && default)
    return onFocusChanged { if (it.isFocused) FocusMemory[screen] = id }
        .then(if (restore) Modifier.initialFocus() else Modifier)
}

/**
 * TV: the page's focused element, kept while the side menu has the focus so that closing the
 * menu puts it back exactly there (a focus restorer only remembers one level of a nested list).
 */
class PageFocus {
    var last: FocusRequester? = null

    /** Brings that element back into view (rows inserted above it moved it off screen). */
    var lastInView: androidx.compose.foundation.relocation.BringIntoViewRequester? = null
}

/** Provided around the page content (not the menu) on TV. */
val LocalPageFocus = androidx.compose.runtime.staticCompositionLocalOf<PageFocus?> { null }

/** Registers a focusable element with [LocalPageFocus]; goes before its clickable. */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun Modifier.pageFocusTracked(focused: Boolean): Modifier {
    val page = LocalPageFocus.current ?: return this
    val fr = remember { FocusRequester() }
    val inView =
        remember {
            androidx.compose.foundation.relocation
                .BringIntoViewRequester()
        }
    if (focused) {
        androidx.compose.runtime.SideEffect {
            page.last = fr
            page.lastInView = inView
        }
    }
    return focusRequester(fr).bringIntoViewRequester(inView)
}

/** Where each row was scrolled to, by screen and row, while the app runs. */
private object RowScroll {
    class Spot(
        val index: Int,
        val offset: Int,
        val head: String,
    )

    val spots = mutableMapOf<String, Spot>()
}

/**
 * A row's scroll state that comes back where it was left when its screen is shown again (back
 * from a title). [head] is the row's first item: when it changed meanwhile (new titles in
 * front), the row starts at the beginning to show them. No [key]: a plain state.
 */
@Composable
fun rememberRowState(
    key: String?,
    head: String,
): androidx.compose.foundation.lazy.LazyListState {
    val saved = remember(key) { key?.let { RowScroll.spots[it] }?.takeIf { it.head == head } }
    val state =
        androidx.compose.foundation.lazy
            .rememberLazyListState(saved?.index ?: 0, saved?.offset ?: 0)
    val shownHead = remember { arrayOf(head) }
    LaunchedEffect(head) {
        if (shownHead[0] != head) {
            shownHead[0] = head
            if (state.firstVisibleItemIndex != 0) state.scrollToItem(0)
        }
    }
    if (key != null) {
        androidx.compose.runtime.DisposableEffect(key) {
            onDispose { RowScroll.spots[key] = RowScroll.Spot(state.firstVisibleItemIndex, state.firstVisibleItemScrollOffset, shownHead[0]) }
        }
    }
    return state
}

@Composable
fun Rail(
    title: String,
    items: List<Item>,
    onClick: (Item) -> Unit,
    onFocus: ((Item) -> Unit)? = null,
    landscape: Boolean = false,
    focusKey: String? = null,
    defaultFocus: Boolean = false,
    subtitle: String? = null,
    onSeeAll: (() -> Unit)? = null,
    // The Continue watching row (its items' menu can remove them from it).
    continueWatching: Boolean = false,
    // "Recently added": what is new, by card id (shown under the poster on phones).
    labels: Map<String, String> = emptyMap(),
) {
    if (items.isEmpty()) return
    val d = LocalDimens.current
    Column(Modifier.padding(top = if (d.isTv) 18.dp else 24.dp)) {
        SectionHeader(title, subtitle = subtitle, onTitle = onSeeAll)
        // Back from a title: the row is where it was left. A refresh that puts new titles in
        // front shows them (a lazy row would otherwise keep its old first item in place).
        val rowState = rememberRowState(focusKey?.let { "$it|$title" }, items.first().id)
        // The focused card left the row (watched, or removed from it with its menu): the card
        // now in its place (or the new last one) takes the focus, instead of nothing.
        val before = remember { arrayOf(items) }
        var moveTo by remember { mutableStateOf<String?>(null) }
        val replacement = remember { FocusRequester() }
        LaunchedEffect(items) {
            val old = before[0]
            before[0] = items
            if (!d.isTv || focusKey == null) return@LaunchedEffect
            val gone = FocusMemory[focusKey]?.takeIf { it.startsWith("$title|") }?.substringAfter('|') ?: return@LaunchedEffect
            if (items.any { it.id == gone }) return@LaunchedEffect
            val at = old.indexOfFirst { it.id == gone }.takeIf { it >= 0 } ?: return@LaunchedEffect
            moveTo = items[at.coerceAtMost(items.lastIndex)].id
        }
        TvScrollSpec(leading = d.gutter) {
            LazyRow(
                // Its own layer: scrolling this row doesn't redraw the rows around it.
                Modifier.graphicsLayer(),
                state = rowState,
                contentPadding = PaddingValues(horizontal = d.gutter, vertical = if (d.isTv) 14.dp else 12.dp),
                horizontalArrangement = Arrangement.spacedBy(d.railSpacing),
            ) {
                items(items, key = { it.id }) { item ->
                    // Rail + item: the same title can sit in two rails (continue watching, next up).
                    val memo = "$title|${item.id}"
                    val focus = {
                        onFocus?.invoke(item)
                        if (focusKey != null) FocusMemory[focusKey] = memo
                    }
                    val remembered = focusKey?.let { FocusMemory[it] }
                    val wantsFocus = d.isTv && (remembered == memo || (remembered == null && defaultFocus && item == items.first()))
                    val cardMod =
                        when {
                            item.id == moveTo -> {
                                LaunchedEffect(Unit) {
                                    runCatching { replacement.requestFocus() }
                                    moveTo = null
                                }
                                Modifier.focusRequester(replacement)
                            }
                            wantsFocus -> Modifier.initialFocus()
                            else -> Modifier
                        }
                    if (landscape) {
                        LandscapeCard(
                            item,
                            d.landscapeWidth,
                            onClick = { onClick(item) },
                            onFocus = focus,
                            cardModifier = cardMod,
                            inContinueWatching = continueWatching,
                        )
                    } else {
                        PosterCard(
                            item,
                            d.posterWidth,
                            onClick = { onClick(item) },
                            onFocus = focus,
                            cardModifier = cardMod,
                            inContinueWatching = continueWatching,
                            label = labels[item.id],
                        )
                    }
                }
                // "See all" at the end of the row: reachable with → on TV, a tap on phones.
                if (onSeeAll != null) {
                    item(key = "see-all") {
                        SeeAllTile(
                            if (landscape) d.landscapeWidth else d.posterWidth,
                            if (landscape) d.landscapeWidth * 9f / 16f else d.posterWidth * 1.5f,
                            onSeeAll,
                        )
                    }
                }
            }
        }
    }
}

/** The last tile of a row: opens everything the row is a sample of. */
@Composable
fun SeeAllTile(
    width: androidx.compose.ui.unit.Dp,
    height: androidx.compose.ui.unit.Dp,
    onClick: () -> Unit,
) {
    FocusCard(onClick = onClick, modifier = Modifier.size(width, height)) {
        Box(Modifier.fillMaxSize().background(SurfaceHigh), contentAlignment = Alignment.Center) {
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Icon(Icons.ChevronRight, null, Modifier.size(36.dp))
                Text(tr("See all"), style = MaterialTheme.typography.titleSmall)
            }
        }
    }
}

/**
 * TV scrolling like launchers do: the focused element is brought to a fixed position
 * ([leading] from the start) instead of the minimal scroll, so rows don't end half-cut and the
 * focused card stays at the same spot while the row moves.
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun TvScrollSpec(
    leading: Dp,
    content: @Composable () -> Unit,
) {
    if (!LocalDimens.current.isTv) {
        content()
        return
    }
    val px = with(androidx.compose.ui.platform.LocalDensity.current) { leading.toPx() }
    val spec =
        remember(px) {
            object : androidx.compose.foundation.gestures.BringIntoViewSpec {
                override fun calculateScrollDistance(
                    offset: Float,
                    size: Float,
                    containerSize: Float,
                ): Float = offset - px
            }
        }
    androidx.compose.runtime.CompositionLocalProvider(
        androidx.compose.foundation.gestures.LocalBringIntoViewSpec provides spec,
        content = content,
    )
}

/** Shimmer-free placeholder blocks, shown only on a first-ever load (never over cached data). */
@Composable
fun SkeletonRail() {
    val d = LocalDimens.current
    Column(Modifier.padding(top = 24.dp, start = d.gutter)) {
        Box(
            Modifier
                .width(140.dp)
                .height(18.dp)
                .clip(RoundedCornerShape(6.dp))
                .background(SurfaceColor),
        )
        Row(Modifier.padding(top = 12.dp), horizontalArrangement = Arrangement.spacedBy(d.railSpacing)) {
            repeat(6) {
                Box(
                    Modifier
                        .width(d.posterWidth)
                        .aspectRatio(2f / 3f)
                        .clip(RoundedCornerShape(d.radius))
                        .background(SurfaceColor),
                )
            }
        }
    }
}

@Composable
fun ErrorBanner(
    message: String,
    onRetry: () -> Unit,
) {
    val d = LocalDimens.current
    Row(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = d.gutter, vertical = 8.dp)
            .clip(RoundedCornerShape(d.radius))
            .background(SurfaceColor)
            .border(1.dp, Outline, RoundedCornerShape(d.radius))
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(
            Modifier
                .size(8.dp)
                .clip(RoundedCornerShape(50))
                .background(Danger),
        )
        Text(message, Modifier.weight(1f), color = Muted, style = MaterialTheme.typography.bodyMedium, maxLines = 4, overflow = TextOverflow.Ellipsis)
        ActionButton(tr("Retry"), onRetry)
    }
}

// ----- Buttons --------------------------------------------------------------------------------

/**
 * Pill button. Primary: white with black text (the main action). Secondary: translucent glass.
 * On TV only the focused button is white, whatever its style (the clearest focus cue at 3 m); an
 * unfocused primary is a lighter glass, so it never looks focused next to the real focus.
 */
@Composable
fun ActionButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    primary: Boolean = false,
    icon: ImageVector? = null,
    /** The current choice of a group (a season): accent outline, so it never looks focused. */
    selected: Boolean = false,
    /** Long press (touch, or holding OK on a remote). */
    onLongClick: (() -> Unit)? = null,
) {
    val d = LocalDimens.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val light = if (d.isTv) focused else primary
    val bg by animateColorAsState(
        when {
            light -> Color.White
            primary -> Color.White.copy(alpha = 0.28f)
            else -> Glass
        },
        tween(140),
        label = "bg",
    )
    val fg =
        if (light) {
            Color.Black
        } else if (selected) {
            Accent
        } else {
            OnSurface
        }
    val scale by animateFloatAsState(if (focused && d.isTv) 1.05f else 1f, tween(140), label = "scale")
    Row(
        modifier
            .pageFocusTracked(focused)
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
            }.clip(RoundedCornerShape(50))
            .background(bg)
            .then(
                if ((focused && !d.isTv) || (selected && !light)) Modifier.border(2.dp, Accent, RoundedCornerShape(50)) else Modifier,
            ).then(
                if (onLongClick != null) {
                    Modifier.combinedClickable(interactionSource = interaction, indication = null, onLongClick = onLongClick, onClick = onClick)
                } else {
                    Modifier.clickable(interactionSource = interaction, indication = null, onClick = onClick)
                },
            ).padding(horizontal = if (icon != null) 18.dp else 20.dp, vertical = if (d.isTv) 11.dp else 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (icon != null) Icon(icon, null, Modifier.size(if (d.isTv) 24.dp else 20.dp), tint = fg)
        Text(label, color = fg, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** Round glass button with an icon only (secondary actions on detail pages); on TV the focused one
 * also says what it does, since there is no long-press or hover to ask. */
@Composable
fun IconAction(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    active: Boolean = false,
) {
    val d = LocalDimens.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val light = focused && d.isTv
    val bg by animateColorAsState(if (light) Color.White else Glass, tween(140), label = "bg")
    Row(
        modifier
            .pageFocusTracked(focused)
            .height(if (d.isTv) 52.dp else 46.dp)
            .widthIn(min = if (d.isTv) 52.dp else 46.dp)
            .background(bg, RoundedCornerShape(50))
            .clickable(interactionSource = interaction, indication = null, onClick = onClick)
            .padding(horizontal = if (light) 16.dp else 0.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
    ) {
        Icon(
            icon,
            contentDescription,
            Modifier.size(22.dp),
            tint =
                if (light) {
                    Color.Black
                } else if (active) {
                    Accent
                } else {
                    OnSurface
                },
        )
        if (light) Text(contentDescription, color = Color.Black, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

// ----- Ambient background ---------------------------------------------------------------------

/** A soft glow of the artwork's color from the top of the screen, fading into the background. */
fun Modifier.ambientGlow(color: Color?): Modifier = ambientGlow { color }

/**
 * [color] is read while drawing: a state read there (the TV home's hero) repaints the glow
 * without recomposing the screen. The gradient is built once per size and color, not per frame.
 */
fun Modifier.ambientGlow(color: () -> Color?): Modifier =
    drawWithCache {
        val c = color()
        val brush =
            c?.let {
                Brush.radialGradient(
                    0f to it.copy(alpha = 0.38f),
                    1f to Color.Transparent,
                    center = Offset(size.width * 0.3f, 0f),
                    radius = size.maxDimension * 0.75f,
                )
            }
        // The background color itself is painted once by the root (one full-screen fill less
        // per frame: a Chromecast's GPU feels every one).
        onDrawBehind { brush?.let { drawRect(it) } }
    }

/**
 * Fades the content itself to transparent towards the bottom (and the left edge on TV), so
 * artwork melts into whatever is behind it (the ambient glow) without a visible seam.
 */
fun Modifier.fadeEdges(
    bottomFrom: Float = 0.55f,
    leftTo: Float = 0f,
): Modifier =
    graphicsLayer { compositingStrategy = androidx.compose.ui.graphics.CompositingStrategy.Offscreen }
        .drawWithCache {
            // Built once per size, not on every frame of a cross-fade.
            val bottom = Brush.verticalGradient(bottomFrom to Color.Black, 1f to Color.Transparent)
            val left = if (leftTo > 0f) Brush.horizontalGradient(0f to Color.Transparent, leftTo to Color.Black) else null
            onDrawWithContent {
                drawContent()
                drawRect(bottom, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn)
                left?.let { drawRect(it, blendMode = androidx.compose.ui.graphics.BlendMode.DstIn) }
            }
        }

// ----- Focus helpers --------------------------------------------------------------------------

/**
 * Lets D-pad up/down leave a text field (Compose text fields otherwise keep focus and move the
 * cursor), which is required to reach the buttons below a field with a remote.
 */
@Composable
fun Modifier.dpadEscape(): Modifier {
    val fm = LocalFocusManager.current
    return onPreviewKeyEvent {
        if (it.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
        when (it.key) {
            Key.DirectionDown -> fm.moveFocus(FocusDirection.Down)
            Key.DirectionUp -> fm.moveFocus(FocusDirection.Up)
            else -> false
        }
    }
}

/** Per-screen flag for [initialFocus] (provided by the navigation host for each screen). */
val LocalInitialFocusDone = androidx.compose.runtime.staticCompositionLocalOf<androidx.compose.runtime.MutableState<Boolean>?> { null }

/** Requests focus once on first composition (TV: put the remote on the main action). */
@Composable
fun Modifier.initialFocus(enabled: Boolean = LocalDimens.current.isTv): Modifier {
    if (!enabled) return this
    val fr = remember { FocusRequester() }
    // Once per screen: an element that leaves and comes back (data reloading) must not steal
    // the focus from wherever the user moved it since.
    val owner = LocalInitialFocusDone.current
    LaunchedEffect(Unit) {
        if (owner?.value == true) return@LaunchedEffect
        if (runCatching { fr.requestFocus() }.getOrDefault(false)) owner?.value = true
    }
    return focusRequester(fr)
}

/**
 * Takes the focus whenever it appears, even after the screen's first focus: for what replaces
 * the focused element (a Request button that becomes the request panel, and back).
 */
@Composable
fun Modifier.focusOnAppear(enabled: Boolean = LocalDimens.current.isTv): Modifier {
    if (!enabled) return this
    val fr = remember { FocusRequester() }
    val owner = LocalInitialFocusDone.current
    LaunchedEffect(Unit) { if (runCatching { fr.requestFocus() }.getOrDefault(false)) owner?.value = true }
    return focusRequester(fr)
}

/**
 * TV: plain "just enough" scrolling for [content] (Compose's default on TV keeps the focused
 * element at a third of the height, which pushed a settings page's title off screen as soon as a
 * row a little down the page took the focus).
 */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun MinimalScrollSpec(content: @Composable () -> Unit) {
    if (!LocalDimens.current.isTv) {
        content()
        return
    }
    val spec =
        remember {
            object : androidx.compose.foundation.gestures.BringIntoViewSpec {
                override fun calculateScrollDistance(
                    offset: Float,
                    size: Float,
                    containerSize: Float,
                ): Float {
                    val trailing = offset + size
                    return when {
                        offset >= 0f && trailing <= containerSize -> 0f
                        offset < 0f && trailing > containerSize -> 0f
                        kotlin.math.abs(offset) < kotlin.math.abs(trailing - containerSize) -> offset
                        else -> trailing - containerSize
                    }
                }
            }
        }
    androidx.compose.runtime.CompositionLocalProvider(
        androidx.compose.foundation.gestures.LocalBringIntoViewSpec provides spec,
        content = content,
    )
}

/**
 * TV: ↑/↓ scroll [state] when the focus can't move that way (text longer than the screen with
 * nothing focusable in it). [focusable]: the container itself takes the focus (a dialog's long
 * text), with a visible outline; ↑/↓ then scroll it and, at its ends, move the focus on.
 * Otherwise (a page) ↑/↓ move the focus as usual and scroll only where nothing is left to focus.
 */
@Composable
fun Modifier.dpadScroll(
    state: androidx.compose.foundation.gestures.ScrollableState,
    focusable: Boolean = false,
    shape: Shape = RoundedCornerShape(LocalDimens.current.radius),
): Modifier {
    val d = LocalDimens.current
    if (!d.isTv) return this
    val fm = LocalFocusManager.current
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    val step = with(androidx.compose.ui.platform.LocalDensity.current) { 140.dp.toPx() }
    var focused by remember { mutableStateOf(false) }

    fun scroll(by: Float) {
        scope.launch {
            state.animateScrollBy(by)
        }
    }
    val keys =
        Modifier.onKeyEvent { e ->
            if (e.type != KeyEventType.KeyDown) return@onKeyEvent false
            val down =
                when (e.key) {
                    Key.DirectionDown -> true
                    Key.DirectionUp -> false
                    else -> return@onKeyEvent false
                }
            val canScroll = if (down) state.canScrollForward else state.canScrollBackward
            if (focusable) {
                // The focused container: scroll it first; at its end the focus moves on.
                if (canScroll) scroll(if (down) step else -step)
                canScroll
            } else {
                // A page: the focus moves when it can, else the page scrolls.
                if (fm.moveFocus(if (down) FocusDirection.Down else FocusDirection.Up)) {
                    true
                } else if (canScroll) {
                    scroll(if (down) step else -step)
                    true
                } else {
                    false
                }
            }
        }
    return if (focusable) {
        this
            .onFocusChanged { focused = it.isFocused }
            .then(if (focused) Modifier.border(2.dp, Color.White.copy(alpha = 0.7f), shape) else Modifier)
            .then(keys)
            .focusable()
    } else {
        this.then(keys)
    }
}

/**
 * A tab of a row of tabs (a library's Recommended / Browse…): the selected one is filled with
 * the accent; the focused one (TV) has a white outline and grows a little, whether selected or
 * not, so "where the remote is" and "what is shown" never look alike. OK switches.
 */
@Composable
fun TabChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val d = LocalDimens.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = RoundedCornerShape(50)
    val light = focused && d.isTv
    val scale by animateFloatAsState(if (light) 1.05f else 1f, tween(140), label = "scale")
    Box(
        modifier
            .pageFocusTracked(focused)
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
            }.clip(shape)
            // TV: focused = white with black text, like every other button (ActionButton).
            .background(
                when {
                    light -> Color.White
                    selected -> Accent
                    else -> Glass
                },
            ).then(if (focused && !d.isTv) Modifier.border(2.5.dp, Color.White, shape).border(3.5.dp, FocusEdge, shape) else Modifier)
            .clickable(interactionSource = interaction, indication = null, onClick = onClick)
            .padding(horizontal = 20.dp, vertical = if (d.isTv) 11.dp else 10.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            color = if (selected || light) Color.Black else OnSurface,
            style = MaterialTheme.typography.labelLarge,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** Set where several servers are mixed (combined home, search): cards show which server. */
val LocalServerBadges = androidx.compose.runtime.staticCompositionLocalOf { false }

/**
 * A small mark of the server an account belongs to: a chevron in Plex's yellow, a triangle in
 * Jellyfin's purple-to-blue (simple shapes, not the brands' logo files).
 */
@Composable
fun ServerBadge(
    accountId: String,
    modifier: Modifier = Modifier,
    diameter: Dp = 22.dp,
) {
    val plex = accountId.startsWith("plex:")
    Box(
        modifier
            .size(diameter)
            .background(Color.Black.copy(alpha = 0.72f), RoundedCornerShape(50))
            .padding(diameter * 0.23f)
            // Paths built once per size, not on every frame a card moves.
            .drawWithCache {
                val w = size.width
                val h = size.height
                if (plex) {
                    val chevron =
                        androidx.compose.ui.graphics.Path().apply {
                            moveTo(w * 0.22f, 0f)
                            lineTo(w * 0.52f, 0f)
                            lineTo(w * 0.86f, h / 2)
                            lineTo(w * 0.52f, h)
                            lineTo(w * 0.22f, h)
                            lineTo(w * 0.56f, h / 2)
                            close()
                        }
                    onDrawBehind { drawPath(chevron, Color(0xFFE5A00D)) }
                } else {
                    val outer =
                        androidx.compose.ui.graphics.Path().apply {
                            moveTo(w / 2, 0f)
                            lineTo(w, h)
                            lineTo(0f, h)
                            close()
                        }
                    val brush = Brush.linearGradient(listOf(Color(0xFFAA5CC3), Color(0xFF00A4DC)), Offset(0f, 0f), Offset(w, h))
                    val inner =
                        androidx.compose.ui.graphics.Path().apply {
                            moveTo(w / 2, h * 0.42f)
                            lineTo(w * 0.72f, h * 0.86f)
                            lineTo(w * 0.28f, h * 0.86f)
                            close()
                        }
                    onDrawBehind {
                        drawPath(outer, brush)
                        drawPath(inner, Color.Black.copy(alpha = 0.72f))
                    }
                }
            },
    )
}

/** The server badge of an item, when the screen mixes servers. */
@Composable
private fun BoxScope.ItemServerBadge(item: Item) {
    if (!LocalServerBadges.current) return
    val owner = LocalItemOwners.current[item.id] ?: return
    ServerBadge(owner, Modifier.align(Alignment.TopStart).padding(8.dp))
}

// ----- Watched / unwatched for a whole show or season ----------------------------------------

/**
 * Marks every episode of a show or a season watched or unwatched. Unwatched forgets where the
 * person stopped, so it asks first (Cancel focused). [count]: how many episodes, when known.
 * [askUnwatchedOnly]: skip the choice, straight to the confirmation (a menu already chose).
 */
@Composable
fun MarkAllDialog(
    target: Item,
    label: String,
    count: Int?,
    onDismiss: () -> Unit,
    askUnwatchedOnly: Boolean = false,
    onDone: () -> Unit = {},
) {
    val core = LocalCore.current
    val account = LocalItemOwners.current[target.id] ?: LocalAccount.current
    val ctx = androidx.compose.ui.platform.LocalContext.current
    var confirm by remember { mutableStateOf(askUnwatchedOnly) }
    // A season always offers both: its counts can't tell a started episode (unplayed count =
    // episode count while one is half watched) and its played flag can be stale. Only an exact
    // "0 unplayed" with the played flag hides "watched".
    val offerWatched = if (target.kind == ItemKind.SEASON) !(target.user.played && target.user.unplayedCount == 0u) else !target.user.played

    fun apply(played: Boolean) {
        onDismiss()
        // Not tied to the dialog: a whole show takes a moment, the dialog is gone by then.
        ctx.services.scope.launch {
            val r = runCatching { core.setPlayed(account, target.id, played) }
            kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main) {
                r.onFailure {
                    android.widget.Toast
                        .makeText(ctx, tr("Couldn't change it: {error}", "error" to it.message), android.widget.Toast.LENGTH_LONG)
                        .show()
                }
                ItemsChanged.bump()
                onDone()
            }
        }
    }
    if (confirm) {
        androidx.compose.material3.AlertDialog(
            onDismissRequest = onDismiss,
            containerColor = Background,
            title = {
                Text(
                    if (count != null && count > 0) {
                        trn("Mark all {n} episode of {title} unwatched?", "Mark all {n} episodes of {title} unwatched?", count, "title" to label)
                    } else {
                        tr("Mark all episodes of {title} unwatched?", "title" to label)
                    },
                )
            },
            text = { Text(tr("This forgets where you stopped."), color = Muted) },
            confirmButton = { ActionButton(tr("Mark unwatched"), { apply(false) }, Modifier.ignoreHeldOk()) },
            dismissButton = { ActionButton(tr("Cancel"), onDismiss, Modifier.ignoreHeldOk().focusOnAppear(), primary = true) },
        )
        return
    }
    androidx.compose.material3.AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = Background,
        title = { Text(label) },
        text = {
            Column(Modifier.ignoreHeldOk()) {
                if (offerWatched) {
                    ListRow(
                        if (count != null && count > 0) {
                            trn("Mark all {n} episode watched", "Mark all {n} episodes watched", count)
                        } else {
                            tr("Mark all episodes watched")
                        },
                        Modifier.focusOnAppear(),
                        icon = Icons.Check,
                        onClick = { apply(true) },
                    )
                }
                ListRow(
                    if (count != null && count > 0) {
                        trn("Mark all {n} episode unwatched", "Mark all {n} episodes unwatched", count)
                    } else {
                        tr("Mark all episodes unwatched")
                    },
                    if (!offerWatched) Modifier.focusOnAppear() else Modifier,
                    subtitle = tr("Forgets where you stopped"),
                    icon = Icons.Refresh,
                    onClick = { confirm = true },
                )
            }
        },
        confirmButton = { ActionButton(tr("Close"), onDismiss) },
    )
}

/** A library tab as text with an accent line under the chosen one (Plex's tabs, our colours). */
@Composable
fun TextTab(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val d = LocalDimens.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val scale by animateFloatAsState(if (focused && d.isTv) 1.08f else 1f, tween(140), label = "scale")
    Column(
        modifier
            .pageFocusTracked(focused)
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
            }.clip(RoundedCornerShape(8.dp))
            .background(if (focused) Glass else Color.Transparent)
            .clickable(interactionSource = interaction, indication = null, onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            label,
            color = if (selected || focused) Color.White else Muted,
            style = MaterialTheme.typography.titleSmall,
            fontWeight = androidx.compose.ui.text.font.FontWeight.Bold,
            maxLines = 1,
        )
        Box(
            Modifier
                .padding(top = 6.dp)
                .width(28.dp)
                .height(3.dp)
                .clip(RoundedCornerShape(2.dp))
                .background(if (selected) Accent else Color.Transparent),
        )
    }
}

/** A pill showing the chosen option ("By title ▾"); OK opens the list of the others. */
@Composable
fun DropChip(
    options: List<String>,
    selected: Int,
    onSelect: (Int) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        TabChip("${options.getOrElse(selected) { "" }}  ▾", false, { open = true })
        androidx.compose.material3.DropdownMenu(
            expanded = open,
            onDismissRequest = { open = false },
            containerColor = Color(0xFF1D1D22),
            // Rounded, a little below the chip, and items inset so the focused one is a
            // rounded pill inside the menu (edge to edge it looked cut off on the sides).
            shape = RoundedCornerShape(14.dp),
            offset =
                androidx.compose.ui.unit
                    .DpOffset(0.dp, 6.dp),
        ) {
            options.forEachIndexed { i, o ->
                // Focused: the white outline every other list of choices has (settings, tracks).
                val interaction =
                    remember {
                        androidx.compose.foundation.interaction
                            .MutableInteractionSource()
                    }
                val focused by interaction.collectIsFocusedAsState()
                androidx.compose.material3.DropdownMenuItem(
                    text = {
                        Text(
                            o,
                            color =
                                if (i ==
                                    selected
                                ) {
                                    Accent
                                } else {
                                    OnSurface
                                },
                            fontWeight = if (i == selected) androidx.compose.ui.text.font.FontWeight.Bold else null,
                        )
                    },
                    onClick = {
                        open = false
                        if (i != selected) onSelect(i)
                    },
                    modifier =
                        Modifier
                            .padding(horizontal = 8.dp, vertical = 2.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .then(if (focused) Modifier.border(2.dp, Color.White, RoundedCornerShape(10.dp)) else Modifier),
                    interactionSource = interaction,
                )
            }
        }
    }
}

/** Plex's A–Z bar: a letter jumps to the first title starting with it. */
@Composable
fun AlphabetBar(
    modifier: Modifier = Modifier,
    // Where Left goes from a letter (the first title of the letter last chosen).
    left: FocusRequester? = null,
    onLetter: (String) -> Unit,
) {
    val d = LocalDimens.current
    var last by remember { mutableStateOf<String?>(null) }
    // The 27 letters share the height they have (a TV's grid is short under its header).
    androidx.compose.foundation.layout.BoxWithConstraints(modifier.fillMaxHeight(), contentAlignment = Alignment.Center) {
        val each = ((maxHeight - 12.dp) / 27).coerceIn(10.dp, 18.dp)
        Column(
            Modifier
                .clip(RoundedCornerShape(10.dp))
                .background(Color(0x99111114))
                .padding(vertical = 4.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            for (l in listOf("#") + ('A'..'Z').map { it.toString() }) {
                val interaction = remember { MutableInteractionSource() }
                val focused by interaction.collectIsFocusedAsState()
                val on = focused || last == l
                Box(
                    Modifier
                        .size(width = if (d.isTv) 24.dp else 20.dp, height = each)
                        .focusProperties { if (left != null) this.left = left }
                        .clip(RoundedCornerShape(5.dp))
                        .background(if (focused) Accent else Color.Transparent)
                        .clickable(interactionSource = interaction, indication = null) {
                            last = l
                            onLetter(l)
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        l,
                        color =
                            if (focused) {
                                Color.Black
                            } else if (on) {
                                Accent
                            } else {
                                Muted
                            },
                        modifier = Modifier.wrapContentHeight(unbounded = true),
                        fontWeight = androidx.compose.ui.text.font.FontWeight.Bold,
                        // A line as tall as the letter: the font's padding clipped it in a short cell.
                        style =
                            androidx.compose.ui.text.TextStyle(
                                fontSize = if (each < 14.dp) 10.sp else 11.sp,
                                lineHeight = if (each < 14.dp) 10.sp else 11.sp,
                                platformStyle =
                                    androidx.compose.ui.text
                                        .PlatformTextStyle(includeFontPadding = false),
                            ),
                    )
                }
            }
        }
    }
}

/**
 * Room at a row's edges for its focused element's outline and zoom: the row reaches [x]/[y]
 * past where it sits and pads its content back by as much ([focusRoomPadding]), so nothing
 * moves but the first chip's outline and a zoomed tab are no longer cut by the row's clip.
 */
fun Modifier.focusRoom(
    x: androidx.compose.ui.unit.Dp = 14.dp,
    y: androidx.compose.ui.unit.Dp = 8.dp,
): Modifier =
    layout { m, c ->
        val (px, py) = x.roundToPx() to y.roundToPx()
        // Wider by the room on both sides, minimums included: the size given back must stay
        // within the parent's limits, or Compose centres the row again and it moves.
        val wider =
            androidx.compose.ui.unit.Constraints(
                minWidth = c.minWidth + 2 * px,
                maxWidth = if (c.hasBoundedWidth) c.maxWidth + 2 * px else c.maxWidth,
                minHeight = c.minHeight + 2 * py,
                maxHeight = if (c.hasBoundedHeight) c.maxHeight + 2 * py else c.maxHeight,
            )
        val p = m.measure(wider)
        layout(
            (p.width - 2 * px).coerceIn(c.minWidth, c.maxWidth),
            (p.height - 2 * py).coerceIn(c.minHeight, c.maxHeight),
        ) { p.place(-px, -py) }
    }

fun focusRoomPadding(
    x: androidx.compose.ui.unit.Dp = 14.dp,
    y: androidx.compose.ui.unit.Dp = 8.dp,
) = PaddingValues(horizontal = x, vertical = y)
