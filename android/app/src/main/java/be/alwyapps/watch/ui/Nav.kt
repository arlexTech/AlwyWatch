// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import be.alwyapps.watch.core.AlwyWatch

/** App destinations. Encoded as strings so the back stack survives process death. */
sealed interface Route {
    data object Home : Route

    data object Search : Route

    data object Settings : Route

    data object AddServer : Route

    /** Connect this profile to AlwyWatch: sign in, or [create] an account (Settings → Account). */
    data class ConnectAlwyWatch(
        val create: Boolean,
    ) : Route

    data object Downloads : Route

    data object Requests : Route

    data object SeerrConnect : Route

    data object LeavingSoon : Route

    data object Triage : Route

    data object KeepAdmin : Route

    /** Settings → Admin → People: rights and whose Seerr user requests go as. */
    data object AdminPeople : Route

    /** Settings → Admin → Invitations: invite someone (by email or a link), and the list. */
    data object AdminInvites : Route

    /** Settings → Admin → Leaving soon countdown. */
    data object AdminCountdown : Route

    /** Admins: who keeps what forever, and the overlaps. */
    data object KeepForever : Route

    /** Admins: what plays now (direct or converted), load and who watched what. */
    data object Dashboard : Route

    /** The watchlist (Plex) / favorites (Jellyfin) of the home's servers. */
    data object Watchlist : Route

    /** Watch together: my rooms and the invitations I got. */
    data object Together : Route

    /** A watch together room (waiting room, people, invitations). */
    data class Room(
        val code: String,
    ) : Route

    /** Play on the TV: the mini remote of TV [deviceId] (null: the list of my TVs). */
    data class Remote(
        val deviceId: String?,
    ) : Route

    /** Copy watch history from one server to another. */
    data object HistoryCopy : Route

    /** A section of Settings (servers, playback, audio…). */
    data class SettingsSection(
        val id: String,
    ) : Route

    /** [account]: whose library (combined home: another account than the current one). */
    data class Library(
        val id: String,
        val title: String,
        val account: String? = null,
        /** Opened from a "New in …" row's See all: Browse, newest first. */
        val recent: Boolean = false,
    ) : Route

    /** Everything in Continue watching (its row's See all). */
    data object ContinueWatching : Route

    /** [season]: for a show, the season to open (from an episode's "Season N" link). */
    data class Detail(
        val itemId: String,
        val season: String? = null,
        val account: String? = null,
    ) : Route

    /** A show's downloaded episodes (works offline). */
    data class DownloadedShow(
        val seriesId: String,
        val title: String,
    ) : Route

    data object ManageDownloads : Route

    /** A title from Seerr (not, or not fully, on the servers). */
    data class SeerrTitle(
        val mediaType: String,
        val tmdbId: Long,
    ) : Route

    /** A saga (TMDB collection) from Seerr. */
    data class SeerrSaga(
        val id: Long,
        val name: String,
    ) : Route

    /** Switch to another member of a Plex Home for this account. */
    data class PlexSwitch(
        val accountId: String,
    ) : Route

    /** A library narrowed to a genre or a collection (from its Categories / Collections tabs). */
    data class Filtered(
        val libraryId: String,
        val title: String,
        val genreId: String?,
        val collectionId: String?,
        val account: String? = null,
    ) : Route

    fun encode(): String =
        when (this) {
            Home -> "home"
            Search -> "search"
            Settings -> "settings"
            AddServer -> "add"
            is ConnectAlwyWatch -> "connect\u001f${if (create) "create" else "signin"}"
            Downloads -> "downloads"
            Requests -> "requests"
            SeerrConnect -> "seerr-connect"
            LeavingSoon -> "leaving"
            Triage -> "triage"
            KeepAdmin -> "keep-admin"
            AdminPeople -> "admin-people"
            AdminInvites -> "admin-invites"
            AdminCountdown -> "admin-countdown"
            KeepForever -> "keep-forever"
            Dashboard -> "dashboard"
            Together -> "together"
            is Room -> "room\u001f$code"
            Watchlist -> "watchlist"
            // Its list lives in memory only: restored as the home.
            ContinueWatching -> "home"
            HistoryCopy -> "history-copy"
            is Remote -> "remote\u001f${deviceId.orEmpty()}"
            is SettingsSection -> "settings-section\u001f$id"
            is Library -> "lib\u001f$id\u001f$title\u001f${account.orEmpty()}\u001f${if (recent) "1" else ""}"
            is Detail -> "item\u001f$itemId\u001f${season.orEmpty()}\u001f${account.orEmpty()}"
            is DownloadedShow -> "dlshow\u001f$seriesId\u001f$title"
            ManageDownloads -> "dlmanage"
            is SeerrTitle -> "seerr\u001f$mediaType\u001f$tmdbId"
            is SeerrSaga -> "saga\u001f$id\u001f$name"
            is PlexSwitch -> "plexswitch\u001f$accountId"
            is Filtered -> "filtered\u001f$libraryId\u001f$title\u001f${genreId.orEmpty()}\u001f${collectionId.orEmpty()}\u001f${account.orEmpty()}"
        }

    companion object {
        fun decode(s: String): Route? {
            val p = s.split('\u001f')
            return when (p[0]) {
                "home" -> Home
                "search" -> Search
                "settings" -> Settings
                "add" -> AddServer
                "connect" -> ConnectAlwyWatch(p.getOrNull(1) == "create")
                "downloads" -> Downloads
                "requests" -> Requests
                "seerr-connect" -> SeerrConnect
                "leaving" -> LeavingSoon
                "triage" -> Triage
                "keep-admin" -> KeepAdmin
                "admin-people" -> AdminPeople
                "admin-invites" -> AdminInvites
                "admin-countdown" -> AdminCountdown
                "keep-forever" -> KeepForever
                "dashboard" -> Dashboard
                "together" -> Together
                "room" -> p.getOrNull(1)?.let { Room(it) }
                "watchlist" -> Watchlist
                "history-copy" -> HistoryCopy
                "remote" -> Remote(p.getOrNull(1)?.ifEmpty { null })
                "settings-section" -> p.getOrNull(1)?.let { SettingsSection(it) }
                "lib" -> if (p.size >= 3) Library(p[1], p[2], p.getOrNull(3)?.ifEmpty { null }, p.getOrNull(4) == "1") else null
                "item" -> if (p.size >= 2) Detail(p[1], p.getOrNull(2)?.ifEmpty { null }, p.getOrNull(3)?.ifEmpty { null }) else null
                "dlshow" -> if (p.size == 3) DownloadedShow(p[1], p[2]) else null
                "dlmanage" -> ManageDownloads
                "seerr" -> p.getOrNull(2)?.toLongOrNull()?.let { SeerrTitle(p[1], it) }
                "saga" -> if (p.size == 3) p[1].toLongOrNull()?.let { SeerrSaga(it, p[2]) } else null
                "plexswitch" -> if (p.size == 2) PlexSwitch(p[1]) else null
                "filtered" ->
                    if (p.size >= 5) Filtered(p[1], p[2], p[3].ifEmpty { null }, p[4].ifEmpty { null }, p.getOrNull(5)?.ifEmpty { null }) else null
                else -> null
            }
        }
    }
}

/**
 * A tiny back stack (no navigation library): a list of routes, persisted in the core settings
 * so a cold start reopens the last screen instantly.
 */
class Navigator(
    private val core: AlwyWatch,
    initial: List<Route>,
) {
    val stack = mutableStateListOf<Route>().apply { addAll(initial.ifEmpty { listOf(Route.Home) }) }
    val current: Route get() = stack.last()

    /** The current screen was reached with BACK (not opened anew): it may restore its state. */
    var returning = false
        private set

    fun push(route: Route) {
        if (current != route) stack.add(route)
        returning = false
        save()
    }

    /** Swaps the current screen for [route] (BACK then skips it). */
    fun replace(route: Route) {
        stack[stack.lastIndex] = route
        returning = false
        save()
    }

    /** Replaces the whole stack (e.g. after sign-in). */
    fun reset(route: Route) {
        returning = false
        stack.clear()
        stack.add(route)
        save()
    }

    /** Returns false when there is nothing to pop (let the system close the app). */
    fun pop(): Boolean {
        if (stack.size <= 1) return false
        stack.removeAt(stack.lastIndex)
        returning = true
        save()
        return true
    }

    private fun save() {
        runCatching { core.setSetting(KEY, stack.joinToString("\u001e") { it.encode() }) }
    }

    companion object {
        private const val KEY = "ui.back_stack"

        fun restore(core: AlwyWatch): List<Route> =
            runCatching { core.getSetting(KEY) }
                .getOrNull()
                ?.split('\u001e')
                ?.mapNotNull(Route::decode)
                .orEmpty()
    }
}

/**
 * Where the app goes when the player closes at the end of a title: the page of what played
 * (the show at its season for an episode), then maybe the request page of what comes next.
 */
object PlayerReturn {
    var routes by mutableStateOf<List<Route>>(emptyList())
}

val LocalNavigator = staticCompositionLocalOf<Navigator> { error("no navigator") }
val LocalCore = staticCompositionLocalOf<AlwyWatch> { error("no core") }
val LocalAccount = staticCompositionLocalOf<String> { error("no account") }
