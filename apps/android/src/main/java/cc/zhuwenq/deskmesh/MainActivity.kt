package cc.zhuwenq.deskmesh

import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import java.io.File
import java.net.Inet4Address
import rikka.shizuku.Shizuku

class MainActivity : Activity() {
    private val apps by lazy { TvApps(this) }
    private val service get() = TvAccessibilityService.connected
    private val session get() = service?.session
    private val handler = Handler(Looper.getMainLooper())
    private var choices: Map<String, String> = emptyMap()
    private val allowed get() = apps.selected intersect choices.keys
    private val trustFile get() = File(noBackupFilesDir, "trusted_peers.json")
    private var availableRelease: ApkRelease? = null
    private var checkingUpdate = false
    private var downloadProgress: Int? = null
    private var pendingVerifiedApk: File? = null

    private fun button(id: Int): Button = findViewById(id)
    private fun text(id: Int): TextView = findViewById(id)
    private fun message(id: Int) = Toast.makeText(this, id, Toast.LENGTH_LONG).show()

    private val permission = Shizuku.OnRequestPermissionResultListener { code, result ->
        if (code == 1) {
            apps.useShizuku = result == PackageManager.PERMISSION_GRANTED
            render()
        }
    }
    private val refresh = object : Runnable {
        override fun run() {
            render()
            handler.postDelayed(this, 1000)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        setContentView(R.layout.main)
        if (resources.configuration.screenWidthDp < 720) {
            findViewById<LinearLayout>(R.id.columns).orientation = LinearLayout.VERTICAL
            for (id in intArrayOf(R.id.panel, R.id.actions)) {
                findViewById<View>(id).layoutParams = LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = 16 }
            }
        }
        text(R.id.version).text = getString(
            R.string.device_short,
            AppUpdater.currentVersion(this),
            Build.VERSION.RELEASE,
            Build.MODEL,
        )
        button(R.id.session).setOnClickListener {
            val current = service
            when {
                current == null -> runCatching { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) }
                    .onFailure { message(R.string.unavailable) }
                current.session != null -> {
                    apps.sessionWanted = false
                    current.stop()
                }
                allowed.isEmpty() -> chooseApps()
                else -> {
                    apps.sessionWanted = true
                    current.start(apps, allowed)
                }
            }
            render()
        }
        button(R.id.new_code).setOnClickListener {
            session?.localStatus(pair = true)
            render()
        }
        button(R.id.mode).setOnClickListener {
            apps.readOnly = !apps.readOnly
            render()
        }
        button(R.id.background).setOnClickListener { toggleAlwaysOn() }
        button(R.id.apps).setOnClickListener { chooseApps() }
        button(R.id.shizuku).setOnClickListener { shizuku() }
        button(R.id.update).setOnClickListener { onUpdateClicked() }
        button(R.id.forget).setOnClickListener {
            AlertDialog.Builder(this).setMessage(R.string.forget_confirm)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(R.string.forget) { _, _ ->
                    if (session == null && !trustFile.delete()) message(R.string.unavailable)
                    button(R.id.session).requestFocus()
                    render()
                }.show()
        }
        Shizuku.addRequestPermissionResultListener(permission)
        button(R.id.session).requestFocus()
        AppUpdater.checkLatest(AppUpdater.currentVersion(this)) { result ->
            if (!isDestroyed) {
                result.onSuccess { release ->
                    if (release != null) {
                        availableRelease = release
                        render()
                    }
                }
            }
        }
    }

    override fun onResume() {
        super.onResume()
        choices = apps.choices()
        val pending = pendingVerifiedApk
        if (pending != null && packageManager.canRequestPackageInstalls()) {
            pendingVerifiedApk = null
            launchApkCommit(pending)
        }
        refresh.run()
    }

    override fun onPause() {
        handler.removeCallbacks(refresh)
        super.onPause()
    }

    override fun onDestroy() {
        Shizuku.removeRequestPermissionResultListener(permission)
        super.onDestroy()
    }

    private fun chooseApps() {
        if (choices.isEmpty()) return message(R.string.no_apps)
        val selected = allowed.toMutableSet()
        val packages = choices.keys.toList()
        val labels = choices.map { (name, label) -> "$label\n$name" }.toTypedArray()
        AlertDialog.Builder(this).setTitle(R.string.allow_apps)
            .setMultiChoiceItems(labels, BooleanArray(labels.size) { packages[it] in selected }) { _, index, checked ->
                if (checked) selected.add(packages[index]) else selected.remove(packages[index])
            }.setNegativeButton(android.R.string.cancel, null)
            .setPositiveButton(android.R.string.ok) { _, _ ->
                apps.selected = selected
                render()
            }.show()
    }

    private fun shizuku() {
        val state = Maintenance.state()
        val dialog = AlertDialog.Builder(this).setTitle(R.string.app_name)
        if (state == "unavailable" || state == "unsupported") {
            dialog.setMessage(R.string.shizuku_help).setPositiveButton(android.R.string.ok, null)
        } else {
            val enabled = apps.useShizuku && state == "connected"
            dialog.setMessage(R.string.shizuku_permission)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(if (enabled) R.string.shizuku_disconnect else R.string.shizuku_allow) { _, _ ->
                    if (state == "permission_required") {
                        runCatching { Shizuku.requestPermission(1) }.onFailure { message(R.string.unavailable) }
                    } else {
                        apps.useShizuku = !enabled
                    }
                    render()
                }
        }
        dialog.show()
    }

    @SuppressLint("BatteryLife")
    private fun toggleAlwaysOn() {
        val next = !apps.alwaysOn
        apps.alwaysOn = next
        if (next) {
            val pm = getSystemService(PowerManager::class.java)
            if (pm != null && !pm.isIgnoringBatteryOptimizations(packageName)) {
                runCatching {
                    startActivity(
                        Intent(
                            Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                            Uri.parse("package:$packageName"),
                        ),
                    )
                }
            }
            if (service != null && session == null && allowed.isNotEmpty()) {
                apps.sessionWanted = true
                service?.start(apps, allowed)
            }
        }
        service?.syncKeepAlive()
        render()
    }

    private fun onUpdateClicked() {
        if (checkingUpdate || downloadProgress != null) return
        pendingVerifiedApk?.let { apk ->
            installOrAskPermission(apk)
            return
        }
        availableRelease?.let { release ->
            showUpdateDialog(release)
            return
        }
        checkingUpdate = true
        render()
        val current = AppUpdater.currentVersion(this)
        AppUpdater.checkLatest(current) { result ->
            if (isDestroyed) return@checkLatest
            checkingUpdate = false
            result.onSuccess { release ->
                if (release == null) {
                    Toast.makeText(this, getString(R.string.update_latest, current), Toast.LENGTH_LONG).show()
                } else {
                    availableRelease = release
                    showUpdateDialog(release)
                }
            }.onFailure { err ->
                Toast.makeText(
                    this,
                    getString(R.string.update_check_failed, err.message.orEmpty()),
                    Toast.LENGTH_LONG,
                ).show()
            }
            render()
        }
    }

    private fun showUpdateDialog(release: ApkRelease) {
        val sizeMb = release.sizeBytes.toDouble() / (1024.0 * 1024.0)
        val body = getString(R.string.update_dialog_body, sizeMb, release.notes.orEmpty()).trim()
        AlertDialog.Builder(this)
            .setTitle(getString(R.string.update_dialog_title, release.version))
            .setMessage(body)
            .setNegativeButton(android.R.string.cancel, null)
            .setPositiveButton(R.string.update_install_now) { _, _ -> startUpdateDownload(release) }
            .show()
    }

    private fun startUpdateDownload(release: ApkRelease) {
        downloadProgress = 0
        render()
        AppUpdater.downloadAndVerify(
            this,
            release,
            onProgress = { pct ->
                if (!isDestroyed) {
                    downloadProgress = pct
                    render()
                }
            },
            callback = { result ->
                if (isDestroyed) return@downloadAndVerify
                downloadProgress = null
                result.onSuccess { apk ->
                    installOrAskPermission(apk)
                }.onFailure { err ->
                    Toast.makeText(
                        this,
                        getString(R.string.update_failed, err.message.orEmpty()),
                        Toast.LENGTH_LONG,
                    ).show()
                }
                render()
            },
        )
    }

    private fun installOrAskPermission(apk: File) {
        if (!packageManager.canRequestPackageInstalls()) {
            pendingVerifiedApk = apk
            Toast.makeText(this, R.string.update_allow_install, Toast.LENGTH_LONG).show()
            runCatching {
                startActivity(
                    Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:$packageName"),
                    ),
                )
            }.onFailure { message(R.string.unavailable) }
            return
        }
        launchApkCommit(apk)
    }

    private fun launchApkCommit(apk: File) {
        AppUpdater.commitInstall(this, apk).onFailure { err ->
            Toast.makeText(
                this,
                getString(R.string.update_failed, err.message.orEmpty()),
                Toast.LENGTH_LONG,
            ).show()
        }
    }

    private fun address(): String? {
        val cm = getSystemService(ConnectivityManager::class.java) ?: return null
        return cm.getLinkProperties(cm.activeNetwork)?.linkAddresses?.firstOrNull {
            it.address is Inet4Address && !it.address.isLoopbackAddress
        }?.address?.hostAddress
    }

    private fun render() {
        val active = session
        val status = active?.localStatus()
        val code = status?.optString("code").orEmpty().takeIf { it.length == 6 }
        val count = status?.optInt("controllers") ?: 0
        text(R.id.code).text = code?.chunked(3)?.joinToString(" ") ?: "··· ···"
        text(R.id.pairing).text = when {
            code != null -> getString(R.string.pairing_time, status!!.getInt("remaining"), count)
            count > 0 -> getString(R.string.paired, count)
            else -> getString(R.string.pairing_help)
        }
        text(R.id.status).setText(when {
            service == null -> R.string.needs_service
            active == null -> R.string.ready
            status == null -> R.string.starting
            status.optBoolean("paused") -> R.string.paused
            active.readOnly -> R.string.viewing
            else -> R.string.running
        })
        text(R.id.address).text = address()?.let { ip ->
            if (status == null) ip else "$ip:${status.getInt("port")}"
        } ?: getString(R.string.offline)
        text(R.id.detail).setText(when {
            service == null -> R.string.setup
            active?.discoveryFailed == true -> R.string.discover_error
            apps.alwaysOn -> R.string.hint_always_on
            apps.readOnly -> R.string.hint_read_only
            else -> R.string.hint
        })
        button(R.id.session).setText(when {
            service == null -> R.string.enable
            active != null -> R.string.stop
            else -> R.string.start
        })
        val labels = allowed.mapNotNull(choices::get)
        button(R.id.apps).text = getString(R.string.apps, when (labels.size) {
            0 -> getString(R.string.select_apps)
            1 -> labels.first()
            else -> resources.getQuantityString(R.plurals.multiple_apps, labels.size, labels.first(), labels.size)
        })
        button(R.id.mode).setText(if (apps.readOnly) R.string.mode_read_only else R.string.mode_control)
        button(R.id.background).setText(if (apps.alwaysOn) R.string.background_on else R.string.background_off)
        button(R.id.shizuku).setText(when (Maintenance.state()) {
            "connected" -> if (apps.useShizuku) R.string.shizuku_on else R.string.shizuku_ask
            "permission_required" -> R.string.shizuku_ask
            else -> R.string.shizuku_off
        })
        val progress = downloadProgress
        val available = availableRelease
        button(R.id.update).text = when {
            progress != null -> getString(R.string.update_downloading, progress)
            checkingUpdate -> getString(R.string.update_checking)
            available != null -> getString(R.string.update_available_btn, available.version)
            else -> getString(R.string.update_check)
        }
        button(R.id.update).isEnabled = !checkingUpdate && progress == null
        button(R.id.update).alpha = if (button(R.id.update).isEnabled) 1f else .65f
        button(R.id.new_code).visibility = if (status != null) View.VISIBLE else View.GONE
        button(R.id.forget).visibility = if (active == null && trustFile.exists()) View.VISIBLE else View.GONE
        for (id in intArrayOf(R.id.mode, R.id.shizuku, R.id.apps)) {
            button(id).isEnabled = active == null
            button(id).alpha = if (active == null) 1f else .65f
        }
    }
}
