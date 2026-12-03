// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.unit.dp
import be.alwyapps.watch.core.AlwyWatch
import be.alwyapps.watch.core.CoreException
import be.alwyapps.watch.core.media.Item
import be.alwyapps.watch.core.media.ItemKind
import be.alwyapps.watch.core.media.ItemQuery
import be.alwyapps.watch.core.media.SortBy
import be.alwyapps.watch.ui.ErrorBanner
import be.alwyapps.watch.ui.LocalAccount
import be.alwyapps.watch.ui.LocalCore
import be.alwyapps.watch.ui.LocalDimens
import be.alwyapps.watch.ui.LocalNavigator
import be.alwyapps.watch.ui.Muted
import be.alwyapps.watch.ui.PosterCard
import be.alwyapps.watch.ui.Route
import be.alwyapps.watch.ui.focusRoom
import be.alwyapps.watch.ui.rememberFocus
import be.alwyapps.watch.ui.tr
import be.alwyapps.watch.ui.trn
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.launch

private const val PAGE = 60

/** Pages of a library, each loaded cache-first; the next page is fetched well before the end. */
private class Pager(
    private val core: AlwyWatch,
    private val account: String,
    private val libraryId: String,
    private val sort: SortBy,
    private val descending: Boolean,
    private val genreId: String? = null,
    private val collectionId: String? = null,
    private val unplayedOnly: Boolean = false,
    /** The server doesn't answer (or downloads mode): only what is on the phone. */
    private val downloadsOnly: Boolean = false,
) {
    val items = mutableStateListOf<Item>()
    var total by mutableIntStateOf(-1)
    var error by mutableStateOf<String?>(null)
    private var loading = false

    fun query(start: Int) =
        ItemQuery(
            libraryId,
            start.toUInt(),
            PAGE.toUInt(),
            sort,
            descending,
            unplayedOnly = unplayedOnly,
            search = null,
            genreId = genreId,
            collectionId = collectionId,
        )

    /** Synchronously fills every page we already have on disk, so the grid appears complete. */
    fun loadCached() {
        if (downloadsOnly) {
            downloaded()
            return
        }
        var start = 0
        while (true) {
            val page = runCatching { core.cachedItems(account, query(start)) }.getOrNull()?.page ?: break
            items.addAll(page.items)
            total = page.total.toInt()
            start += PAGE
            if (page.items.size < PAGE) break
        }
    }

    suspend fun refreshFirst() = if (downloadsOnly) downloaded() else load(0, replace = true)

    /** Everything downloaded from this library at once (local, a handful of titles). */
    private fun downloaded() {
        val page =
            runCatching {
                core.downloadedItems(account, query(0).copy(limit = 10_000u)).page
            }.getOrNull() ?: return
        items.clear()
        items.addAll(page.items)
        total = page.total.toInt()
    }

    /** The A–Z bar: every page up to [index] (fetched together), so the grid can go there. */
    suspend fun loadUntil(index: Int) {
        if (downloadsOnly || index < items.size) return
        val starts = (items.size until index + 1 step PAGE).toList()
        val pages =
            kotlinx.coroutines.coroutineScope {
                starts.map { st -> async { runCatching { core.refreshItems(account, query(st), false).page }.getOrNull() } }.awaitAll()
            }
        val have = items.mapTo(HashSet()) { it.id }
        for (page in pages) {
            page ?: break
            items.addAll(page.items.filter { have.add(it.id) })
            total = page.total.toInt()
        }
    }

    suspend fun loadMoreIfNeeded(lastVisible: Int) {
        if (downloadsOnly || loading || error != null) return
        if (total >= 0 && items.size >= total) return
        if (lastVisible >= items.size - PAGE / 2) load(items.size, replace = false)
    }

    private suspend fun load(
        start: Int,
        replace: Boolean,
    ) {
        loading = true
        try {
            val page = core.refreshItems(account, query(start), false).page
            if (replace) {
                // Keep cached pages beyond the first; they revalidate as the user scrolls.
                for (i in page.items.indices) if (i < items.size) items[i] = page.items[i] else items.add(page.items[i])
                // A title added or moved since the cache was written can now also sit further
                // down: one id twice crashed the grid (its keys must be unique).
                val first = page.items.mapTo(HashSet()) { it.id }
                var i = page.items.size
                while (i < items.size) if (items[i].id in first) items.removeAt(i) else i++
            } else {
                // The server's offsets shifted (a title added): its first one may already be here.
                val have = items.mapTo(HashSet()) { it.id }
                items.addAll(page.items.filter { have.add(it.id) })
            }
            total = page.total.toInt()
            error = null
        } catch (e: CoreException) {
            error = e.message
        } finally {
            loading = false
        }
    }
}

private enum class LibTab {
    RECOMMENDED,
    BROWSE,
    COLLECTIONS,
    CATEGORIES,
    ;

    fun label(): String =
        when (this) {
            RECOMMENDED -> tr("Recommended")
            BROWSE -> tr("Library")
            COLLECTIONS -> tr("Collections")
            CATEGORIES -> tr("Categories")
        }
}

/**
 * A library like Plex: Recommended (the home rails, only this library's kind), Browse (the
 * whole library, sortable), Collections and Categories (genres). The tab is kept for BACK.
 */
@Composable
fun LibraryScreen(
    id: String,
    title: String,
    recent: Boolean = false,
) {
    val core = LocalCore.current
    val account = LocalAccount.current
    val d = LocalDimens.current
    // Server out of reach (or downloads mode): only its Library tab, listing what is downloaded.
    val downloadsOnly = account in DownloadsOnly.accounts
    // "See all" of Recently added has its own: Back from it finds the library's tab as it was.
    val tabKey = "ui.libtab.$account.$id" + if (recent) ".recent" else ""
    // Opened anew (menu, home): Recommended, focus on it. Back from a title or a category:
    // the tab (and the focused title) it was on.
    val nav = LocalNavigator.current
    val back = remember(id) { nav.returning }
    var tab by remember(id) {
        if (!back) {
            be.alwyapps.watch.ui.FocusMemory
                .forget("lib.$id")
        }
        val asked = LibraryTabs.pending?.takeIf { it.first == id }?.second
        LibraryTabs.pending = null
        val t =
            when {
                asked != null -> runCatching { LibTab.valueOf(asked) }.getOrDefault(LibTab.RECOMMENDED)
                back -> runCatching { LibTab.valueOf(core.getSetting(tabKey) ?: "") }.getOrDefault(LibTab.RECOMMENDED)
                recent -> LibTab.BROWSE
                else -> LibTab.RECOMMENDED
            }
        // Opened anew: this visit's tab is the one Back comes back to (not the last one clicked).
        if (!back || asked != null) runCatching { core.setSetting(tabKey, t.name) }
        mutableStateOf(t)
    }
    Column(Modifier.fillMaxSize()) {
        Column(Modifier.padding(start = d.gutter, end = d.gutter, top = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            be.alwyapps.watch.ui
                .PageTitle(title)
            androidx.compose.foundation.lazy.LazyRow(
                Modifier.focusRoom(),
                contentPadding =
                    be.alwyapps.watch.ui
                        .focusRoomPadding(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                val tabs = if (downloadsOnly) listOf(LibTab.BROWSE) else LibTab.entries
                items(tabs.size) { i ->
                    val t = tabs[i]
                    // Selected = accent fill, focused = white outline (they looked alike); OK switches.
                    be.alwyapps.watch.ui.TextTab(t.label(), tab == t, {
                        tab = t
                        runCatching { core.setSetting(tabKey, t.name) }
                        // Back from what the page opened: focus where it was (the opened title, a
                        // category…), else on the current tab.
                    }, Modifier.rememberFocus("lib.$id", "tab.${t.name}", default = tab == t))
                }
            }
        }
        when (if (downloadsOnly) LibTab.BROWSE else tab) {
            LibTab.RECOMMENDED -> Recommended(id, title)
            LibTab.BROWSE -> LibraryGrid(id, title, null, null, header = false, initialSort = if (recent) SortBy.DATE_ADDED else SortBy.TITLE)
            LibTab.COLLECTIONS -> Collections(id)
            LibTab.CATEGORIES -> Categories(id, title)
        }
    }
}

/** A tab asked of the next LibraryScreen of a library (from a genre or collection page). */
object LibraryTabs {
    var pending: Pair<String, String>? = null

    /** A saga's ✕ or Library tab: that library's Browse opens on its sagas. */
    var sagas: String? = null
}

/**
 * A library narrowed to a genre or a collection: the library's title and tabs stay above it
 * (Categories or Collections chosen, then the genre's name with ✕), like the library itself.
 */
@Composable
fun FilteredLibraryScreen(
    libraryId: String,
    name: String,
    genreId: String?,
    collectionId: String?,
) {
    val core = LocalCore.current
    val account = LocalAccount.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val library =
        remember(libraryId) {
            runCatching { core.cachedHome(account) }
                .getOrNull()
                ?.libraries
                ?.firstOrNull { it.id == libraryId }
                ?.title ?: ""
        }
    // A saga lives in Library (Movies → Sagas); other collections in Collections.
    val saga =
        remember(collectionId) {
            collectionId != null &&
                runCatching { core.cachedCollections(account, libraryId) }
                    .getOrNull()
                    ?.firstOrNull { it.id == collectionId }
                    ?.let { core.isSaga(it) } == true
        }
    val own =
        when {
            genreId != null -> LibTab.CATEGORIES
            saga -> LibTab.BROWSE
            else -> LibTab.COLLECTIONS
        }
    // Back to the library on that tab: the page below when it is that library, else anew.
    val goTab: (LibTab) -> Unit = { t ->
        LibraryTabs.pending = libraryId to t.name
        if (saga && t == LibTab.BROWSE) LibraryTabs.sagas = libraryId
        val below = nav.stack.getOrNull(nav.stack.size - 2)
        if (below is Route.Library && below.id == libraryId && !below.recent) {
            nav.pop()
        } else {
            nav.replace(Route.Library(libraryId, library, account))
        }
    }
    Column(Modifier.fillMaxSize()) {
        Column(Modifier.padding(start = d.gutter, end = d.gutter, top = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            be.alwyapps.watch.ui
                .PageTitle(library.ifEmpty { name })
            androidx.compose.foundation.lazy.LazyRow(
                Modifier.focusRoom(),
                contentPadding =
                    be.alwyapps.watch.ui
                        .focusRoomPadding(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                items(LibTab.entries.size) { i ->
                    val t = LibTab.entries[i]
                    be.alwyapps.watch.ui
                        .TextTab(t.label(), t == own, { goTab(t) })
                }
                item {
                    Text("›", color = Muted, style = MaterialTheme.typography.titleMedium)
                }
                item {
                    be.alwyapps.watch.ui.TabChip(
                        "$name  ✕",
                        true,
                        { goTab(own) },
                        Modifier.rememberFocus("filtered.$libraryId", "chip", default = true),
                    )
                }
            }
        }
        LibraryGrid(libraryId, name, genreId, collectionId, header = false)
    }
}

/** The home's rails, keeping this library's kind only (movies, or shows and their episodes). */
@Composable
private fun Recommended(
    id: String,
    title: String,
) {
    val core = LocalCore.current
    val account = LocalAccount.current
    val nav = LocalNavigator.current
    val home =
        be.alwyapps.watch.ui.rememberSwr(
            account,
            cached = { core.cachedHome(account) },
            refresh = { force -> core.refreshHome(account, force) },
        )
    val h = home.value
    val kind = h?.libraries?.firstOrNull { it.id == id }?.kind
    val keep: (Item) -> Boolean = {
        when (kind) {
            be.alwyapps.watch.core.media.LibraryKind.MOVIES -> it.kind == ItemKind.MOVIE
            be.alwyapps.watch.core.media.LibraryKind.SHOWS -> it.kind == ItemKind.EPISODE || it.kind == ItemKind.SERIES
            else -> true
        }
    }
    val open: (Item) -> Unit = { nav.push(Route.Detail(it.id, account = account)) }
    androidx.compose.foundation.lazy.LazyColumn(
        Modifier.fillMaxSize(),
        contentPadding =
            androidx.compose.foundation.layout
                .PaddingValues(bottom = 32.dp),
    ) {
        home.error?.let { msg -> item { ErrorBanner(msg) { home.reload() } } }
        if (h == null) {
            items(3) {
                be.alwyapps.watch.ui
                    .SkeletonRail()
            }
        } else {
            item {
                Column {
                    be.alwyapps.watch.ui
                        .Rail(
                            tr("Continue watching"),
                            h.continueWatching.filter(keep),
                            open,
                            focusKey = "lib.$id",
                            continueWatching = true,
                            onSeeAll = {
                                ContinueWatchingList.items = h.continueWatching.filter(keep).map { account to it }
                                nav.push(Route.ContinueWatching)
                            },
                        )
                    h.latest.firstOrNull { it.library.id == id }?.let { rail ->
                        // A show card says what is new and opens it (its new episode, or the
                        // show on the season concerned), like on the home.
                        val notes = remember(rail.notes) { rail.notes.associateBy { it.itemId } }
                        val openNoted: (Item) -> Unit = { item ->
                            val n = notes[item.id]
                            when {
                                n == null -> open(item)
                                n.openId != n.itemId -> nav.push(Route.Detail(n.openId, account = account))
                                else -> nav.push(Route.Detail(item.id, season = n.openSeasonId, account = account))
                            }
                        }
                        be.alwyapps.watch.ui
                            .Rail(
                                tr("Recently added"),
                                rail.items,
                                openNoted,
                                focusKey = "lib.$id",
                                labels = remember(notes) { notes.mapValues { it.value.label } },
                                // Browse, newest first.
                                onSeeAll = { nav.push(Route.Library(id, title, account, recent = true)) },
                            )
                    }
                }
            }
        }
    }
}

/** Collections of a library, as posters; one opens its titles. */
@Composable
private fun Collections(id: String) {
    val core = LocalCore.current
    val account = LocalAccount.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val list =
        be.alwyapps.watch.ui.rememberSwr(
            account,
            "collections",
            id,
            cached = { core.cachedCollections(account, id) },
            refresh = { core.refreshCollections(account, id, it) },
        )
    LazyVerticalGrid(
        if (d.isTv) GridCells.FixedSize(d.posterWidth) else GridCells.Adaptive(d.posterWidth + 8.dp),
        Modifier.fillMaxSize(),
        contentPadding =
            // Under the tabs like Browse (12 dp), not a page margin's worth lower.
            androidx.compose.foundation.layout
                .PaddingValues(start = d.gutter, end = d.gutter, top = 12.dp, bottom = d.gutter),
        horizontalArrangement = Arrangement.spacedBy(d.railSpacing),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        list.error?.let { msg -> item(span = { GridItemSpan(maxLineSpan) }) { ErrorBanner(msg) { list.reload() } } }
        // Sagas are in Browse (Movies → Sagas); here the other collections.
        val cols = list.value?.filterNot { core.isSaga(it) }
        if (cols != null && cols.isEmpty()) {
            item(span = { GridItemSpan(maxLineSpan) }) { Text(tr("No collections in this library."), color = Muted) }
        }
        itemsIndexed(cols.orEmpty(), key = { _, it -> it.id }) { _, c ->
            PosterCard(
                c,
                d.posterWidth,
                onClick = { nav.push(Route.Filtered(id, c.title, null, c.id, account)) },
                cardModifier = Modifier.rememberFocus("lib.$id", "col.${c.id}"),
                showTitle = true,
            )
        }
    }
}

/** Genres of a library; one opens the library narrowed to it. */
@Composable
private fun Categories(
    id: String,
    title: String,
) {
    val core = LocalCore.current
    val account = LocalAccount.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    val list =
        be.alwyapps.watch.ui.rememberSwr(
            account,
            "genres",
            id,
            cached = { core.cachedGenres(account, id) },
            refresh = { core.refreshGenres(account, id, it) },
        )
    androidx.compose.foundation.lazy.LazyColumn(
        Modifier.fillMaxSize(),
        contentPadding =
            androidx.compose.foundation.layout
                .PaddingValues(horizontal = d.gutter, vertical = 16.dp),
    ) {
        list.error?.let { msg -> item { ErrorBanner(msg) { list.reload() } } }
        item {
            be.alwyapps.watch.ui.Group(null) {
                list.value.orEmpty().forEachIndexed { i, g ->
                    if (i > 0) {
                        be.alwyapps.watch.ui
                            .Divider()
                    }
                    be.alwyapps.watch.ui.ListRow(
                        g.name,
                        Modifier.rememberFocus("lib.$id", "genre.${g.id}"),
                        onClick = { nav.push(Route.Filtered(id, g.name, g.id, null, account)) },
                        trailing = {
                            be.alwyapps.watch.ui
                                .Chevron()
                        },
                    )
                }
            }
        }
    }
}

/**
 * A library's titles as a sortable poster grid (Browse), or narrowed to a genre or a
 * collection. [header]: its own title (a pushed page) or not (inside the library tabs).
 */
@Composable
fun LibraryGrid(
    id: String,
    title: String,
    genreId: String?,
    collectionId: String?,
    header: Boolean = true,
    initialSort: SortBy = SortBy.TITLE,
) {
    val core = LocalCore.current
    val account = LocalAccount.current
    val nav = LocalNavigator.current
    val d = LocalDimens.current
    // A collection keeps its own order (saga order); libraries and genres sort. Back on this
    // grid (from a title) keeps the sort it had; opened anew, the default.
    val sortKey = "ui.libsort.$account.$id.${genreId.orEmpty()}"
    var sort by remember {
        val saved = core.getSetting(sortKey)?.takeIf { nav.returning }?.let { s -> SortBy.entries.firstOrNull { it.name == s } }
        // Opened anew: the sort shown is the one Back restores (a chip click updates it), not
        // the last chip ever clicked for this library.
        if (saved == null && collectionId == null) runCatching { core.setSetting(sortKey, initialSort.name) }
        mutableStateOf(saved ?: initialSort)
    }
    val sortable = collectionId == null
    val downloadsOnly = account in DownloadsOnly.accounts
    // Browse of the whole library: Movies, or its sagas in their place (Jellyfin's TMDB
    // collections; Plex has none, the switch hides). Kept for Back like the sort.
    val sagaKey = "ui.libsagas.$account.$id"
    val whole = genreId == null && collectionId == null && !downloadsOnly
    var sagas by remember {
        val back = LibraryTabs.sagas == id
        if (back) LibraryTabs.sagas = null
        mutableStateOf(whole && (back || (nav.returning && core.getSetting(sagaKey) == "1")))
    }
    var unwatched by remember { mutableStateOf(false) }
    val sagaList =
        if (whole) {
            be.alwyapps.watch.ui.rememberSwr(
                account,
                "collections",
                id,
                cached = { core.cachedCollections(account, id) },
                refresh = { core.refreshCollections(account, id, it) },
            )
        } else {
            null
        }
    // Named without "- Saga": under the Sagas menu it says nothing.
    val allSagas =
        sagaList
            ?.value
            .orEmpty()
            .filter { core.isSaga(it) }
            .map { it.copy(title = core.sagaName(it.title)) }
            .sortedBy { it.title.lowercase() }
    val pager =
        remember(id, sort, genreId, collectionId, unwatched, downloadsOnly) {
            Pager(core, account, id, sort, descending = sort != SortBy.TITLE, genreId, collectionId, unwatched, downloadsOnly).apply { loadCached() }
        }
    val key = "lib.$account.$id.$sort.${genreId.orEmpty()}.${collectionId.orEmpty()}.$sagas.$unwatched" + if (downloadsOnly) ".dl" else ""
    val saved = remember(key) { core.getSetting("ui.scroll.$key")?.toIntOrNull() ?: 0 }
    val grid = androidx.compose.runtime.key(key) { rememberLazyGridState(saved) }
    DisposableEffect(key) { onDispose { runCatching { core.setSetting("ui.scroll.$key", grid.firstVisibleItemIndex.toString()) } } }

    LaunchedEffect(pager) { pager.refreshFirst() }
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    LaunchedEffect(pager, grid) {
        snapshotFlow {
            grid.layoutInfo.visibleItemsInfo
                .lastOrNull()
                ?.index ?: 0
        }.distinctUntilChanged()
            .collect { if (!sagas) pager.loadMoreIfNeeded(it) }
    }
    // The A–Z bar: by title only (other orders have no letters to jump to).
    val showAz = sagas || (sort == SortBy.TITLE && pager.total > 40)
    // TV: after a jump the focus stays on the bar; Left goes to the letter's first title (the
    // card it came from scrolled away, and Left fell through to the side menu).
    var focusTo by remember { mutableStateOf<String?>(null) }
    val jumpFocus =
        remember {
            androidx.compose.ui.focus
                .FocusRequester()
        }
    val jump: (String) -> Unit = { letter ->
        scope.launch {
            val index =
                if (sagas) {
                    allSagas.indexOfFirst { letterOf(it.title) >= letter }.takeIf { it >= 0 } ?: allSagas.size
                } else if (downloadsOnly) {
                    pager.items.indexOfFirst { letterOf(it.sortTitle ?: it.title) >= letter }.takeIf { it >= 0 } ?: pager.items.size
                } else {
                    val q = pager.query(0)
                    val at = runCatching { core.letterIndex(account, q, letter) }.getOrNull()?.toInt() ?: return@launch
                    pager.loadUntil(at)
                    at
                }
            // +1: the header row (the first letter shows it too, as at the top).
            grid.scrollToItem(if (index == 0) 0 else index + 1)
            focusTo = if (sagas) allSagas.getOrNull(index)?.id else pager.items.getOrNull(index)?.id
        }
    }

    androidx.compose.foundation.layout.Box(Modifier.fillMaxSize()) {
        LazyVerticalGrid(
            if (d.isTv) GridCells.FixedSize(d.posterWidth) else GridCells.Adaptive(d.posterWidth + 8.dp),
            Modifier.fillMaxSize(),
            state = grid,
            contentPadding =
                androidx.compose.foundation.layout.PaddingValues(
                    start = d.gutter,
                    top = 12.dp,
                    bottom = d.gutter,
                    // TV: the bar sits in the page's margin (it's at the screen's edge), so
                    // the grid keeps its sixth column.
                    end =
                        if (!showAz) {
                            d.gutter
                        } else if (d.isTv) {
                            48.dp
                        } else {
                            d.gutter + 22.dp
                        },
                ),
            horizontalArrangement = Arrangement.spacedBy(d.railSpacing),
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            item(span = { GridItemSpan(maxLineSpan) }, key = "header") {
                Column(Modifier.padding(bottom = 4.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    if (header) {
                        be.alwyapps.watch.ui
                            .PageTitle(title)
                    }
                    // Plex's row: what is listed, which ones, the order, how many.
                    androidx.compose.foundation.lazy.LazyRow(
                        Modifier.focusRoom(),
                        contentPadding =
                            be.alwyapps.watch.ui
                                .focusRoomPadding(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (whole && allSagas.isNotEmpty()) {
                            item {
                                be.alwyapps.watch.ui.DropChip(
                                    listOf(tr("Movies"), tr("Sagas")),
                                    if (sagas) 1 else 0,
                                ) { i ->
                                    sagas = i == 1
                                    runCatching { core.setSetting(sagaKey, if (sagas) "1" else "0") }
                                }
                            }
                        }
                        if (!sagas) {
                            item {
                                be.alwyapps.watch.ui.DropChip(listOf(tr("All"), tr("Unwatched")), if (unwatched) 1 else 0) { i ->
                                    unwatched = i == 1
                                }
                            }
                        }
                        if (sortable && !sagas) {
                            val sorts = listOf(SortBy.TITLE, SortBy.DATE_ADDED, SortBy.RELEASE_DATE)
                            item {
                                be.alwyapps.watch.ui.DropChip(
                                    listOf(tr("By title"), tr("Recently added"), tr("Release date")),
                                    sorts.indexOf(sort).coerceAtLeast(0),
                                ) { i ->
                                    sort = sorts[i]
                                    runCatching { core.setSetting(sortKey, sort.name) }
                                }
                            }
                        }
                        item {
                            // Always one line, empty until the count is known: appearing after
                            // the first page loaded, it pushed the grid down under the focus.
                            val n = if (sagas) allSagas.size else pager.total
                            Text(
                                when {
                                    n <= 0 -> ""
                                    sagas -> trn("{count} saga", "{count} sagas", n, "count" to "%,d".format(n))
                                    else -> trn("{count} title", "{count} titles", n, "count" to "%,d".format(n))
                                },
                                Modifier.padding(start = 6.dp),
                                style = MaterialTheme.typography.bodyMedium,
                                color = Muted,
                                minLines = 1,
                            )
                        }
                    }
                }
            }
            pager.error?.takeIf { !sagas }?.let { msg ->
                item(span = { GridItemSpan(maxLineSpan) }, key = "err") {
                    ErrorBanner(msg) {
                        // Retry: the first page again, then the next one if it is due.
                        pager.error = null
                        scope.launch {
                            pager.refreshFirst()
                            pager.loadMoreIfNeeded(
                                grid.layoutInfo.visibleItemsInfo
                                    .lastOrNull()
                                    ?.index ?: 0,
                            )
                        }
                    }
                }
            }
            // A narrowed grid (genre, collection) remembers its own title; Browse, the library's.
            val memory = if (header) "lib.$id.${genreId.orEmpty()}.${collectionId.orEmpty()}" else "lib.$id"
            if (sagas) {
                // A saga opens as its movies (in saga order).
                itemsIndexed(allSagas, key = { _, it -> "saga|${it.id}" }) { _, c ->
                    PosterCard(
                        c,
                        d.posterWidth,
                        onClick = { nav.push(Route.Filtered(id, c.title, null, c.id, account)) },
                        cardModifier = Modifier.rememberFocus(memory, "saga|${c.id}").jumpTarget(c.id == focusTo, jumpFocus),
                        showTitle = true,
                    )
                }
            } else {
                itemsIndexed(pager.items, key = { _, it -> it.id }) { i, item ->
                    PosterCard(
                        item,
                        d.posterWidth,
                        onClick = {
                            // Offline, a show whose page wasn't saved: its downloaded episodes.
                            if (downloadsOnly &&
                                item.kind == be.alwyapps.watch.core.media.ItemKind.SERIES &&
                                runCatching { core.cachedItem(account, item.id) }.getOrNull() == null
                            ) {
                                nav.push(Route.DownloadedShow(item.id, item.title))
                            } else {
                                nav.push(Route.Detail(item.id, account = account))
                            }
                        },
                        cardModifier =
                            Modifier
                                .rememberFocus(memory, "lib|${item.id}", default = header && i == 0)
                                .jumpTarget(item.id == focusTo, jumpFocus),
                        showTitle = true,
                    )
                }
                if (pager.total == 0) {
                    item(span = { GridItemSpan(maxLineSpan) }) { Text(tr("Nothing here."), color = Muted) }
                }
            }
        }
        if (showAz) {
            be.alwyapps.watch.ui.AlphabetBar(
                left = jumpFocus.takeIf { focusTo != null },
                modifier =
                    Modifier
                        .align(Alignment.CenterEnd)
                        .padding(end = 4.dp, top = 8.dp, bottom = 8.dp),
                onLetter = jump,
            )
        }
    }
}

private fun Modifier.jumpTarget(
    on: Boolean,
    fr: androidx.compose.ui.focus.FocusRequester,
) = if (on) focusRequester(fr) else this

/** A title's letter for the A–Z bar: "A"…"Z", or "#" (digits, symbols). */
private fun letterOf(title: String): String {
    val c =
        java.text.Normalizer
            .normalize(title.trimStart(), java.text.Normalizer.Form.NFD)
            .firstOrNull { it.isLetterOrDigit() }
            ?.uppercaseChar() ?: return "#"
    return if (c in 'A'..'Z') c.toString() else "#"
}
