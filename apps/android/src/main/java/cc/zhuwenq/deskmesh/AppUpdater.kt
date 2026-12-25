package cc.zhuwenq.deskmesh

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Executors
import org.json.JSONObject

internal data class Semver(val major: Long, val minor: Long, val patch: Long, val pre: String?)

internal data class ApkRelease(
    val tag: String,
    val version: String,
    val assetName: String,
    val assetUrl: String,
    val sizeBytes: Long,
    val expectedSha256: String?,
    val sumsUrl: String?,
    val notes: String?,
)

internal fun parseSemver(raw: String): Semver? {
    val trimmed = raw.trim().removePrefix("v").removePrefix("V")
    val withoutBuild = trimmed.substringBefore('+')
    val dashIdx = withoutBuild.indexOf('-')
    val core = if (dashIdx >= 0) withoutBuild.substring(0, dashIdx) else withoutBuild
    val pre = if (dashIdx >= 0) withoutBuild.substring(dashIdx + 1).ifEmpty { null } else null
    val parts = core.split('.')
    if (parts.size != 3) return null
    val major = parts[0].toLongOrNull() ?: return null
    val minor = parts[1].toLongOrNull() ?: return null
    val patch = parts[2].toLongOrNull() ?: return null
    return Semver(major, minor, patch, pre)
}

internal fun isNewerVersion(current: String, candidate: String): Boolean {
    val cur = parseSemver(current) ?: return false
    val next = parseSemver(candidate) ?: return false
    if (next.major != cur.major) return next.major > cur.major
    if (next.minor != cur.minor) return next.minor > cur.minor
    if (next.patch != cur.patch) return next.patch > cur.patch
    return when {
        cur.pre != null && next.pre == null -> true
        cur.pre == null -> false
        else -> next.pre!! > cur.pre
    }
}

private fun isValidSha256Hex(raw: String): Boolean =
    raw.length == 64 && raw.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }

internal fun parseSha256Sums(sumsText: String, assetName: String): String? {
    for (line in sumsText.lineSequence()) {
        val trimmed = line.trim()
        if (trimmed.isEmpty()) continue
        val ws = trimmed.indexOfFirst { it.isWhitespace() }
        if (ws <= 0) continue
        val hash = trimmed.substring(0, ws).trim()
        val filePart = trimmed.substring(ws).trim().removePrefix("*").trim()
        if (filePart == assetName && isValidSha256Hex(hash)) {
            return hash.lowercase()
        }
    }
    return null
}

internal fun summarizeNotes(body: String): String? {
    val lines = mutableListOf<String>()
    for (raw in body.lineSequence()) {
        val trimmed = raw.trim()
        if (trimmed.isEmpty() ||
            trimmed.startsWith('#') ||
            trimmed.startsWith("<!--") ||
            trimmed.startsWith("**Full Changelog**")
        ) {
            continue
        }
        val cleaned = trimmed.removePrefix("- ").removePrefix("* ").trim()
        if (cleaned.isNotEmpty()) lines.add(cleaned)
        if (lines.size >= 3) break
    }
    if (lines.isEmpty()) return null
    val joined = lines.joinToString("\n")
    return if (joined.length > 220) joined.take(217) + "..." else joined
}

internal fun selectApkRelease(releaseJson: JSONObject, currentVersion: String, abi: String): ApkRelease? {
    val tag = releaseJson.optString("tag_name").trim()
    if (tag.isEmpty() || !isNewerVersion(currentVersion, tag)) return null
    val version = tag.removePrefix("v").removePrefix("V")
    val assets = releaseJson.optJSONArray("assets") ?: return null
    val expectedName = "DeskMesh-$tag-android-$abi.apk"
    val fallbackName = "DeskMesh-$tag-android-arm64-v8a.apk"

    var sumsUrl: String? = null
    var matched: JSONObject? = null
    var fallback: JSONObject? = null
    for (i in 0 until assets.length()) {
        val asset = assets.optJSONObject(i) ?: continue
        when (asset.optString("name")) {
            "SHA256SUMS.txt" -> sumsUrl = asset.optString("browser_download_url").ifBlank { null }
            expectedName -> matched = asset
            fallbackName -> fallback = asset
        }
    }
    val chosen = matched ?: fallback ?: return null
    val assetUrl = chosen.optString("browser_download_url").ifBlank { return null }
    val digest = chosen.optString("digest")
        .takeIf { it.startsWith("sha256:") }
        ?.removePrefix("sha256:")
        ?.takeIf(::isValidSha256Hex)
        ?.lowercase()
    return ApkRelease(
        tag = tag,
        version = version,
        assetName = chosen.getString("name"),
        assetUrl = assetUrl,
        sizeBytes = chosen.optLong("size", 0L),
        expectedSha256 = digest,
        sumsUrl = sumsUrl,
        notes = summarizeNotes(releaseJson.optString("body")),
    )
}

internal object AppUpdater {
    private const val LATEST_URL = "https://api.github.com/repos/Leonezz/deskmesh/releases/latest"
    private val executor = Executors.newSingleThreadExecutor()
    private val main = Handler(Looper.getMainLooper())

    fun currentVersion(context: Context): String = runCatching {
        context.packageManager
            .getPackageInfo(context.packageName, PackageManager.PackageInfoFlags.of(0))
            .versionName
            ?: "0.0.0"
    }.getOrDefault("0.0.0")

    private fun openConnection(url: String, version: String, accept: String? = null): HttpURLConnection {
        val conn = URL(url).openConnection() as HttpURLConnection
        conn.connectTimeout = 15_000
        conn.readTimeout = 30_000
        conn.instanceFollowRedirects = true
        conn.setRequestProperty("User-Agent", "deskmesh-android/$version")
        if (accept != null) conn.setRequestProperty("Accept", accept)
        return conn
    }

    private fun sha256Hex(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        val buf = ByteArray(16 * 1024)
        FileInputStream(file).use { input ->
            while (true) {
                val n = input.read(buf)
                if (n <= 0) break
                digest.update(buf, 0, n)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }

    fun checkLatest(
        currentVersion: String,
        abi: String = Build.SUPPORTED_ABIS.firstOrNull() ?: "arm64-v8a",
        callback: (Result<ApkRelease?>) -> Unit,
    ) {
        executor.execute {
            val result = runCatching {
                val conn = openConnection(LATEST_URL, currentVersion, "application/vnd.github+json")
                try {
                    val code = conn.responseCode
                    if (code !in 200..299) error("HTTP $code")
                    val body = conn.inputStream.bufferedReader().use { it.readText() }
                    selectApkRelease(JSONObject(body), currentVersion, abi)
                } finally {
                    conn.disconnect()
                }
            }
            main.post { callback(result) }
        }
    }

    fun downloadAndVerify(
        context: Context,
        release: ApkRelease,
        onProgress: (Int) -> Unit,
        callback: (Result<File>) -> Unit,
    ) {
        val appContext = context.applicationContext
        val curVer = currentVersion(appContext)
        executor.execute {
            val result = runCatching {
                val expectedHash = release.expectedSha256 ?: run {
                    val sumsUrl = release.sumsUrl ?: error("Missing SHA256SUMS.txt")
                    val sumsConn = openConnection(sumsUrl, curVer)
                    val sumsText = try {
                        val code = sumsConn.responseCode
                        if (code !in 200..299) error("SHA256SUMS HTTP $code")
                        sumsConn.inputStream.bufferedReader().use { it.readText() }
                    } finally {
                        sumsConn.disconnect()
                    }
                    parseSha256Sums(sumsText, release.assetName)
                        ?: error("Checksum not found for ${release.assetName}")
                }

                val dir = File(appContext.cacheDir, "updates").apply { mkdirs() }
                val finalApk = File(dir, release.assetName)
                if (finalApk.isFile && sha256Hex(finalApk) == expectedHash) {
                    main.post { onProgress(100) }
                    return@runCatching finalApk
                }

                val partFile = File(dir, "${release.assetName}.part")
                if (partFile.exists()) partFile.delete()
                val conn = openConnection(release.assetUrl, curVer)
                try {
                    val code = conn.responseCode
                    if (code !in 200..299) error("Download HTTP $code")
                    val total = conn.contentLengthLong.takeIf { it > 0L } ?: release.sizeBytes
                    val digest = MessageDigest.getInstance("SHA-256")
                    var downloaded = 0L
                    var lastPct = -1
                    main.post { onProgress(0) }
                    conn.inputStream.use { input ->
                        FileOutputStream(partFile).use { output ->
                            val buf = ByteArray(16 * 1024)
                            while (true) {
                                val n = input.read(buf)
                                if (n <= 0) break
                                output.write(buf, 0, n)
                                digest.update(buf, 0, n)
                                downloaded += n
                                if (total > 0L) {
                                    val pct = ((downloaded * 100L) / total).toInt().coerceIn(0, 100)
                                    if (pct != lastPct) {
                                        lastPct = pct
                                        main.post { onProgress(pct) }
                                    }
                                }
                            }
                            output.fd.sync()
                        }
                    }
                    val actualHash = digest.digest().joinToString("") { "%02x".format(it) }
                    if (actualHash != expectedHash) {
                        partFile.delete()
                        error("SHA-256 mismatch")
                    }
                    if (finalApk.exists()) finalApk.delete()
                    check(partFile.renameTo(finalApk)) { "Could not save APK" }
                    finalApk
                } catch (e: Exception) {
                    partFile.delete()
                    throw e
                } finally {
                    conn.disconnect()
                }
            }
            main.post { callback(result) }
        }
    }

    fun commitInstall(
        context: Context,
        apkFile: File,
        targetPackage: String? = context.packageName,
    ): Result<Unit> = runCatching {
        val installer = context.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            if (targetPackage != null) setAppPackageName(targetPackage)
            setSize(apkFile.length())
        }
        val sessionId = installer.createSession(params)
        installer.openSession(sessionId).use { session ->
            session.openWrite("base.apk", 0L, apkFile.length()).use { out ->
                FileInputStream(apkFile).use { input -> input.copyTo(out) }
                session.fsync(out)
            }
            val statusIntent = Intent(context, UpdateReceiver::class.java)
                .setAction(UpdateReceiver.ACTION_INSTALL_STATUS)
                .setPackage(context.packageName)
            val pending = PendingIntent.getBroadcast(
                context,
                sessionId,
                statusIntent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
            )
            session.commit(pending.intentSender)
        }
    }
}
