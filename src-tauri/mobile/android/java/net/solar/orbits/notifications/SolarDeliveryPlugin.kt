package net.solar.orbits.notifications

import android.Manifest
import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.net.Uri
import android.net.VpnService
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.util.Base64
import android.util.Log
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.lifecycle.Lifecycle
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.io.IOException
import java.util.concurrent.atomic.AtomicReference
import net.solar.orbits.MainActivity
import net.solar.orbits.R
import net.solar.orbits.widgets.SolarWidgets
import org.json.JSONArray

private const val NOTIFICATIONS = "notifications"
private const val MAX_SPRITE_CHANNELS = 64
private const val CHIME_BYTES = 70_604 // 800 ms mono PCM + RIFF header
private const val SPRITE_CHANNEL = "solar.sprite."
private const val DEFAULT_CHANNEL = "solar.spriteAlerts"
private const val OPEN_NOTICE = "net.solar.orbits.notification.OPEN."
private val digest = Regex("[0-9a-f]{64}")

@InvokeArg
internal class DeliveryArgs {
    lateinit var action: String
}

@InvokeArg
internal class NoticeArgs {
    lateinit var id: String
    lateinit var voice: String
    lateinit var spriteName: String
    lateinit var title: String
    lateinit var chime: String
}

@TauriPlugin(permissions = [
    Permission(strings = [Manifest.permission.POST_NOTIFICATIONS], alias = NOTIFICATIONS)
])
class SolarDeliveryPlugin(private val activity: Activity) : Plugin(activity) {
    private val context = activity.applicationContext
    private val widgetTarget = AtomicReference(target(activity.intent))
    private var mainView: WebView? = null
    private val notifications = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
    private val power = context.getSystemService(Context.POWER_SERVICE) as PowerManager

    private fun enabled() = NotificationManagerCompat.from(context).areNotificationsEnabled()

    private fun canRequest() = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
        !enabled() && getPermissionState(NOTIFICATIONS) in
        setOf(PermissionState.PROMPT, PermissionState.PROMPT_WITH_RATIONALE)

    private fun settings() = JSObject().apply {
        put("notificationsEnabled", enabled())
        put("canRequestNotifications", canRequest())
        put("backgroundEnabled", SolarRelayService.optedIn(context))
        put("batteryUnrestricted", power.isIgnoringBatteryOptimizations(context.packageName))
    }

    @Command
    fun status(invoke: Invoke) = invoke.resolve(settings())

    @Command
    fun vpnBrowsers(invoke: Invoke) {
        val supported = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q
        val browsers = JSONArray()
        if (supported) {
            for (browser in VpnBrowser.installed(context)) {
                browsers.put(JSObject().apply {
                    put("id", browser.id)
                    put("name", browser.name)
                    put("isDefault", browser.isDefault)
                })
            }
        }
        invoke.resolve(JSObject().apply {
            put("supported", supported)
            put("browsers", browsers)
        })
    }

    @Command
    fun vpnPrepare(invoke: Invoke) {
        activity.runOnUiThread {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
                invoke.reject("Browser VPN requires Android 10 or newer.")
                return@runOnUiThread
            }
            try {
                val id = invoke.getArgs().getString("browser")
                check(VpnBrowser.installed(context).any { it.id == id })
                val consent = VpnService.prepare(activity)
                if (consent == null) invoke.resolve(JSObject())
                else startActivityForResult(invoke, consent, "vpnConsent")
            } catch (_: Exception) {
                invoke.reject("Android couldn’t request browser VPN permission.")
            }
        }
    }

    @ActivityCallback
    fun vpnConsent(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode == Activity.RESULT_OK && runCatching { VpnService.prepare(activity) == null }.getOrDefault(false)) {
            invoke.resolve(JSObject())
        } else invoke.reject("Android VPN permission was declined.")
    }

    @Command
    fun vpnStart(invoke: Invoke) {
        activity.runOnUiThread {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
                invoke.reject("Browser VPN requires Android 10 or newer.")
                return@runOnUiThread
            }
            try {
                val args = invoke.getArgs()
                val id = args.getString("sessionId")
                val browser = VpnBrowser.installed(context).first { it.id == args.getString("browser") }
                check(VpnService.prepare(activity) == null)
                SolarBrowserVpn.start(context, browser, id, args.getInt("port"), args.getString("spriteName")) { ready ->
                    if (ready && !activity.isFinishing && !activity.isDestroyed && activity.hasWindowFocus() &&
                        runCatching { activity.startActivity(browser.launch()) }.isSuccess) {
                        invoke.resolve(JSObject())
                    } else {
                        SolarBrowserVpn.stop(id)
                        invoke.reject("Android couldn’t open this browser on the VPN. Keep Solar in front and retry.")
                    }
                }
            } catch (_: Exception) {
                invoke.reject("Android couldn’t start the browser VPN.")
            }
        }
    }

    @Command
    fun vpnStatus(invoke: Invoke) {
        val id = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q)
            SolarBrowserVpn.status(invoke.getArgs().getString("sessionId")) else null
        invoke.resolve(JSObject().apply {
            put("active", id != null)
            if (id != null) put("sessionId", id)
        })
    }

    @Command
    fun vpnClient(invoke: Invoke) {
        val args = invoke.getArgs()
        val allowed = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
            SolarBrowserVpn.accepts(args.getString("sessionId"), args.optInt("sourcePort"))
        invoke.resolve(JSObject().apply { put("allowed", allowed) })
    }

    @Command
    fun vpnStop(invoke: Invoke) {
        activity.runOnUiThread {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                SolarBrowserVpn.stop(invoke.getArgs().getString("sessionId"))
            }
            invoke.resolve(JSObject())
        }
    }

    override fun load(webView: WebView) {
        mainView = webView
        val current = activity as? AppCompatActivity ?: return
        if (current.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) onResume(current)
    }

    override fun onNewIntent(intent: Intent) {
        widgetTarget.set(target(intent) ?: return)
        // The event is only a wake-up. Never interpolate Relay data into JS.
        mainView?.evaluateJavascript("window.dispatchEvent(new Event('solar-widget-open'))", null)
    }

    private fun target(intent: Intent): JSObject? {
        val action = intent.action
        if (action == null || !action.startsWith(OPEN_NOTICE)) return SolarWidgets.target(context, intent)
        if ((intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) return null
        val tag = action.removePrefix(OPEN_NOTICE)
        intent.action = null
        if (!digest.matches(tag)) return null
        // Only Rust's verified Relay directory can resolve this opaque tag.
        return JSObject().apply { put("noticeTag", tag) }
    }

    private fun openNotice(tag: String): PendingIntent {
        // Distinct actions keep each sender's PendingIntent independent.
        val intent = Intent(context, MainActivity::class.java).setAction(OPEN_NOTICE + tag)
        return PendingIntent.getActivity(context, 0, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
    }

    @Command
    fun takeWidgetTarget(invoke: Invoke) = invoke.resolve(widgetTarget.getAndSet(null) ?: JSObject())

    @Command
    fun syncWidgets(invoke: Invoke) {
        try {
            SolarWidgets.sync(context, invoke.getArgs())
            invoke.resolve()
        } catch (_: Exception) {
            invoke.reject("Android couldn’t refresh the Solar widgets.")
        }
    }

    override fun onResume(activity: AppCompatActivity) {
        val service = Intent(context, SolarRelayService::class.java)
        if (!enabled() && SolarRelayService.running) activity.stopService(service)
        if (enabled() && SolarRelayService.optedIn(context) && !SolarRelayService.running) {
            try {
                ContextCompat.startForegroundService(activity, service)
            } catch (_: RuntimeException) {
                SolarRelayService.setOptIn(context, false)
                Log.w("SolarDelivery", "Android declined to resume the Relay service")
            }
        }
    }

    @Command
    fun configure(invoke: Invoke) {
        val args = invoke.parseArgs(DeliveryArgs::class.java)
        activity.runOnUiThread {
            try {
                when (args.action) {
                    "requestNotifications" -> if (canRequest()) {
                        requestPermissionForAlias(NOTIFICATIONS, invoke, "notificationPermission")
                        return@runOnUiThread
                    }
                    "openNotificationSettings" -> activity.startActivity(notificationSettingsIntent())
                    "enableBackground" -> {
                        if (!enabled()) {
                            invoke.reject("Allow notifications before enabling background delivery.")
                            return@runOnUiThread
                        }
                        startBackground()
                        SolarRelayService.setOptIn(context, true)
                    }
                    "disableBackground" -> {
                        SolarRelayService.setOptIn(context, false)
                        activity.stopService(Intent(context, SolarRelayService::class.java))
                    }
                    "openBatterySettings" -> {
                        val battery = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
                        try {
                            activity.startActivity(battery)
                        } catch (_: android.content.ActivityNotFoundException) {
                            activity.startActivity(appSettingsIntent())
                        }
                    }
                    else -> {
                        invoke.reject("Unknown Android notification setting.")
                        return@runOnUiThread
                    }
                }
                invoke.resolve(settings())
            } catch (_: RuntimeException) {
                invoke.reject("Android couldn’t change this delivery setting.")
            }
        }
    }

    @PermissionCallback
    fun notificationPermission(invoke: Invoke) = invoke.resolve(settings())

    private fun startBackground() {
        ContextCompat.startForegroundService(activity, Intent(context, SolarRelayService::class.java))
    }

    private fun appSettingsIntent() = Intent(
        Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${context.packageName}")
    )

    private fun notificationSettingsIntent() = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
    } else {
        appSettingsIntent()
    }

    @Command
    fun postNotice(invoke: Invoke) {
        val notice = invoke.parseArgs(NoticeArgs::class.java)
        if (!enabled() || !digest.matches(notice.id) || !digest.matches(notice.voice)) {
            invoke.resolve()
            return
        }
        try {
            val channel = SPRITE_CHANNEL + notice.voice
            val legacy = Build.VERSION.SDK_INT < Build.VERSION_CODES.O
            val hasRoom = legacy || notifications.getNotificationChannel(channel) != null ||
                notifications.notificationChannels.count { it.id.startsWith(SPRITE_CHANNEL) } < MAX_SPRITE_CHANNELS
            val chime = if (hasRoom) storeChime(notice) else null
            val channelId = if (chime != null) channel else DEFAULT_CHANNEL
            val sound = chime ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_NOTIFICATION)
            if (!legacy) {
                val label = if (chime == null) "Sprite alerts" else notice.spriteName
                notifications.createNotificationChannel(
                    NotificationChannel(channelId, label, NotificationManager.IMPORTANCE_DEFAULT).apply {
                        description = "Messages and approvals from Solar Sprites"
                        setSound(sound, AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_NOTIFICATION).build())
                    }
                )
            }
            val alert = NotificationCompat.Builder(context, channelId)
                .setSmallIcon(R.drawable.ic_sprite_alert)
                .setContentTitle(notice.spriteName)
                .setContentText(notice.title)
                .setContentIntent(openNotice(notice.id))
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setCategory(NotificationCompat.CATEGORY_MESSAGE)
                .setAutoCancel(true)
                .setOnlyAlertOnce(true)
            if (legacy) alert.setSound(sound)
            notifications.notify(notice.id, 0, alert.build())
            invoke.resolve()
        } catch (_: RuntimeException) {
            Log.w("SolarDelivery", "Android declined to show a Sprite notification")
            invoke.reject("Android couldn’t show the Sprite notification.")
        }
    }

    private fun storeChime(notice: NoticeArgs): Uri? {
        return try {
            val directory = File(context.filesDir, "sprite-chimes")
            val file = File(directory, "${notice.voice}.wav")
            if (file.length() != CHIME_BYTES.toLong()) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O &&
                    directory.list()?.size?.let { it >= MAX_SPRITE_CHANNELS } == true) {
                    return null
                }
                if (notice.chime.length > 94_144) return null
                val wav = Base64.decode(notice.chime, Base64.NO_WRAP)
                if (wav.size != CHIME_BYTES || !wav.copyOf(4).contentEquals(byteArrayOf(82, 73, 70, 70))) {
                    return null
                }
                directory.mkdirs()
                file.writeBytes(wav)
            }
            FileProvider.getUriForFile(context, "${context.packageName}.sprite-sounds", file)
        } catch (_: IOException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }
}

// Keep the published sound URI stable across installations and restrict it to
// the app's small, generated WAV files.
class SolarChimeProvider : FileProvider()
