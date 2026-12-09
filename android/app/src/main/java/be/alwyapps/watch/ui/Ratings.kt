// SPDX-License-Identifier: AGPL-3.0-or-later
package be.alwyapps.watch.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import be.alwyapps.watch.R
import be.alwyapps.watch.core.seerr.SeerrRatings

private data class Score(
    val id: String,
    val logo: Int,
    val source: String,
    val value: String,
)

/** The sources whose scores aren't shown (Settings → Requests), ids as in [scoreSources]. */
fun hiddenScores(core: be.alwyapps.watch.core.AlwyWatch): Set<String> =
    core
        .getSetting(HIDDEN_SCORES)
        ?.split(',')
        ?.filter { it.isNotEmpty() }
        ?.toSet()
        .orEmpty()

const val HIDDEN_SCORES = "ui.hidden_scores"

/** Each score source: its id and its name in the settings. */
fun scoreSources() =
    listOf(
        "tmdb" to "TMDB",
        "imdb" to "IMDb",
        "critics" to tr("Rotten Tomatoes critics"),
        "audience" to tr("Rotten Tomatoes audience"),
    )

/**
 * A title's scores, each behind the logo of where it comes from: TMDB (out of 10, shown in
 * percent as TMDB and Seerr do), IMDb, Rotten Tomatoes critics and audience. Only those known.
 */
@Composable
fun Ratings(
    tmdb: Float?,
    more: SeerrRatings?,
    modifier: Modifier = Modifier,
) {
    val hidden = hiddenScores(LocalCore.current)
    val scores =
        buildList {
            tmdb?.let { add(Score("tmdb", R.drawable.rating_tmdb, "TMDB", "${(it * 10).toInt()}%")) }
            more?.imdb?.let { add(Score("imdb", R.drawable.rating_imdb, "IMDb", "%.1f".format(it))) }
            more?.critics?.let {
                val logo = if (more.criticsFresh) R.drawable.rating_rt_fresh else R.drawable.rating_rt_rotten
                add(Score("critics", logo, tr("Rotten Tomatoes critics"), "$it%"))
            }
            more?.audience?.let {
                val logo = if (more.audienceFresh) R.drawable.rating_rt_aud_fresh else R.drawable.rating_rt_aud_rotten
                add(Score("audience", logo, tr("Rotten Tomatoes audience"), "$it%"))
            }
        }.filter { it.id !in hidden }
    if (scores.isEmpty()) return
    FlowRow(modifier, horizontalArrangement = Arrangement.spacedBy(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        scores.forEach { (_, logo, source, value) ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Image(painterResource(logo), source, Modifier.height(16.dp))
                Text(value, style = MaterialTheme.typography.bodyMedium)
            }
        }
    }
}

/** Scores of library titles by TMDB id, for the session: a page shown again has them at once. */
object TitleScores {
    private val known = java.util.concurrent.ConcurrentHashMap<String, SeerrRatings>()

    private fun key(item: be.alwyapps.watch.core.media.Item?) = item?.providerIds?.tmdb?.let { "${item.kind}/$it" }

    fun cached(item: be.alwyapps.watch.core.media.Item?): SeerrRatings? = key(item)?.let { known[it] }

    /** From Seerr; null when there is none, the title has no TMDB id, or the lookup failed. */
    suspend fun load(
        core: be.alwyapps.watch.core.AlwyWatch,
        item: be.alwyapps.watch.core.media.Item,
    ): SeerrRatings? {
        val r = runCatching { core.titleScores(item) }.getOrNull() ?: return null
        key(item)?.let { known[it] = r }
        return r
    }
}
