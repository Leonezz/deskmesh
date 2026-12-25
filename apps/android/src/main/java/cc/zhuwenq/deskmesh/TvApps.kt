package cc.zhuwenq.deskmesh

import android.content.Context
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import java.io.File
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

internal fun validPackage(name: String) = name.length in 1..255 &&
    name.split('.').all { part -> part.matches(Regex("[A-Za-z][A-Za-z0-9_]*")) }

/** Local session preferences and package inventory helpers for global Android control. */
internal class TvApps(context: Context) {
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

    companion object {
        fun stagingDir(context: Context): File =
            (context.getExternalFilesDir("staging") ?: File(context.filesDir, "staging")).apply {
                mkdirs()
            }

        fun listInstalledAppsJson(pm: PackageManager, includeSystem: Boolean): JSONArray {
            val packages = pm.getInstalledPackages(PackageManager.PackageInfoFlags.of(0))
                .sortedBy { it.packageName }
            val result = JSONArray()
            for (pkg in packages) {
                val appInfo = pkg.applicationInfo
                val flags = appInfo?.flags ?: 0
                val isSystem = (flags and ApplicationInfo.FLAG_SYSTEM) != 0 &&
                    (flags and ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) == 0
                if (!includeSystem && isSystem) continue
                val label = runCatching { appInfo?.loadLabel(pm)?.toString() }
                    .getOrNull()
                    ?.takeIf { it.isNotBlank() }
                    ?: pkg.packageName
                val launchable = pm.getLeanbackLaunchIntentForPackage(pkg.packageName) != null ||
                    pm.getLaunchIntentForPackage(pkg.packageName) != null
                val item = JSONObject()
                    .put("package", pkg.packageName)
                    .put("label", label)
                    .put("system", isSystem)
                    .put("launchable", launchable)
                if (!pkg.versionName.isNullOrBlank()) {
                    item.put("version_name", pkg.versionName)
                }
                result.put(item)
            }
            return result
        }
    }
}
