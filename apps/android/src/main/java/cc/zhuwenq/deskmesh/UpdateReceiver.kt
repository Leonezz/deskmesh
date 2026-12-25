package cc.zhuwenq.deskmesh

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.widget.Toast

class UpdateReceiver : BroadcastReceiver() {
    companion object {
        const val ACTION_INSTALL_STATUS = "cc.zhuwenq.deskmesh.action.INSTALL_STATUS"
    }

    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_MY_PACKAGE_REPLACED -> {
                val apps = TvApps(context)
                if (apps.alwaysOn && apps.sessionWanted) {
                    TvAccessibilityService.connected?.ensurePersistentSession()
                    KeepAliveService.sync(context, true)
                }
                Toast.makeText(
                    context,
                    context.getString(R.string.update_installed, AppUpdater.currentVersion(context)),
                    Toast.LENGTH_LONG,
                ).show()
            }
            ACTION_INSTALL_STATUS -> {
                val status = intent.getIntExtra(
                    PackageInstaller.EXTRA_STATUS,
                    PackageInstaller.STATUS_FAILURE,
                )
                when (status) {
                    PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                        val confirm = intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                        if (confirm != null) {
                            runCatching {
                                context.startActivity(confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                            }
                        }
                    }
                    PackageInstaller.STATUS_SUCCESS -> Unit
                    else -> {
                        val detail = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE).orEmpty()
                        Toast.makeText(
                            context,
                            context.getString(R.string.update_failed, detail.ifBlank { "code $status" }),
                            Toast.LENGTH_LONG,
                        ).show()
                    }
                }
            }
        }
    }
}
