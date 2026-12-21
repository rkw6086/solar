package net.solar.orbits.notifications

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.ProxyInfo
import android.net.Uri
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.system.OsConstants
import androidx.annotation.RequiresApi
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import java.net.InetSocketAddress
import net.solar.orbits.R

internal data class VpnBrowser(val id: String, val name: String, val uid: Int, val isDefault: Boolean) {
    fun launch() = Intent(Intent.ACTION_VIEW, Uri.parse("http://start.solar.invalid/"))
        .addCategory(Intent.CATEGORY_BROWSABLE)
        .setPackage(id)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

    companion object {
        // Do not let arbitrary app links or a value supplied by a Relay select
        // a VPN UID. Only offer installed browser apps that can open the probe.
        private val supported = setOf(
            "com.android.chrome", "com.chrome.beta", "com.chrome.dev", "com.chrome.canary",
            "org.chromium.chrome", "com.sec.android.app.sbrowser", "com.sec.android.app.sbrowser.beta",
            "org.mozilla.firefox", "org.mozilla.firefox_beta", "org.mozilla.fenix", "org.mozilla.focus",
            "com.brave.browser", "com.brave.browser_beta", "com.microsoft.emmx",
            "com.duckduckgo.mobile.android", "com.opera.browser", "com.vivaldi.browser"
        )

        @Suppress("DEPRECATION")
        fun installed(context: Context): List<VpnBrowser> {
            val pm = context.packageManager
            val probe = Intent(Intent.ACTION_VIEW, Uri.parse("https://start.solar.invalid/"))
                .addCategory(Intent.CATEGORY_BROWSABLE)
            val defaultBrowser = probe.resolveActivity(pm)?.packageName
            return pm.queryIntentActivities(probe, PackageManager.MATCH_DEFAULT_ONLY)
                .mapNotNull { result ->
                    val app = result.activityInfo.applicationInfo
                    if (app.packageName !in supported || app.uid == context.applicationInfo.uid ||
                        !result.activityInfo.exported || !app.enabled) return@mapNotNull null
                    val item = VpnBrowser(
                        app.packageName, pm.getApplicationLabel(app).toString(),
                        app.uid, app.packageName == defaultBrowser
                    )
                    item.takeIf { it.launch().resolveActivity(pm)?.packageName == it.id }
                }
                .distinctBy { it.id }
                .sortedWith(compareByDescending<VpnBrowser> { it.isDefault }.thenBy { it.name })
        }
    }
}

/**
 * Android installs the local HTTP proxy only on this browser's VPN network.
 * Android's proxy hint is optional. Both default routes and DNS lead to a
 * non-forwarding TUN so a direct connection (including QUIC) cannot get out.
 * Only the selected UID can use Rust's authenticated loopback listener.
 */
@RequiresApi(Build.VERSION_CODES.Q)
class SolarBrowserVpn : VpnService() {
    private var tunnel: ParcelFileDescriptor? = null
    private var owner: Session? = null

    private class Session(
        val id: String,
        val browser: VpnBrowser,
        val port: Int,
        val label: String,
        var result: ((Boolean) -> Unit)?
    ) {
        @Volatile var heartbeat = SystemClock.elapsedRealtime()
        fun resolve(ok: Boolean) {
            val send = result
            result = null
            send?.invoke(ok)
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == DISCONNECT) {
            stop(intent.identifier.orEmpty())
            if (owner == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        val session = pending
        if (session == null || intent?.identifier != session.id || owner != null) {
            if (owner == null && pending == null) stopSelfResult(startId)
            return START_NOT_STICKY
        }

        pending = null
        owner = session
        try {
            check(prepare(this) == null)
            check(VpnBrowser.installed(this).any { it.id == session.browser.id && it.uid == session.browser.uid })
            foreground(session)
            tunnel = Builder()
                .setSession(session.label)
                .addAllowedApplication(session.browser.id)
                .addAddress("192.0.2.1", 32)
                .addAddress("2001:db8::1", 128)
                .addRoute("0.0.0.0", 0)
                .addRoute("::", 0)
                .addDnsServer("192.0.2.2")
                .setHttpProxy(ProxyInfo.buildDirectProxy(LOOPBACK, session.port))
                .setMetered(false)
                .establish() ?: error("VPN approval was withdrawn")
            session.heartbeat = SystemClock.elapsedRealtime()
            active = this
            handler.postDelayed(watchdog, CHECK_MS)
            // Let Android deliver the default-network change before the
            // selected browser opens the harmless local verification page.
            handler.postDelayed({ session.resolve(active === this && owner === session) }, 500)
        } catch (_: Exception) {
            disconnect()
        }
        return START_NOT_STICKY
    }

    private val watchdog = object : Runnable {
        override fun run() {
            val session = owner ?: return
            if (SystemClock.elapsedRealtime() - session.heartbeat > LEASE_MS) disconnect()
            else handler.postDelayed(this, CHECK_MS)
        }
    }

    private fun foreground(session: Session) {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Browser VPN", NotificationManager.IMPORTANCE_LOW)
        )
        val disconnect = PendingIntent.getService(
            this, 0, Intent(this, SolarBrowserVpn::class.java).setIdentifier(session.id).setAction(DISCONNECT),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val notification = NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_sprite_alert)
            .setContentTitle(session.label)
            .setContentText("${session.browser.name} is using this Sprite’s network")
            .setContentIntent(SolarRelayService.openApp(this))
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setOngoing(true)
            .setShowWhen(false)
            .setSilent(true)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(0, "Disconnect", disconnect)
            .build()
        val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
            ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED else 0
        ServiceCompat.startForeground(this, NOTIFICATION, notification, type)
    }

    private fun release() {
        if (active === this) active = null
        handler.removeCallbacks(watchdog)
        val session = owner
        owner = null
        runCatching { tunnel?.close() }
        tunnel = null
        session?.resolve(false)
    }

    private fun disconnect() {
        release()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onRevoke() {
        // May come from a Binder thread.
        handler.post { if (owner != null) disconnect() }
    }

    override fun onDestroy() {
        release()
        super.onDestroy()
    }

    companion object {
        private const val LOOPBACK = "127.0.0.1"
        private const val CHANNEL = "solar.browserVpn"
        private const val NOTIFICATION = 2
        private const val DISCONNECT = "net.solar.orbits.browser.DISCONNECT"
        private const val CHECK_MS = 5000L
        private const val LEASE_MS = 45000L
        private val handler = Handler(Looper.getMainLooper())
        private var pending: Session? = null
        @Volatile private var active: SolarBrowserVpn? = null

        // State changes occur on the main thread. There is no persistent
        // startup intent or location to read a previous session from disk.
        internal fun start(context: Context, browser: VpnBrowser, id: String, port: Int, name: String, reply: (Boolean) -> Unit) {
            if (pending != null || active != null || port !in 1024..65535 ||
                runCatching { java.util.UUID.fromString(id).toString() }.getOrNull() != id) {
                reply(false)
                return
            }
            val label = "Solar VPN · " + name.replace(Regex("[\\p{Cc}\\p{Cf}]"), "").take(80)
            val session = Session(id, browser, port, label, reply)
            pending = session
            try {
                val intent = Intent(context, SolarBrowserVpn::class.java).setIdentifier(id)
                ContextCompat.startForegroundService(context, intent)
                handler.postDelayed({ if (pending === session) stop(id) }, 10000)
            } catch (_: RuntimeException) {
                stop(id)
            }
        }

        internal fun stop(id: String) {
            pending?.takeIf { it.id == id }?.let {
                pending = null
                it.resolve(false)
            }
            active?.takeIf { it.owner?.id == id }?.disconnect()
        }

        internal fun status(id: String): String? {
            val session = active?.owner ?: return null
            if (session.id == id) session.heartbeat = SystemClock.elapsedRealtime()
            return session.id
        }

        internal fun accepts(id: String, sourcePort: Int): Boolean {
            val service = active ?: return false
            val session = service.owner ?: return false
            if (session.id != id || sourcePort !in 1..65535) return false
            return try {
                val uid = service.getSystemService(ConnectivityManager::class.java).getConnectionOwnerUid(
                    OsConstants.IPPROTO_TCP, InetSocketAddress(LOOPBACK, sourcePort),
                    InetSocketAddress(LOOPBACK, session.port)
                )
                uid == session.browser.uid && service.owner === session && active === service
            } catch (_: RuntimeException) {
                false
            }
        }
    }
}
