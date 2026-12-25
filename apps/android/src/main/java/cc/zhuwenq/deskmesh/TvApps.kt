package cc.zhuwenq.deskmesh

import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import java.util.UUID

private const val JELLYFIN = "org.jellyfin.androidtv"
private const val SHIZUKU = "moe.shizuku.privileged.api"

internal fun validPackage(name: String) = name.length in 1..255 &&
    name.split('.').all { part -> part.matches(Regex("[A-Za-z][A-Za-z0-9_]*")) }

/** Only explicit, locally selected user apps. Settings, launchers and permission
 * managers are never selectable. Re-check this snapshot on each new session. */
internal class TvApps(private val context: Context) {
    private val settings = context.getSharedPreferences("tv", Context.MODE_PRIVATE)
    val nodeId: String
        get() = settings.getString("id", null) ?: ("tv-" + UUID.randomUUID().toString().take(12)).also {
            settings.edit().putString("id", it).apply()
        }
    var readOnly: Boolean
        get() = settings.getBoolean("read_only", false)
        set(value) = settings.edit().putBoolean("read_only", value).apply()
    var useShizuku: Boolean
        get() = settings.getBoolean("maintenance", false)
        set(value) = settings.edit().putBoolean("maintenance", value).apply()
    var alwaysOn: Boolean
        get() = settings.getBoolean("always_on", false)
        set(value) = settings.edit().putBoolean("always_on", value).apply()
    var sessionWanted: Boolean
        get() = settings.getBoolean("session_wanted", false)
        set(value) = settings.edit().putBoolean("session_wanted", value).apply()
    var selected: Set<String>
        get() = settings.getStringSet("apps", setOf(JELLYFIN)).orEmpty()
        set(value) = settings.edit().putStringSet("apps", value.toSet()).apply()

    fun activeAllowed(): Set<String> = selected intersect choices().keys

    fun choices(): Map<String, String> {
        val pm = context.packageManager
        val flags = PackageManager.ResolveInfoFlags.of(0)
        val home = pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME), flags)
            .map { it.activityInfo.packageName }.toSet()
        return listOf(Intent.CATEGORY_LEANBACK_LAUNCHER, Intent.CATEGORY_LAUNCHER)
            .flatMap { pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(it), flags) }
            .map { it.activityInfo }
            .filter { it.exported && it.enabled && it.applicationInfo.flags and ApplicationInfo.FLAG_SYSTEM == 0 }
            .filter { it.packageName !in home && it.packageName != context.packageName &&
                it.packageName != SHIZUKU && validPackage(it.packageName) }
            .associate { it.packageName to it.applicationInfo.loadLabel(pm).toString() }
            .toSortedMap()
    }
}
