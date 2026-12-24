package cc.zhuwenq.deskmesh

import android.app.ActivityManager
import android.content.Intent
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.SystemClock
import android.view.WindowManager
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONObject

internal class Denied(val code: String, message: String) : Exception(message)
internal fun response(type: String) = JSONObject().put("type", type)

/** A local Start creates one network session. Its immutable app list and mode
 * cannot be changed by a peer, and callbacks from a previous session fail closed. */
internal class RemoteSession(
    private val service: TvAccessibilityService,
    apps: TvApps,
    private val allowed: Set<String>,
) : AutoCloseable {
    companion object {
        init { System.loadLibrary("deskmesh_android") }
        private val lifecycle = Executors.newSingleThreadExecutor()
    }

    private external fun nativeStart(directory: String, id: String, name: String, display: String, readOnly: Boolean): String
    private external fun nativeStatus(pair: Boolean): String
    private external fun nativeStop()

    private val identity = apps.nodeId
    val readOnly = apps.readOnly
    private val maintenance = if (apps.useShizuku) Maintenance(service, allowed) else null
    private val screen = TvScreen(service, allowed, ::checkActive)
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
                    directory, identity, "DeskMesh · " + Build.MODEL.take(48),
                    "${display.width()}x${display.height()}", readOnly,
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
            "android" -> android(rpc.getJSONObject("operation"))
            else -> throw Denied("unsupported", "Unsupported TV request")
        }
        checkActive()
        result.toString()
    } catch (e: Denied) {
        response("error").put("code", e.code).put("message", e.message).toString()
    } catch (e: Exception) {
        response("error").put("code", "android_error")
            .put("message", "Operation failed (${e.javaClass.simpleName})").toString()
    }

    private fun android(operation: JSONObject): JSONObject {
        val shizuku = if (maintenance != null) Maintenance.state() else "disabled"
        return when (operation.getString("action")) {
            "status" -> response("android_status")
                .put("api_level", Build.VERSION.SDK_INT)
                .put("read_only", readOnly)
                .put("shizuku", shizuku)
                .put("allowed_packages", JSONArray(allowed.toList()))
                .put("active_package", screen.activePackage())
            "diagnostics" -> {
                val memory = ActivityManager.MemoryInfo()
                service.getSystemService(ActivityManager::class.java)!!.getMemoryInfo(memory)
                val audio = if (shizuku == "connected") {
                    runCatching { maintenance?.audioDevice() }.getOrElse {
                        throw Denied("shizuku_error", "Could not read the configured audio device")
                    }
                } else null
                response("android_diagnostics").put("audio_device", audio)
                    .put("available_memory_bytes", memory.availMem)
                    .put("total_memory_bytes", memory.totalMem)
                    .put("uptime_secs", SystemClock.elapsedRealtime() / 1000L)
            }
            "launch_app", "restart_app" -> {
                val name = operation.getString("package")
                if (name !in allowed || name !in TvApps(service).choices()) {
                    throw Denied("app_not_allowed", "Select this app on the TV before starting a session")
                }
                val pm = service.packageManager
                val intent = pm.getLeanbackLaunchIntentForPackage(name) ?: pm.getLaunchIntentForPackage(name)
                    ?: throw Denied("not_launchable", "No launcher activity")
                if (operation.getString("action") == "restart_app") {
                    if (shizuku != "connected" || maintenance == null) {
                        throw Denied("shizuku_required", "Connect Shizuku locally to restart an app")
                    }
                    checkActive()
                    if (!maintenance.stopApp(name, ::checkActive)) throw Denied("stop_failed", "Could not stop the app")
                }
                checkActive()
                service.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                response("ack")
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
