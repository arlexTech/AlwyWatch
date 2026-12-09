// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui.screens

import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.repeatOnLifecycle
import be.alwyapps.watch.core.Home
import be.alwyapps.watch.core.downloads.Download
import be.alwyapps.watch.core.downloads.DownloadState
import be.alwyapps.watch.core.media.Item
import be.alwyapps.watch.core.media.ItemKind
import be.alwyapps.watch.core.media.LibraryKind
import be.alwyapps.watch.services
import be.alwyapps.watch.ui.ActionButton
import be.alwyapps.watch.ui.ErrorBanner
import be.alwyapps.watch.ui.Icons
import be.alwyapps.watch.ui.LocalAccount
import be.alwyapps.watch.ui.LocalCore
import be.alwyapps.watch.ui.LocalDimens
import be.alwyapps.watch.ui.LocalNavigator
import be.alwyapps.watch.ui.Muted
import be.alwyapps.watch.ui.Rail
import be.alwyapps.watch.ui.RemoteImage
import be.alwyapps.watch.ui.Route
import be.alwyapps.watch.ui.SkeletonRail
import be.alwyapps.watch.ui.ambient
import be.alwyapps.watch.ui.ambientGlow
import be.alwyapps.watch.ui.backdrop
import be.alwyapps.watch.ui.fadeEdges
import be.alwyapps.watch.ui.logo
import be.alwyapps.watch.ui.rememberSwr
import be.alwyapps.watch.ui.subtitle
import be.alwyapps.watch.ui.tr
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

/** Restores a list's scroll position across cold starts (stored in the core settings). */
@Composable
fun rememberPersistentListState(key: String): LazyListState {
    val core = LocalCore.current
    val saved = remember(key) { core.getSetting("ui.scroll.$key")?.split(',')?.mapNotNull { it.toIntOrNull() } }
    val state = rememberLazyListState(saved?.getOrNull(0) ?: 0, saved?.getOrNull(1) ?: 0)
    DisposableEffect(key) {
        onDispose {
            runCatching {
                core.setSetting(
                    "ui.scroll.$key",
                    "${state.firstVisibleItemIndex},${state.firstVisibleItemScrollOffset}",
                )
            }
        }
    }
    return state
}

/** Hero candidates: what the user is in the middle of, then what is new, with artwork. */
private fun featured(h: Home): List<Item> =
    (h.continueWatching + h.latest.flatMap { it.items.take(4) })
        .distinctBy { if (it.kind == ItemKind.EPISODE) it.seriesId ?: it.id else it.id }
        .filter { it.backdrop() != null }
        .take(8)

/** The page to open: an episode in the hero opens its show. */
private fun Item.detailId(): String = if (kind == ItemKind.EPISODE) seriesId ?: id else id

@Composable
fun HomeScreen() {
    val core = LocalCore.current
    val account = LocalAccount.current
    val d = LocalDimens.current
    // Several servers shown together (default) or only the current account (Settings).
    val accounts = remember { runCatching { core.accounts() }.getOrDefault(emptyList()).map { it.id } }
    val combined = accounts.size > 1 && runCatching { core.getSetting(COMBINED_KEY) }.getOrNull() != "0"
    val ids = if (combined) preferredFirst(core, accounts) else listOf(account)
    val homes =
        ids.map { a ->
            androidx.compose.runtime.key(a) {
                rememberSwr(
                    a,
                    cached = { core.cachedHome(a) },
                    refresh = { force -> core.refreshHome(a, force) },
                )
            }
        }
    val parts = ids.zip(homes).mapNotNull { (a, h) -> h.value?.let { a to it } }
    val merged = remember(parts) { if (parts.isEmpty()) null else mergeHomes(parts) }
    val error = homes.firstNotNullOfOrNull { it.error }
    val reload = { homes.forEach { it.reload() } }
    // Watched state changed from an item's menu: the rails follow.
    val changed = be.alwyapps.watch.ui.ItemsChanged.version
    LaunchedEffect(changed) { if (changed > 0) reload() }
    // The player stopped: its place shows at once from the cache (the server's answer follows).
    val local = be.alwyapps.watch.ui.ItemsChanged.local
    LaunchedEffect(local) { if (local > 0) homes.forEach { it.showCached() } }
    // "Fully drawn" = rails on screen (from cache or network), for startup benchmarks.
    androidx.activity.compose.ReportDrawnWhen { merged != null || error != null }
    androidx.compose.runtime.CompositionLocalProvider(
        LocalOwners provides (merged?.second ?: emptyMap()),
        be.alwyapps.watch.ui.LocalServerBadges provides combined,
    ) {
        if (d.isTv) TvHome(merged?.first, error, reload) else PhoneHome(merged?.first, error, reload)
    }
}

/** Setting: "0" shows only the current account's server on the home; anything else, all. */
const val COMBINED_KEY = "ui.combined"

/** Setting: the account whose copy wins when a title is on several servers. */
const val PREFERRED_KEY = "ui.preferred_account"

internal fun preferredFirst(
    core: be.alwyapps.watch.core.AlwyWatch,
    accounts: List<String>,
): List<String> {
    val pref = runCatching { core.getSetting(PREFERRED_KEY) }.getOrNull()
    return accounts.sortedBy { if (it == pref) 0 else 1 }
}

/** Which account each item (and library) of a combined home comes from. */
private val LocalOwners = be.alwyapps.watch.ui.LocalItemOwners

/** The same title on two servers (rules in the core, shared with the desktop app). */
internal fun Item.sameAs(): String =
    be.alwyapps.watch.core
        .sameAs(this)

/**
 * Several homes as one (the core merges: duplicates from the preferred, first, server; one
 * continue-watching row by recency). Returns the home and the owner account of every item and
 * library.
 */
private fun mergeHomes(homes: List<Pair<String, Home>>): Pair<Home, Map<String, String>> {
    val m =
        be.alwyapps.watch.core
            .mergeHomes(
                homes.map { (a, h) ->
                    be.alwyapps.watch.core
                        .AccountHome(a, h)
                },
            )
    return m.home to m.owners
}

/**
 * Accounts shown from downloads only (downloads mode, or their server doesn't answer): their
 * library pages list only what is on the phone. Set by the home.
 */
object DownloadsOnly {
    var accounts by mutableStateOf(emptySet<String>())
}

@Composable
private fun Rails(
    h: Home,
    onFocus: ((Item) -> Unit)?,
    // Accounts whose server doesn't answer (all of them in downloads mode): only downloads.
    unreachable: Set<String> = emptySet(),
    onLeavingFocus: ((be.alwyapps.watch.core.keep.LeavingItem) -> Unit)? = null,
) {
    val core = LocalCore.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val owners = LocalOwners.current
    val me = LocalAccount.current
    val off = { id: String -> (owners[id] ?: me) in unreachable }
    // Offline, a show opens its page when it was saved with its downloads, else the list of
    // its downloaded episodes.
    val open: (Item) -> Unit = {
        val acct = owners[it.id] ?: me
        if (off(it.id) && it.kind == ItemKind.SERIES && runCatching { core.cachedItem(acct, it.id) }.getOrNull() == null) {
            nav.push(Route.DownloadedShow(it.id, it.title))
        } else {
            nav.push(Route.Detail(it.id, account = owners[it.id]))
        }
    }
    val first =
        when {
            h.continueWatching.isNotEmpty() -> "resume"
            else ->
                h.latest
                    .firstOrNull { it.items.isNotEmpty() }
                    ?.library
                    ?.id
        }
    // Like Plex: in progress and next episodes together, most recently watched first, as
    // posters with progress (an episode shows its show's poster), on TV too.
    val account = LocalAccount.current
    Rail(
        tr("Continue watching"),
        h.continueWatching,
        open,
        onFocus,
        focusKey = "home",
        defaultFocus = first == "resume",
        continueWatching = true,
        onSeeAll = {
            ContinueWatchingList.items = h.continueWatching.map { (owners[it.id] ?: account) to it }
            nav.push(Route.ContinueWatching)
        },
    )
    // After what the user is watching, before the "new" rails.
    if (core.keepActive() && me !in unreachable) {
        // Invitations to watch together waiting for an answer (nothing when there are none).
        TogetherRail()
        // Not when Maintainerr doesn't answer the AlwyWatch server.
        if (be.alwyapps.watch.ui
                .keepServices()
                .leavingSoon
        ) {
            LeavingSoonRail(onLeavingFocus)
        }
    }
    val servers = remember(account) { runCatching { core.accounts() }.getOrDefault(emptyList()).associate { it.id to it.serverName } }
    for (rail in h.latest) {
        // A show card says what is new for it and opens that: its one new episode, or the show
        // on the season concerned (offline, notes are dropped: the show's downloads open).
        val notes = remember(rail.notes) { rail.notes.associateBy { it.itemId } }
        val openNoted: (Item) -> Unit = { item ->
            val n = notes[item.id]
            when {
                n == null -> open(item)
                n.openId != n.itemId -> nav.push(Route.Detail(n.openId, account = owners[item.id]))
                else -> nav.push(Route.Detail(item.id, season = n.openSeasonId, account = owners[item.id]))
            }
        }
        Rail(
            tr("Recently added in {library}", "library" to rail.library.title),
            rail.items,
            openNoted,
            onFocus,
            focusKey = "home",
            defaultFocus = first == rail.library.id,
            // The servers the rail comes from ("HomePlex · HomeJelly" when combined).
            subtitle =
                (
                    rail.items
                        .mapNotNull { owners[it.id] }
                        .distinct()
                        .ifEmpty { listOf(account) }
                ).mapNotNull { servers[it] }
                    .joinToString(" · ")
                    .takeIf { !d.isTv && it.isNotEmpty() },
            onSeeAll = { nav.push(Route.Library(rail.library.id, rail.library.title, owners[rail.library.id], recent = true)) },
            labels = remember(notes) { notes.mapValues { it.value.label } },
        )
    }
}

// ----- Phone / tablet -------------------------------------------------------------------------

@Composable
private fun PhoneHome(
    h: Home?,
    error: String?,
    reload: () -> Unit,
) {
    val owners = LocalOwners.current
    val account = LocalAccount.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val core = LocalCore.current
    // Accounts whose server doesn't answer right now (ServerStatus keeps trying).
    var unreachable by remember(account) { mutableStateOf(emptySet<String>()) }
    // Downloads mode: the same home, made of what is on this phone (the top bar toggles it).
    var offline by remember { mutableStateOf(runCatching { core.getSetting("ui.downloads_mode") }.getOrNull() == "1") }
    val setOffline = { on: Boolean ->
        offline = on
        runCatching { core.setSetting("ui.downloads_mode", if (on) "1" else "0") }
    }
    Column(Modifier.fillMaxSize()) {
        HomeTopBar(offline) { setOffline(!offline) }
        val (downloads, _) = rememberDownloads()
        // The accounts this home shows (all of them when servers are shown together).
        val shownAccounts = owners.values.toSet().ifEmpty { setOf(account) }
        val completed = downloads.filter { it.accountId in shownAccounts && it.state == DownloadState.COMPLETED }
        val running = downloads.filter { it.accountId in shownAccounts && it.state != DownloadState.COMPLETED }
        val active = running.size
        // Overall progress of what is downloading.
        val runningTotal = running.sumOf { (it.total ?: 0uL).toLong() }
        val runningPct = if (runningTotal > 0) (running.sumOf { it.downloaded.toLong() } * 100 / runningTotal).toInt() else null
        // Downloads mode, or servers that don't answer: from those, only what is downloaded.
        val off = if (offline) shownAccounts else unreachable
        androidx.compose.runtime.SideEffect { DownloadsOnly.accounts = off }
        val offlineResult =
            if (off.isNotEmpty() && h != null) {
                remember(h, off, completed.map { it.accountId to it.itemId }) {
                    offlineHome(h, completed, off, { id -> owners[id] ?: account }, { acct, lib ->
                        runCatching {
                            core
                                .downloadedItems(
                                    acct,
                                    be.alwyapps.watch.core.media.ItemQuery(
                                        lib,
                                        0u,
                                        20u,
                                        be.alwyapps.watch.core.media.SortBy.DATE_ADDED,
                                        true,
                                        unplayedOnly = false,
                                        search = null,
                                        genreId = null,
                                        collectionId = null,
                                    ),
                                ).page.items
                        }.getOrDefault(emptyList())
                    })
                }
            } else {
                null
            }
        val shown = offlineResult?.first ?: h
        androidx.compose.runtime.CompositionLocalProvider(LocalOwners provides (owners + offlineResult?.second.orEmpty())) {
            LazyColumn(
                Modifier.fillMaxSize(),
                state = rememberPersistentListState("home.$account"),
            ) {
                if (offline && active > 0) {
                    item(key = "active") {
                        ActionButton(
                            runningPct?.let { tr("Downloading {count} · {percent}% · manage", "count" to active, "percent" to it) }
                                ?: tr("Downloading {count} · manage", "count" to active),
                            { nav.push(Route.ManageDownloads) },
                            Modifier.padding(horizontal = d.gutter, vertical = 8.dp),
                            icon = Icons.Download,
                        )
                    }
                }
                if (!offline) {
                    item(key = "status") {
                        ServerStatus(shownAccounts.toList(), onDownloads = { setOffline(true) }) { failed ->
                            // A server answers again: refresh what the cache showed.
                            if ((unreachable - failed).isNotEmpty()) reload()
                            unreachable = failed
                        }
                    }
                }
                // The status card already says what is wrong with the server.
                if (off.isEmpty()) error?.let { msg -> item(key = "error") { ErrorBanner(msg, reload) } }
                val h = shown
                if (h == null) {
                    if (off.isEmpty()) items(3) { SkeletonRail() }
                } else {
                    // Offline too: their pages list what is on the phone.
                    val libraries = h.libraries.filter { it.kind != LibraryKind.OTHER }
                    if (libraries.isNotEmpty()) {
                        item(key = "libraries") {
                            LazyRow(
                                contentPadding = PaddingValues(start = d.gutter, end = d.gutter, top = 4.dp),
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                            ) {
                                items(libraries, key = { it.id }) { lib ->
                                    ActionButton(
                                        lib.title,
                                        { nav.push(Route.Library(lib.id, lib.title, owners[lib.id])) },
                                        icon = if (lib.kind == LibraryKind.SHOWS) Icons.Tv else Icons.Movie,
                                    )
                                }
                            }
                        }
                    }
                    item(key = "rails") { Column { Rails(h, null, off) } }
                    if (h.continueWatching.isEmpty() && h.latest.all { it.items.isEmpty() }) {
                        item {
                            Text(
                                if (off.isNotEmpty()) tr("Nothing downloaded yet. Download from a movie or show page.") else tr("Nothing here yet."),
                                Modifier.padding(d.gutter),
                                color = Muted,
                            )
                        }
                    }
                }
                item { Spacer(Modifier.height(32.dp)) }
            }
        }
    }
}

/**
 * The home with, from the servers in [off] (all of them in downloads mode), only what is
 * downloaded: in-progress and next episodes that are on the phone, downloaded movies and shows
 * in their library's rail. The other servers' rails stay as they are. Rails left empty
 * disappear.
 */
private fun offlineHome(
    h: Home,
    completed: List<Download>,
    off: Set<String>,
    ownerOf: (String) -> String,
    downloaded: (account: String, library: String) -> List<Item>,
): Pair<Home, Map<String, String>> {
    val owners = mutableMapOf<String, String>()
    val ids = completed.filter { it.accountId in off }.map { it.itemId }.toSet()
    // Each library's downloaded movies and shows, newest download first (as on the server).
    val rail = { lib: be.alwyapps.watch.core.media.MediaLibrary ->
        val acct = ownerOf(lib.id)
        downloaded(acct, lib.id).also { items -> items.forEach { owners[it.id] = acct } }
    }
    val latest =
        h.latest.map { r -> if (ownerOf(r.library.id) !in off) r else r.copy(items = rail(r.library), notes = emptyList()) }
    // Libraries without a "Recently added" row on the server's home get one with their downloads.
    val more =
        h.libraries
            .filter { l -> l.kind != LibraryKind.OTHER && ownerOf(l.id) in off && latest.none { it.library.id == l.id } }
            .map { l ->
                be.alwyapps.watch.core
                    .LibraryRail(l, rail(l), emptyList())
            }
    val continueWatching = h.continueWatching.filter { ownerOf(it.id) !in off || it.id in ids }
    return h.copy(continueWatching = continueWatching, latest = latest + more) to owners
}

/** Plex-style bar: the name on the left; search, downloads and you (settings) on the right. */
@Composable
private fun HomeTopBar(
    offline: Boolean,
    onToggleDownloads: () -> Unit,
) {
    val core = LocalCore.current
    val account = LocalAccount.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val me = remember(account) { runCatching { core.accounts() }.getOrNull()?.firstOrNull { it.id == account } }
    Row(
        Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .padding(start = d.gutter, end = d.gutter - 6.dp, top = 6.dp, bottom = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            androidx.compose.ui.text.buildAnnotatedString {
                append("alwy")
                pushStyle(
                    androidx.compose.ui.text
                        .SpanStyle(color = be.alwyapps.watch.ui.Accent),
                )
                append("watch")
                pop()
            },
            Modifier.weight(1f),
            style =
                MaterialTheme.typography.headlineMedium.copy(
                    fontWeight =
                        androidx.compose.ui.text.font
                            .FontWeight(800),
                ),
        )
        // Play on the TV: shown while one of my TVs has AlwyWatch open.
        if (be.alwyapps.watch.remote.RemotePhone.devices
                .isNotEmpty()
        ) {
            TopIcon(Icons.Tv, tr("Play on the TV")) { nav.push(Route.Remote(null)) }
        }
        TopIcon(Icons.Bookmark, tr("My list")) { nav.push(Route.Watchlist) }
        TopIcon(Icons.Search, tr("Search")) { nav.push(Route.Search) }
        TopIcon(Icons.Download, if (offline) tr("Leave downloads") else tr("Downloads"), active = offline, onClick = onToggleDownloads)
        // You: with several profiles on the device, who's watching (one tap to switch, and the
        // settings); else straight to the settings.
        val ctx = androidx.compose.ui.platform.LocalContext.current
        val profile =
            remember {
                ctx.services.profiles
                    .list()
                    .takeIf { it.size > 1 }
                    ?.firstOrNull { it.id == ctx.services.profile }
            }
        var switching by remember { mutableStateOf(false) }
        if (switching) {
            ProfileSwitcher(onDismiss = { switching = false }, onSettings = {
                switching = false
                nav.push(Route.Settings)
            })
        }
        Box(
            Modifier
                .padding(start = 6.dp)
                .size(38.dp)
                .clip(androidx.compose.foundation.shape.CircleShape)
                .background(Brush.linearGradient(listOf(be.alwyapps.watch.ui.Accent, Color(0xFFFF6A3D))))
                .clickable(
                    onClickLabel = if (profile != null) tr("Switch profile, settings") else tr("Settings"),
                    role = androidx.compose.ui.semantics.Role.Button,
                ) { if (profile != null) switching = true else nav.push(Route.Settings) },
            contentAlignment = Alignment.Center,
        ) {
            Text(
                (profile?.name ?: me?.userName)?.firstOrNull()?.uppercase() ?: "?",
                color = Color.Black,
                style = MaterialTheme.typography.titleMedium,
            )
        }
    }
}

@Composable
private fun TopIcon(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    active: Boolean = false,
    onClick: () -> Unit,
) {
    Box(
        Modifier
            .size(44.dp)
            .clip(androidx.compose.foundation.shape.CircleShape)
            .background(if (active) be.alwyapps.watch.ui.Accent else Color.Transparent)
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) { androidx.compose.material3.Icon(icon, label, Modifier.size(24.dp), tint = if (active) Color.Black else be.alwyapps.watch.ui.OnSurface) }
}

/**
 * While a server does not answer: "Looking for <server>…", then why it can't be reached, with
 * Retry; the home meanwhile shows only what is downloaded from it. Tries again in the background
 * (after 15 s, then less and less often, up to every 5 minutes: one small request each time),
 * when a network comes back and when the app comes back to the front.
 */
@Composable
private fun ServerStatus(
    accounts: List<String>,
    onDownloads: () -> Unit,
    onUnreachable: (Set<String>) -> Unit,
) {
    val core = LocalCore.current
    val ctx = LocalContext.current
    val d = LocalDimens.current
    val names =
        remember(accounts) {
            val all = runCatching { core.accounts() }.getOrNull().orEmpty().associate { it.id to it.serverName }
            accounts.associateWith { all[it] ?: tr("your server") }
        }
    // Account → why its server can't be reached.
    var failed by remember(accounts) { mutableStateOf(emptyMap<String, String>()) }
    var checking by remember(accounts) { mutableStateOf(true) }
    var attempt by remember { androidx.compose.runtime.mutableIntStateOf(0) }
    // Short checks stay invisible: "Looking for…" shows only after a moment without an answer.
    var slow by remember { mutableStateOf(false) }
    val cm = remember { ctx.getSystemService(android.net.ConnectivityManager::class.java) }
    DisposableEffect(cm) {
        val cb =
            object : android.net.ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: android.net.Network) {
                    if (failed.isNotEmpty()) attempt++
                }
            }
        runCatching { cm?.registerDefaultNetworkCallback(cb) }
        onDispose { runCatching { cm?.unregisterNetworkCallback(cb) } }
    }
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(accounts, attempt) {
        // Only while the app is in front; back in front, checked again.
        lifecycle.repeatOnLifecycle(androidx.lifecycle.Lifecycle.State.STARTED) {
            var wait = 15_000L
            while (true) {
                checking = true
                slow = false
                val reveal =
                    launch {
                        kotlinx.coroutines.delay(1200)
                        slow = true
                    }
                val online =
                    cm?.getNetworkCapabilities(cm.activeNetwork)?.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET) == true
                val result =
                    if (!online) {
                        accounts.associateWith { tr("You're offline.") }
                    } else {
                        kotlinx.coroutines
                            .coroutineScope {
                                accounts.map { a -> async { a to pingError(core, a) } }.awaitAll()
                            }.mapNotNull { (a, e) -> e?.let { a to it } }
                            .toMap()
                    }
                reveal.cancel()
                checking = false
                failed = result
                onUnreachable(result.keys)
                if (result.isEmpty()) break
                kotlinx.coroutines.delay(wait)
                wait = (wait * 2).coerceAtMost(300_000L)
            }
        }
    }
    if (failed.isEmpty() && !(checking && slow)) return
    Column(
        Modifier
            .fillMaxWidth()
            .padding(horizontal = d.gutter, vertical = 8.dp)
            .clip(RoundedCornerShape(d.radius + 4.dp))
            .background(be.alwyapps.watch.ui.SurfaceColor)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            if (failed.isNotEmpty() && !checking) {
                Box(
                    Modifier
                        .size(10.dp)
                        .clip(androidx.compose.foundation.shape.CircleShape)
                        .background(be.alwyapps.watch.ui.Danger),
                )
            } else {
                androidx.compose.material3.CircularProgressIndicator(Modifier.size(20.dp), color = be.alwyapps.watch.ui.Accent, strokeWidth = 2.5.dp)
            }
            Column(Modifier.weight(1f)) {
                val down =
                    failed.keys
                        .mapNotNull { names[it] }
                        .distinct()
                        .joinToString(" · ")
                Text(
                    if (failed.isNotEmpty()) {
                        tr("Can't reach {server}", "server" to down)
                    } else {
                        tr("Looking for {server}…", "server" to names.values.distinct().joinToString(" · "))
                    },
                    style = MaterialTheme.typography.titleSmall,
                )
                Text(
                    if (failed.isNotEmpty()) {
                        failed.values.first() + "\n" + tr("Only what you downloaded from it is shown. Trying again in the background.")
                    } else {
                        tr("Your downloads are ready if you don't want to wait.")
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = Muted,
                    maxLines = 4,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (failed.isNotEmpty()) {
            androidx.compose.foundation.layout.FlowRow(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                ActionButton(if (checking) tr("Trying again…") else tr("Retry"), { if (!checking) attempt++ }, icon = Icons.Refresh)
                ActionButton(tr("Go to downloads"), onDownloads, icon = Icons.Download)
            }
        } else {
            ActionButton(tr("Go to downloads"), onDownloads, primary = true, icon = Icons.Download)
        }
    }
}

/** Why the server of [account] can't be reached, or null when it answers. */
private suspend fun pingError(
    core: be.alwyapps.watch.core.AlwyWatch,
    account: String,
): String? =
    try {
        core.ping(account)
        null
    } catch (e: be.alwyapps.watch.core.CoreException) {
        e.message ?: tr("Unknown error")
    }

/** The title's logo art when the server has one, otherwise the title in big type. */
@Composable
fun TitleArt(
    item: Item,
    maxWidth: Dp,
    big: Boolean = false,
) {
    val title = if (item.kind == ItemKind.EPISODE) item.seriesTitle ?: item.title else item.title
    val logo = item.logo()
    if (logo != null) {
        RemoteImage(
            item.detailId(),
            logo,
            maxWidth,
            Modifier.widthIn(max = maxWidth).heightIn(max = if (big) 130.dp else 90.dp).fillMaxWidth(),
            contentScale = ContentScale.Fit,
            contentDescription = title,
            background = Color.Transparent,
            alignment = Alignment.CenterStart,
        )
    } else {
        Text(
            title,
            Modifier.widthIn(max = maxWidth),
            style = if (big) MaterialTheme.typography.displayMedium else MaterialTheme.typography.displaySmall,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
fun HeroMeta(
    item: Item,
    label: String? = null,
    /** Scores from Seerr (title pages): they replace the server's own star, with their logos. */
    scores: be.alwyapps.watch.core.seerr.SeerrRatings? = null,
) {
    val sourced = scores != null && (scores.tmdb != null || scores.imdb != null || scores.critics != null || scores.audience != null)
    val parts =
        listOfNotNull(
            if (label != null) {
                label
            } else if (item.kind == ItemKind.EPISODE) {
                listOfNotNull(
                    if (item.seasonNumber != null && item.episodeNumber != null) {
                        tr("S{season} · E{episode}", "season" to item.seasonNumber, "episode" to item.episodeNumber)
                    } else {
                        null
                    },
                    item.runtimeMs?.let {
                        be.alwyapps.watch.ui
                            .formatRuntime(it.toLong())
                    },
                ).joinToString(" · ").ifEmpty { null }
            } else {
                item.subtitle().ifEmpty { null }
            },
            item.officialRating,
            item.communityRating?.takeIf { !sourced }?.let { "★ %.1f".format(it) },
            item.genres
                .take(2)
                .joinToString(", ")
                .ifEmpty { null },
        )
    Text(parts.joinToString("  ·  "), style = MaterialTheme.typography.bodyMedium, color = Muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
    if (sourced) {
        be.alwyapps.watch.ui
            .Ratings(scores?.tmdb, scores)
    }
}

// ----- TV -------------------------------------------------------------------------------------

@Composable
private fun TvHome(
    h: Home?,
    error: String?,
    reload: () -> Unit,
) {
    val d = LocalDimens.current
    val featured = remember(h) { h?.let(::featured).orEmpty() }
    // Read only by the artwork, the text and the glow below: a new hero redraws those, it
    // doesn't recompose the home (and every card of every row with it).
    val hero =
        remember(featured) {
            val remembered = be.alwyapps.watch.ui.FocusMemory["home"]
            val all = h?.let { it.continueWatching + it.latest.flatMap { r -> r.items } }.orEmpty()
            mutableStateOf(all.firstOrNull { remembered?.endsWith("|${it.id}") == true && it.backdrop() != null } ?: featured.firstOrNull())
        }
    // The hero follows the focused card once focus rests: rapid ←/→ through a row costs no
    // artwork decode or cross-fade per card (on a Chromecast that dropped to a few fps).
    // A flow, not state read here: a focus move doesn't recompose the home at all.
    // An Item, or a "Leaving soon" card (a LeavingItem: shown with its deletion label).
    val focused = remember { kotlinx.coroutines.flow.MutableStateFlow<Any?>(null) }
    // The leaving-soon card the hero shows (null for any other card).
    val heroLeaving = remember { mutableStateOf<be.alwyapps.watch.core.keep.LeavingItem?>(null) }
    val core = LocalCore.current
    // Keyed on the hero state too: a refreshed home makes a new one, and the old collector
    // would keep updating the discarded state (the hero then stopped following focus).
    LaunchedEffect(focused, hero) {
        focused.collectLatest { f ->
            when (f) {
                is Item -> {
                    kotlinx.coroutines.delay(300)
                    heroLeaving.value = null
                    hero.value = f
                }
                is be.alwyapps.watch.core.keep.LeavingItem -> {
                    kotlinx.coroutines.delay(300)
                    // Its title on the synced account's server, when cached (artwork, logo);
                    // else the hero shows its title, year and deletion date only.
                    val owner = runCatching { core.keepConnection()?.accountId }.getOrNull()
                    val id = f.serverItemId
                    hero.value =
                        if (owner != null && id != null) {
                            runCatching { core.cachedItem(owner, id)?.item }.getOrNull()
                        } else {
                            null
                        }
                    heroLeaving.value = f
                }
            }
        }
    }
    // A refresh that adds a row above the focused card (Continue watching after playing) pushes
    // it down, off screen: once laid out, it comes back to its place under the hero.
    val page = be.alwyapps.watch.ui.LocalPageFocus.current
    LaunchedEffect(h) {
        if (h != null) {
            androidx.compose.runtime.withFrameNanos {}
            runCatching { page?.lastInView?.bringIntoView() }
        }
    }
    val onFocus = remember(focused) { { it: Item -> focused.value = it } }
    val onLeavingFocus = remember(focused) { { it: be.alwyapps.watch.core.keep.LeavingItem -> focused.value = it } }
    BoxWithConstraints(Modifier.fillMaxSize().ambientGlow { hero.value?.ambient() }) {
        val screenH = maxHeight
        // Artwork on the right two thirds, fading into the background on the left and bottom.
        // Own drawing layers (here, the hero text and the rows): a moving row redraws itself,
        // not the whole screen with the glow and the artwork.
        HeroArt(
            hero,
            Modifier
                .align(Alignment.TopEnd)
                .fillMaxWidth()
                .height(screenH * 0.78f)
                .graphicsLayer(),
        )
        Column(Modifier.fillMaxSize()) {
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(screenH * 0.46f)
                    .graphicsLayer()
                    .padding(start = d.gutter, top = 36.dp, end = d.gutter),
            ) {
                // A "recently added" show says what is new for it in the hero's line.
                val labels =
                    remember(h) {
                        h
                            ?.latest
                            ?.flatMap { it.notes }
                            ?.associate { it.itemId to it.label }
                            .orEmpty()
                    }
                HeroText(hero, labels, heroLeaving)
            }
            // Focused row pinned just below the hero (room for its title).
            be.alwyapps.watch.ui.TvScrollSpec(leading = 58.dp) {
                LazyColumn(Modifier.fillMaxWidth().weight(1f).graphicsLayer()) {
                    error?.let { msg -> item(key = "error") { ErrorBanner(msg, reload) } }
                    if (h == null) {
                        items(2) { SkeletonRail() }
                    } else {
                        item(key = "rails") { Column { Rails(h, onFocus, onLeavingFocus = onLeavingFocus) } }
                    }
                    item { Spacer(Modifier.height(400.dp)) }
                }
            }
        }
    }
}

@Composable
private fun HeroArt(
    hero: androidx.compose.runtime.State<Item?>,
    modifier: Modifier,
) {
    Crossfade(hero.value, modifier, animationSpec = tween(350), label = "hero") { item ->
        if (item != null) {
            // Faded to transparent (not darkened) so it melts into the ambient glow.
            // 1280 px is plenty for artwork faded into the background (2560 before: four
            // times the pixels, and it pushed posters out of the memory cache).
            RemoteImage(
                item.id,
                item.backdrop(),
                640.dp,
                Modifier.fillMaxSize().fadeEdges(bottomFrom = 0.4f, leftTo = 0.6f),
                background = Color.Transparent,
            )
        }
    }
}

@Composable
private fun HeroText(
    hero: androidx.compose.runtime.State<Item?>,
    labels: Map<String, String>,
    leaving: androidx.compose.runtime.State<be.alwyapps.watch.core.keep.LeavingItem?>,
) {
    Crossfade(hero.value to leaving.value, animationSpec = tween(250), label = "heroText") { (item, gone) ->
        if (item != null || gone != null) {
            Column(Modifier.fillMaxWidth(0.48f), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                // A fixed slot: logos differ in height (and are empty until loaded), titles
                // without one take one or two lines. The text below must not move from one
                // focused card to the next.
                Box(Modifier.height(130.dp).fillMaxWidth(), contentAlignment = Alignment.BottomStart) {
                    if (item != null) {
                        TitleArt(item, 400.dp, big = true)
                    } else if (gone != null) {
                        Text(
                            gone.title,
                            Modifier.widthIn(max = 400.dp),
                            style = MaterialTheme.typography.displayMedium,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
                if (gone != null) {
                    // A "Leaving soon" card: its year and kind, and when it goes.
                    Text(
                        listOfNotNull(
                            gone.year?.toString(),
                            if (gone.kind == "show") tr("Show") else tr("Movie"),
                            gone.leavesLabel(),
                        ).joinToString("  ·  "),
                        style = MaterialTheme.typography.bodyMedium,
                        color = Muted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                } else if (item != null) {
                    HeroMeta(item, labels[item.id])
                }
                item?.overview?.let {
                    Text(it, style = MaterialTheme.typography.bodyMedium, color = Muted, maxLines = 3, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
}
