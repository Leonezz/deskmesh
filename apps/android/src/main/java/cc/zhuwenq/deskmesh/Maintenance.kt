package cc.zhuwenq.deskmesh

import android.content.ComponentName
import android.content.Context
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.Bundle
import android.os.IBinder
import android.os.ParcelFileDescriptor
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.nio.charset.StandardCharsets
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlin.system.exitProcess
import rikka.shizuku.Shizuku

private const val MAX_SHELL_OUTPUT_BYTES = 128 * 1024
private const val MAX_INSTALL_OUTPUT_BYTES = 32 * 1024

internal data class ShellOutcome(
    val exitCode: Int,
    val stdout: String,
    val stderr: String,
    val truncated: Boolean,
)

private fun drainStream(stream: InputStream, limit: Int): Pair<String, Boolean> {
    val buffer = ByteArrayOutputStream()
    val chunk = ByteArray(8192)
    var truncated = false
    stream.use { input ->
        while (true) {
            val n = input.read(chunk)
            if (n <= 0) break
            val remaining = limit - buffer.size()
            if (remaining > 0) {
                buffer.write(chunk, 0, minOf(n, remaining))
            }
            if (n > remaining) {
                truncated = true
            }
        }
    }
    return String(buffer.toByteArray(), StandardCharsets.UTF_8) to truncated
}

private fun shellExecutable(): String =
    if (File("/system/bin/sh").isFile) "/system/bin/sh" else "/bin/sh"

internal fun runLocalShellCommand(
    command: String,
    cwd: String?,
    env: Map<String, String>,
    timeoutSecs: Int,
): ShellOutcome {
    val boundedTimeout = timeoutSecs.coerceIn(1, 300)
    val process = try {
        val pb = ProcessBuilder(shellExecutable(), "-c", command)
        if (!cwd.isNullOrBlank()) {
            val dir = File(cwd)
            if (dir.isDirectory) pb.directory(dir)
        }
        if (env.isNotEmpty()) {
            pb.environment().putAll(env)
        }
        pb.start()
    } catch (e: Exception) {
        return ShellOutcome(-1, "", e.message ?: e.javaClass.simpleName, false)
    }

    val stdoutRef = AtomicReference("" to false)
    val stderrRef = AtomicReference("" to false)
    val stdoutThread = Thread {
        runCatching { stdoutRef.set(drainStream(process.inputStream, MAX_SHELL_OUTPUT_BYTES)) }
    }.apply { isDaemon = true; start() }
    val stderrThread = Thread {
        runCatching { stderrRef.set(drainStream(process.errorStream, MAX_SHELL_OUTPUT_BYTES)) }
    }.apply { isDaemon = true; start() }

    val finished = process.waitFor(boundedTimeout.toLong(), TimeUnit.SECONDS)
    if (!finished) {
        process.destroyForcibly()
    }
    stdoutThread.join(2000)
    stderrThread.join(2000)

    val (stdout, outTrunc) = stdoutRef.get()
    val (rawStderr, errTrunc) = stderrRef.get()
    return if (finished) {
        ShellOutcome(process.exitValue(), stdout, rawStderr, outTrunc || errTrunc)
    } else {
        val note = "Command timed out after ${boundedTimeout}s"
        val stderr = if (rawStderr.isBlank()) note else "$rawStderr\n$note"
        ShellOutcome(-1, stdout, stderr, outTrunc || errTrunc)
    }
}

/** Runs in a separate, non-daemon Shizuku process with ADB shell (UID 2000) privileges
 * after local user approval. */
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

    override fun installApk(apk: ParcelFileDescriptor, sizeBytes: Long): String {
        if (sizeBytes <= 0L) {
            runCatching { apk.close() }
            return "ERROR: APK file is empty"
        }
        val process = try {
            ProcessBuilder(
                "/system/bin/pm", "install", "-r", "-t", "-d", "-S", sizeBytes.toString(),
            ).redirectErrorStream(true).start()
        } catch (e: Exception) {
            runCatching { apk.close() }
            return "ERROR: ${e.message ?: e.javaClass.simpleName}"
        }

        val writeError = AtomicReference<String?>(null)
        val writerThread = Thread {
            try {
                ParcelFileDescriptor.AutoCloseInputStream(apk).use { input ->
                    process.outputStream.use { output ->
                        val buf = ByteArray(64 * 1024)
                        while (true) {
                            val n = input.read(buf)
                            if (n <= 0) break
                            output.write(buf, 0, n)
                        }
                        output.flush()
                    }
                }
            } catch (e: Exception) {
                writeError.set(e.message ?: e.javaClass.simpleName)
                runCatching { process.outputStream.close() }
            }
        }.apply { isDaemon = true; start() }

        val outputRef = AtomicReference("")
        val readerThread = Thread {
            runCatching { outputRef.set(drainStream(process.inputStream, MAX_INSTALL_OUTPUT_BYTES).first) }
        }.apply { isDaemon = true; start() }

        val finished = process.waitFor(120, TimeUnit.SECONDS)
        if (!finished) {
            process.destroyForcibly()
        }
        writerThread.join(2000)
        readerThread.join(2000)

        if (!finished) return "ERROR: pm install timed out"
        val out = outputRef.get().trim()
        val exitCode = process.exitValue()
        return if (exitCode == 0 && out.contains("Success", ignoreCase = true)) {
            "OK: $out"
        } else {
            val detail = out.ifBlank { writeError.get().orEmpty() }.ifBlank { "exit $exitCode" }
            "ERROR: $detail"
        }
    }

    override fun execCommand(
        command: String,
        cwd: String?,
        envKeys: Array<String>?,
        envValues: Array<String>?,
        timeoutSecs: Int,
    ): Bundle {
        val env = LinkedHashMap<String, String>()
        if (envKeys != null && envValues != null) {
            for (i in 0 until minOf(envKeys.size, envValues.size)) {
                env[envKeys[i]] = envValues[i]
            }
        }
        val outcome = runLocalShellCommand(command, cwd, env, timeoutSecs)
        return Bundle().apply {
            putInt("exit_code", outcome.exitCode)
            putString("stdout", outcome.stdout)
            putString("stderr", outcome.stderr)
            putBoolean("truncated", outcome.truncated)
        }
    }
}

internal class Maintenance(context: Context) : AutoCloseable {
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
        .version(2)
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
        require(validPackage(packageName))
        val remote = service()
        checkActive()
        return remote.stopApp(packageName)
    }

    fun installApk(apkFile: File, checkActive: () -> Unit): String {
        val remote = service()
        checkActive()
        return ParcelFileDescriptor.open(apkFile, ParcelFileDescriptor.MODE_READ_ONLY).use { pfd ->
            remote.installApk(pfd, apkFile.length())
        }
    }

    fun execCommand(
        command: String,
        cwd: String?,
        env: Map<String, String>,
        timeoutSecs: Int,
        checkActive: () -> Unit,
    ): ShellOutcome {
        val remote = service()
        checkActive()
        val bundle = remote.execCommand(
            command,
            cwd,
            env.keys.toTypedArray(),
            env.values.toTypedArray(),
            timeoutSecs,
        )
        return ShellOutcome(
            exitCode = bundle.getInt("exit_code", -1),
            stdout = bundle.getString("stdout").orEmpty(),
            stderr = bundle.getString("stderr").orEmpty(),
            truncated = bundle.getBoolean("truncated", false),
        )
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
