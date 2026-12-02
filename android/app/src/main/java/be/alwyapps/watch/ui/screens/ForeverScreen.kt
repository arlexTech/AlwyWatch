// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.ui.unit.dp
import be.alwyapps.watch.core.CoreException
import be.alwyapps.watch.core.keep.ForeverPerson
import be.alwyapps.watch.core.keep.ForeverStats
import be.alwyapps.watch.ui.Accent
import be.alwyapps.watch.ui.ActionButton
import be.alwyapps.watch.ui.Divider
import be.alwyapps.watch.ui.Group
import be.alwyapps.watch.ui.ListRow
import be.alwyapps.watch.ui.LocalCore
import be.alwyapps.watch.ui.LocalDimens
import be.alwyapps.watch.ui.Muted
import be.alwyapps.watch.ui.PageTitle
import be.alwyapps.watch.ui.SurfaceHigh
import be.alwyapps.watch.ui.UrlImage
import be.alwyapps.watch.ui.Value
import be.alwyapps.watch.ui.focusRoom
import be.alwyapps.watch.ui.tr
import be.alwyapps.watch.ui.trn

private enum class Spread {
    ALL,
    SHARED,
    ALONE,
    ;

    fun label(): String =
        when (this) {
            ALL -> tr("All")
            SHARED -> tr("Kept by several")
            ALONE -> tr("Kept by one person")
        }
}

/**
 * Admins: who keeps what forever, and above all how much of it someone else keeps too (titles
 * kept by one person alone are the ones that cost space for a single viewer).
 */
@Composable
fun KeepForeverScreen() {
    val core = LocalCore.current
    val d = LocalDimens.current
    var stats by remember { mutableStateOf<ForeverStats?>(null) }
    var message by remember { mutableStateOf<String?>(null) }
    var person by remember { mutableStateOf<String?>(null) }
    var spread by remember { mutableStateOf(Spread.ALL) }
    LaunchedEffect(Unit) {
        try {
            stats = core.keepAdminForever()
        } catch (e: CoreException) {
            message = e.message
        }
    }
    val s = stats
    val names = s?.people.orEmpty().associate { it.userKey to it.name }
    val shown =
        s
            ?.items
            .orEmpty()
            .filter { person == null || person in it.keepers }
            .filter {
                when (spread) {
                    Spread.ALL -> true
                    Spread.SHARED -> it.keepers.size > 1
                    Spread.ALONE -> it.keepers.size == 1
                }
            }
    LazyColumn(
        Modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = d.gutter, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(22.dp),
    ) {
        item {
            PageTitle(
                tr("Kept forever"),
                when {
                    s == null -> if (message == null) tr("Loading…") else null
                    s.titles == 0u -> null
                    else ->
                        listOf(
                            trn("{n} title", "{n} titles", s.titles.toLong()),
                            trn("{n} kept by several people", "{n} kept by several people", s.shared.toLong()),
                            trn("{n} by one person", "{n} by one person", (s.titles - s.shared).toLong()),
                        ).joinToString(" · ")
                },
            )
        }
        message?.let { item { Text(it, color = Accent) } }
        if (s != null && s.people.isEmpty()) {
            item { Text(tr("Nobody keeps anything forever yet."), color = Muted) }
        }
        if (s != null && s.people.isNotEmpty()) {
            item {
                Group(tr("People"), footer = tr("Shared: someone else keeps it forever too. Choose a person to see their titles.")) {
                    s.people.forEachIndexed { i, p ->
                        if (i > 0) Divider()
                        PersonRow(p, selected = person == p.userKey) {
                            person = if (person == p.userKey) null else p.userKey
                        }
                    }
                }
            }
            item {
                LazyRow(
                    Modifier.focusRoom(),
                    contentPadding =
                        be.alwyapps.watch.ui
                            .focusRoomPadding(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    items(Spread.entries.toList()) { v ->
                        ActionButton(v.label(), { spread = v }, selected = spread == v)
                    }
                    person?.let { k ->
                        item { ActionButton("${names[k] ?: k} ✕", { person = null }, selected = true) }
                    }
                }
            }
            item {
                Group(
                    listOfNotNull(person?.let { names[it] }, trn("{n} title", "{n} titles", shown.size)).joinToString(" · "),
                ) {
                    if (shown.isEmpty()) {
                        Text(tr("Nothing here."), Modifier.padding(16.dp), color = Muted)
                    }
                    shown.forEachIndexed { i, t ->
                        if (i > 0) Divider()
                        val others = t.keepers.filter { it != person }.map { names[it] ?: it }
                        ListRow(
                            t.title + (t.year?.let { " ($it)" } ?: ""),
                            subtitle =
                                when {
                                    person != null && others.isEmpty() -> tr("Only them")
                                    person != null -> tr("Also {names}", "names" to others.joinToString(", "))
                                    else -> t.keepers.joinToString(", ") { names[it] ?: it }
                                },
                            leading = {
                                Box(
                                    Modifier
                                        .width(40.dp)
                                        .aspectRatio(2f / 3f)
                                        .clip(RoundedCornerShape(4.dp))
                                        .background(SurfaceHigh),
                                ) {
                                    UrlImage(t.posterUrl, 40.dp, Modifier.fillMaxSize())
                                }
                            },
                            trailing = {
                                val n = t.keepers.size
                                Value(trn("{n} person", "{n} people", n))
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun PersonRow(
    p: ForeverPerson,
    selected: Boolean,
    onClick: () -> Unit,
) {
    Column {
        ListRow(
            p.name,
            subtitle =
                listOfNotNull(
                    p.mediaName.takeIf { it.isNotEmpty() && !it.equals(p.name, true) },
                    tr("{shared} shared · {alone} only them", "shared" to p.shared, "alone" to p.alone),
                    p.overlaps
                        .take(3)
                        .takeIf { it.isNotEmpty() }
                        ?.joinToString(", ") { "${it.name} (${it.both})" }
                        ?.let { tr("most with {names}", "names" to it) },
                ).joinToString(" · "),
            leading = {
                Box(
                    Modifier
                        .clip(androidx.compose.foundation.shape.CircleShape)
                        .then(if (selected) Modifier.background(Accent).padding(3.dp) else Modifier),
                ) {
                    be.alwyapps.watch.ui
                        .Avatar(p.avatar, p.name, p.userKey, 36.dp)
                }
            },
            onClick = onClick,
            trailing = { Value("${p.count}") },
        )
        // Shared (accent) against alone (muted) at a glance.
        if (p.count > 0u) {
            Row(
                Modifier
                    .padding(start = 16.dp, end = 16.dp, bottom = 12.dp)
                    .fillMaxWidth()
                    .height(6.dp)
                    .clip(RoundedCornerShape(3.dp))
                    .background(SurfaceHigh),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (p.shared > 0u) {
                    Box(Modifier.weight(p.shared.toFloat()).fillMaxHeight().background(Accent))
                }
                if (p.alone > 0u) {
                    Box(Modifier.weight(p.alone.toFloat()).fillMaxHeight().background(Muted.copy(alpha = 0.5f)))
                }
            }
        }
    }
}
