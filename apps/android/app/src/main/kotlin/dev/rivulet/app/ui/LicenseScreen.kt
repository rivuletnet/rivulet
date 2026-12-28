package dev.rivulet.app.ui

import android.content.res.AssetManager
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import java.net.URI
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray

private data class Grant(val group: String, val name: String, val version: String, val license: String, val copyright: String, val source: String, val body: String)

private fun AssetManager.readLicense(file: String) = open(file).bufferedReader().use { it.readText() }

private fun AssetManager.index() = listOf("android", "mobile", "common").flatMap { part ->
    val entries = JSONArray(readLicense("$part.json"))
    List(entries.length()) { index ->
        with(entries.getJSONObject(index)) {
            Grant(getString("group"), getString("name"), getString("version"), getString("license"), getString("copyright"), getString("source"), getString("body"))
        }
    }
}

@Composable
internal fun LicenseScreen(padding: PaddingValues, open: (String) -> Unit) {
    val assets = LocalContext.current.assets
    val rows by produceState(initialValue = emptyList<Pair<String, String>>(), assets) {
        value = withContext(Dispatchers.IO) {
            assets.index().groupBy { it.group }.map { (group, grants) ->
                group to grants.map { it.license }.distinct().sorted().joinToString(" / ")
            }.sortedBy { it.first.lowercase() }
        }
    }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = formPadding(padding)) {
        items(rows.size, key = { rows[it].first }) { index ->
            val (name, license) = rows[index]
            val top = if (index == 0) 26.dp else 0.dp
            val bottom = if (index == rows.lastIndex) 26.dp else 0.dp
            Column(Modifier.clip(androidx.compose.foundation.shape.RoundedCornerShape(top, top, bottom, bottom)).background(Data.colors.card)) {
                if (index > 0) FormDivider()
                FormValueRow(name, license, { open(name) })
            }
        }
    }
}

@Composable
internal fun LicenseDetail(group: String, padding: PaddingValues) {
    val assets = LocalContext.current.assets
    val uri = LocalUriHandler.current
    val content by produceState(emptyList<Grant>() to emptyList<String>(), group) {
        value = withContext(Dispatchers.IO) {
            val grants = assets.index().filter { it.group == group }
            grants to grants.map { it.body }.distinct().map { assets.readLicense(it) }
        }
    }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = formPadding(padding), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        items(content.first.size) { i ->
            val grant = content.first[i]
            SelectionContainer {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(grant.name + "  " + grant.version, style = MaterialTheme.typography.titleMedium, color = Data.colors.t1)
                    Text(grant.license, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3)
                    if (grant.copyright.isNotEmpty()) Text(grant.copyright, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1)
                    if (grant.source.isNotEmpty()) {
                        Text(URI(grant.source).host, Modifier.clickable { uri.openUri(grant.source) }.padding(vertical = 8.dp), color = Data.colors.accentText)
                    }
                }
            }
        }
        items(content.second.size) { i ->
            SelectionContainer { Text(content.second[i], style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1) }
        }
    }
}
