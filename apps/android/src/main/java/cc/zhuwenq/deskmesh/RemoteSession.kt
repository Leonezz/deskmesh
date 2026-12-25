package cc.zhuwenq.deskmesh

import android.app.ActivityManager
import android.content.Intent
import android.net.Uri
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import android.view.WindowManager
import java.io.File
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONObject

internal class Denied(val code: String, message: String) : Exception(message)
internal fun response(type: String) = JSONObject().put("type", type)

/** A local Start creates one network session with global Android control,
 * staging-dir file transfers, shell execution, and APK installation. */
internal class RemoteSession(
    private val service: TvAccessibilityService,
    apps: TvApps,
) : AutoCloseable {
    companion object {
        init { System.loadLibrary("deskmesh_android") }
        private val lifecycle = Executors.newSingleThreadExecutor()
    }

    private external fun nativeStart(
        directory: String,
        stagingDir: String,
        id: String,
        name: String,
        display: String,
        readOnly: Boolean,
    ): String
    private external fun nativeStatus(pair: Boolean): String
    private external fun nativeStop()

    private val identity = apps.nodeId
    val readOnly = apps.readOnly
    private val stagingDir = TvApps.stagingDir(service)
    private val maintenance = if (apps.useShizuku) Maintenance(service) else null
    private val screen = TvScreen(service, ::checkActive)
    private val discovery = service.getSystemService(NsdManager::class.java)
    private var registration: NsdManager.RegistrationListener? = null

    @Volatile private var closed = false
    @Volatile var discoveryFailed = false
        private set
    @Volatile var ready = false
        private set

    fun start(done: (String?) -> Unit) {
        val display = service.getSystemService(WindowManager::class.java)!!.maximumWindowMetrics.bounds
        val directory = service.noBackupFilesDir.absolutePath
        lifecycle.execute {
            val result = runCatching {
                val info = JSONObject(nativeStart(
                    directory,
                    stagingDir.absolutePath,
                    identity,
                    "DeskMesh · " + Build.MODEL.take(48),
                    "${display.width()}x${display.height()}",
                    readOnly,
                ))
                if (info.has("error")) error(info.getString("error"))
                if (info.getInt("controllers") == 0) nativeStatus(true)
                info
            }
            service.mainExecutor.execute {
                if (!closed) {
                    result.onSuccess {
                        ready = true
                        advertise(it)
                    }
                    done(result.exceptionOrNull()?.message)
                }
            }
        }
    }

    fun localStatus(pair: Boolean = false): JSONObject? =
        if (ready && !closed) JSONObject(nativeStatus(pair)) else null

    private fun advertise(info: JSONObject) {
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(serviceInfo: NsdServiceInfo) = Unit
            override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) = Unit
            override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                discoveryFailed = true
            }
            override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) = Unit
        }
        runCatching {
            val record = NsdServiceInfo().apply {
                serviceName = identity
                // DeskMesh uses this DNS-SD service name with a QUIC data port.
                serviceType = "_deskmesh._tcp."
                port = info.getInt("port")
                val attributes = info.getJSONObject("txt")
                for (key in attributes.keys()) setAttribute(key, attributes.getString(key))
            }
            checkNotNull(discovery).registerService(record, NsdManager.PROTOCOL_DNS_SD, listener)
            registration = listener
        }.onFailure { discoveryFailed = true }
    }

    private fun checkActive() {
        if (closed || !ready || nativeStatus(false).let { JSONObject(it).optBoolean("paused", true) }) {
            throw Denied("paused", "Session is closed or paused")
        }
    }

    // Called from a serialized, blocking Rust worker over JNI, never the main thread.
    @Suppress("unused")
    fun dispatch(request: String): String = try {
        checkActive()
        val rpc = JSONObject(request)
        val result = when (rpc.getString("type")) {
            "screen_observe" -> screen.observe(rpc)
            "ui_action" -> screen.perform(rpc.getJSONObject("action"))
            "exec_command" -> execCommand(rpc)
            "android" -> android(rpc.getJSONObject("operation"))
            else -> throw Denied("unsupported", "Unsupported Android request")
        }
        checkActive()
        result.toString()
    } catch (e: Denied) {
        response("error").put("code", e.code).put("message", e.message).toString()
    } catch (e: Exception) {
        response("error").put("code", "android_error")
            .put("message", "Operation failed (${e.javaClass.simpleName})").toString()
    }

    private fun execCommand(rpc: JSONObject): JSONObject {
        val command = rpc.getString("command")
        val cwd = if (rpc.isNull("cwd")) null else rpc.optString("cwd").takeIf { it.isNotBlank() }
        val timeoutSecs = if (rpc.isNull("timeout_secs")) 30 else rpc.optInt("timeout_secs", 30)
        val env = LinkedHashMap<String, String>()
        val envObj = rpc.optJSONObject("env")
        if (envObj != null) {
            for (key in envObj.keys()) {
                if (!envObj.isNull(key)) env[key] = envObj.optString(key)
            }
        }
        val outcome = if (maintenance != null && Maintenance.state() == "connected") {
            maintenance.execCommand(command, cwd, env, timeoutSecs, ::checkActive)
        } else {
            runLocalShellCommand(command, cwd ?: stagingDir.absolutePath, env, timeoutSecs)
        }
        return response("command_result")
            .put("exit_code", outcome.exitCode)
            .put("stdout", outcome.stdout)
            .put("stderr", outcome.stderr)
            .put("truncated", outcome.truncated)
    }

    private fun resolveLaunchIntent(name: String): Intent? {
        val pm = service.packageManager
        return pm.getLeanbackLaunchIntentForPackage(name)
            ?: pm.getLaunchIntentForPackage(name)
            ?: if (name == "com.android.settings") Intent(Settings.ACTION_SETTINGS) else null
    }

    private fun android(operation: JSONObject): JSONObject {
        val shizuku = if (maintenance != null) Maintenance.state() else "disabled"
        return when (operation.getString("action")) {
            "status" -> response("android_status")
                .put("api_level", Build.VERSION.SDK_INT)
                .put("read_only", readOnly)
                .put("shizuku", shizuku)
                .put("allowed_packages", JSONArray().put("*"))
                .put("active_package", screen.activePackage() ?: JSONObject.NULL)
                .put("global_control", true)
                .put("staging_dir", stagingDir.absolutePath)
            "list_apps" -> response("android_apps")
                .put("apps", TvApps.listInstalledAppsJson(service.packageManager, operation.optBoolean("include_system", false)))
            "diagnostics" -> {
                val memory = ActivityManager.MemoryInfo()
                service.getSystemService(ActivityManager::class.java)!!.getMemoryInfo(memory)
                val audio = if (shizuku == "connected") {
                    runCatching { maintenance?.audioDevice() }.getOrElse {
                        throw Denied("shizuku_error", "Could not read the configured audio device")
                    }
                } else null
                response("android_diagnostics")
                    .put("audio_device", audio ?: JSONObject.NULL)
                    .put("available_memory_bytes", memory.availMem)
                    .put("total_memory_bytes", memory.totalMem)
                    .put("uptime_secs", SystemClock.elapsedRealtime() / 1000L)
            }
            "launch_app" -> {
                val name = operation.getString("package")
                if (!validPackage(name)) throw Denied("invalid_package", "Supply a valid Android package name")
                val intent = resolveLaunchIntent(name)
                    ?: throw Denied("not_launchable", "No launcher activity for $name")
                checkActive()
                service.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                response("ack")
            }
            "stop_app" -> {
                val name = operation.getString("package")
                if (!validPackage(name)) throw Denied("invalid_package", "Supply a valid Android package name")
                if (shizuku != "connected" || maintenance == null) {
                    throw Denied("shizuku_required", "Connect Shizuku locally to force-stop an app")
                }
                checkActive()
                if (!maintenance.stopApp(name, ::checkActive)) {
                    throw Denied("stop_failed", "Could not stop $name")
                }
                response("ack")
            }
            "restart_app" -> {
                val name = operation.getString("package")
                if (!validPackage(name)) throw Denied("invalid_package", "Supply a valid Android package name")
                val intent = resolveLaunchIntent(name)
                    ?: throw Denied("not_launchable", "No launcher activity for $name")
                if (shizuku != "connected" || maintenance == null) {
                    throw Denied("shizuku_required", "Connect Shizuku locally to restart an app")
                }
                checkActive()
                if (!maintenance.stopApp(name, ::checkActive)) {
                    throw Denied("stop_failed", "Could not stop $name")
                }
                checkActive()
                service.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                response("ack")
            }
            "install_apk" -> {
                val rawPath = operation.getString("path").trim()
                if (rawPath.isEmpty()) throw Denied("invalid_path", "Supply an APK path")
                val apkFile = if (rawPath.startsWith("/")) File(rawPath) else File(stagingDir, rawPath)
                if (!apkFile.isFile || apkFile.length() <= 0L) {
                    throw Denied("file_not_found", "APK not found or empty: ${apkFile.absolutePath}")
                }
                if (shizuku == "connected" && maintenance != null) {
                    checkActive()
                    val result = maintenance.installApk(apkFile, ::checkActive)
                    if (result.startsWith("ERROR:")) {
                        throw Denied("install_failed", result.removePrefix("ERROR:").trim())
                    }
                    response("android_apk_installed")
                        .put("mode", "shizuku_silent")
                        .put("detail", result.removePrefix("OK:").trim().ifBlank { "Success" })
                } else {
                    if (!service.packageManager.canRequestPackageInstalls()) {
                        runCatching {
                            service.startActivity(
                                Intent(
                                    Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                                    Uri.parse("package:${service.packageName}"),
                                ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                            )
                        }
                        throw Denied(
                            "install_permission_required",
                            "Allow DeskMesh to install unknown apps in Settings, then retry or connect Shizuku",
                        )
                    }
                    checkActive()
                    AppUpdater.commitInstall(service, apkFile, targetPackage = null).getOrElse { err ->
                        throw Denied("install_failed", err.message ?: err.javaClass.simpleName)
                    }
                    response("android_apk_installed")
                        .put("mode", "package_installer_prompt")
                        .put("detail", "Submitted to PackageInstaller; confirm on screen or use screen_observe and ui_action")
                }
            }
            else -> throw Denied("unsupported", "Unknown Android operation")
        }
    }

    override fun close() {
        closed = true
        registration?.let { runCatching { discovery?.unregisterService(it) } }
        lifecycle.execute {
            nativeStop()
            maintenance?.close()
        }
    }
}
