package cc.zhuwenq.deskmesh

import android.content.ComponentName
import android.content.Context
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.IBinder
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlin.system.exitProcess
import rikka.shizuku.Shizuku

/** Runs in a separate, non-daemon Shizuku process, only after local approval.
 * Neither the binary, operation nor user can be specified by a remote caller. */
class TvMaintenance : ITvMaintenance.Stub() {
    override fun destroy() = exitProcess(0)

    override fun audioDevice(): String {
        val process = ProcessBuilder("/system/bin/getprop", "persist.vendor.audio.device").start()
        if (!process.waitFor(2, TimeUnit.SECONDS)) {
            process.destroyForcibly()
            return ""
        }
        return process.inputStream.bufferedReader().use { it.readLine().orEmpty().trim().take(64) }
    }

    override fun stopApp(packageName: String): Boolean {
        require(validPackage(packageName))
        val process = ProcessBuilder(
            "/system/bin/am", "force-stop", "--user", "current", packageName,
        ).redirectErrorStream(true).start()
        if (!process.waitFor(4, TimeUnit.SECONDS)) {
            process.destroyForcibly()
            return false
        }
        return process.exitValue() == 0
    }
}

internal class Maintenance(context: Context, private val allowed: Set<String>) : AutoCloseable {
    companion object {
        fun state(): String = runCatching {
            when {
                !Shizuku.pingBinder() -> "unavailable"
                Shizuku.checkSelfPermission() != PackageManager.PERMISSION_GRANTED -> "permission_required"
                Shizuku.getUid() != 2000 -> "unsupported"
                else -> "connected"
            }
        }.getOrDefault("unavailable")
    }

    private val args = Shizuku.UserServiceArgs(ComponentName(context, TvMaintenance::class.java))
        .daemon(false)
        .processNameSuffix("maintenance")
        .version(1)
    private var binding: Binding? = null
    private var closed = false
    private class Binding : ServiceConnection {
        val connected = CompletableFuture<ITvMaintenance>()

        override fun onServiceConnected(name: ComponentName?, service: IBinder) {
            connected.complete(ITvMaintenance.Stub.asInterface(service))
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            connected.completeExceptionally(IllegalStateException("Shizuku disconnected"))
        }
    }

    // Called from the native blocking worker, never from Android's main thread.
    private fun service(): ITvMaintenance {
        val current = synchronized(this) {
            check(!closed && state() == "connected")
            binding ?: Binding().also {
                Shizuku.bindUserService(args, it)
                binding = it
            }
        }
        try {
            // Under load the first fork on a small board can take several seconds.
            val service = current.connected.get(10, TimeUnit.SECONDS)
            check(service.asBinder().isBinderAlive && state() == "connected")
            synchronized(this) { check(!closed && binding === current) }
            return service
        } catch (e: Exception) {
            synchronized(this) { if (binding === current) unbind() }
            throw e
        }
    }

    fun audioDevice() = service().audioDevice().ifBlank { null }

    fun stopApp(packageName: String, checkActive: () -> Unit): Boolean {
        require(packageName in allowed)
        val remote = service()
        checkActive()
        return remote.stopApp(packageName)
    }

    private fun unbind() {
        val current = binding ?: return
        binding = null
        current.connected.cancel(false)
        runCatching { Shizuku.unbindUserService(args, current, true) }
    }

    @Synchronized
    override fun close() {
        closed = true
        unbind()
    }
}
