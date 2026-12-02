// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui.screens

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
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
import androidx.compose.ui.unit.dp
import be.alwyapps.watch.core.AlwyWatch
import be.alwyapps.watch.core.CoreException
import be.alwyapps.watch.core.media.Item
import be.alwyapps.watch.core.media.ItemKind
import be.alwyapps.watch.core.media.ItemQuery
import be.alwyapps.watch.core.media.SortBy
import be.alwyapps.watch.ui.ActionButton
import be.alwyapps.watch.ui.ErrorBanner
import be.alwyapps.watch.ui.LocalAccount
import be.alwyapps.watch.ui.LocalCore
import be.alwyapps.watch.ui.LocalDimens
import be.alwyapps.watch.ui.LocalNavigator
import be.alwyapps.watch.ui.Muted
import be.alwyapps.watch.ui.PosterCard
import be.alwyapps.watch.ui.Route
import be.alwyapps.watch.ui.rememberFocus
import be.alwyapps.watch.ui.tr
import be.alwyapps.watch.ui.trn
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
) {
    val items = mutableStateListOf<Item>()
    var total by mutableIntStateOf(-1)
    var error by mutableStateOf<String?>(null)
    private var loading = false

    private fun query(start: Int) =
        ItemQuery(
            libraryId,
            start.toUInt(),
            PAGE.toUInt(),
            sort,
            descending,
            unplayedOnly = false,
            search = null,
            genreId = genreId,
            collectionId = collectionId,
        )

    /** Synchronously fills every page we already have on disk, so the grid appears complete. */
    fun loadCached() {
        var start = 0
        while (true) {
            val page = runCatching { core.cachedItems(account, query(start)) }.getOrNull()?.page ?: break
            items.addAll(page.items)
            total = page.total.toInt()
            start += PAGE
            if (page.items.size < PAGE) break
        }
    }

    suspend fun refreshFirst() = load(0, replace = true)

    suspend fun loadMoreIfNeeded(lastVisible: Int) {
        if (loading || error != null) return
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
            BROWSE -> tr("Browse")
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
            androidx.compose.foundation.lazy.LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                items(LibTab.entries.size) { i ->
                    val t = LibTab.entries[i]
                    // Selected = accent fill, focused = white outline (they looked alike); OK switches.
                    be.alwyapps.watch.ui.TabChip(t.label(), tab == t, {
                        tab = t
                        runCatching { core.setSetting(tabKey, t.name) }
                        // Back from what the page opened: focus where it was (the opened title, a
                        // category…), else on the current tab.
                    }, Modifier.rememberFocus("lib.$id", "tab.${t.name}", default = tab == t))
                }
            }
        }
        when (tab) {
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
    val own = if (genreId != null) LibTab.CATEGORIES else LibTab.COLLECTIONS
    // Back to the library on that tab: the page below when it is that library, else anew.
    val goTab: (LibTab) -> Unit = { t ->
        LibraryTabs.pending = libraryId to t.name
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
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                items(LibTab.entries.size) { i ->
                    val t = LibTab.entries[i]
                    be.alwyapps.watch.ui
                        .TabChip(t.label(), false, { goTab(t) })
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
            androidx.compose.foundation.layout
                .PaddingValues(d.gutter),
        horizontalArrangement = Arrangement.spacedBy(d.railSpacing),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        list.error?.let { msg -> item(span = { GridItemSpan(maxLineSpan) }) { ErrorBanner(msg) { list.reload() } } }
        val cols = list.value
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
    val pager =
        remember(id, sort, genreId, collectionId) {
            Pager(core, account, id, sort, descending = sort != SortBy.TITLE, genreId, collectionId).apply { loadCached() }
        }
    val key = "lib.$account.$id.$sort.${genreId.orEmpty()}.${collectionId.orEmpty()}"
    val saved = remember(key) { core.getSetting("ui.scroll.$key")?.toIntOrNull() ?: 0 }
    val grid = rememberLazyGridState(saved)
    DisposableEffect(key) { onDispose { runCatching { core.setSetting("ui.scroll.$key", grid.firstVisibleItemIndex.toString()) } } }

    LaunchedEffect(pager) { pager.refreshFirst() }
    val scope = androidx.compose.runtime.rememberCoroutineScope()
    LaunchedEffect(pager) {
        snapshotFlow {
            grid.layoutInfo.visibleItemsInfo
                .lastOrNull()
                ?.index ?: 0
        }.distinctUntilChanged()
            .collect { pager.loadMoreIfNeeded(it) }
    }

    LazyVerticalGrid(
        if (d.isTv) GridCells.FixedSize(d.posterWidth) else GridCells.Adaptive(d.posterWidth + 8.dp),
        Modifier.fillMaxSize(),
        state = grid,
        contentPadding =
            androidx.compose.foundation.layout
                .PaddingValues(d.gutter),
        horizontalArrangement = Arrangement.spacedBy(d.railSpacing),
        verticalArrangement = Arrangement.spacedBy(20.dp),
    ) {
        item(span = { GridItemSpan(maxLineSpan) }, key = "header") {
            Column(Modifier.padding(bottom = 4.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                if (header) {
                    be.alwyapps.watch.ui
                        .PageTitle(title)
                }
                // Always one line, empty until the count is known: appearing after the first
                // page loaded, it pushed the sort chips (and the grid) down under the focus.
                Text(
                    if (pager.total > 0) trn("{count} title", "{count} titles", pager.total, "count" to "%,d".format(pager.total)) else "",
                    style = MaterialTheme.typography.bodyMedium,
                    color = Muted,
                    minLines = 1,
                )
                if (sortable) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        val sorts = listOf(tr("A–Z") to SortBy.TITLE, tr("Recently added") to SortBy.DATE_ADDED, tr("Release date") to SortBy.RELEASE_DATE)
                        for ((label, s) in sorts) {
                            ActionButton(label, {
                                sort = s
                                runCatching { core.setSetting(sortKey, s.name) }
                            }, selected = sort == s)
                        }
                    }
                }
            }
        }
        pager.error?.let { msg ->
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
        itemsIndexed(pager.items, key = { _, it -> it.id }) { i, item ->
            PosterCard(
                item,
                d.posterWidth,
                onClick = { nav.push(Route.Detail(item.id, account = account)) },
                cardModifier = Modifier.rememberFocus(memory, "lib|${item.id}", default = header && i == 0),
                showTitle = true,
            )
        }
        if (pager.total == 0) {
            item(span = { GridItemSpan(maxLineSpan) }) { Text(tr("Nothing here."), color = Muted) }
        }
    }
}
