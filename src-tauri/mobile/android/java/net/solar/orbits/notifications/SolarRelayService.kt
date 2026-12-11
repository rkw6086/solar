package net.solar.orbits.notifications

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import net.solar.orbits.R

/** Keeps Solar's live Relay connection available while its activity is in the background. */
class SolarRelayService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            setOptIn(this, false)
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }

        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
                manager.createNotificationChannel(
                    NotificationChannel(CHANNEL, "Relay connection", NotificationManager.IMPORTANCE_LOW)
                )
            }
            val stop = PendingIntent.getService(
                this, 0, Intent(this, SolarRelayService::class.java).setAction(ACTION_STOP),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
            )
            val alert = NotificationCompat.Builder(this, CHANNEL)
                .setSmallIcon(R.drawable.ic_sprite_alert)
                .setContentTitle("Solar is listening")
                .setContentText("Waiting for notifications from your Relays")
                .setContentIntent(openApp(this))
                .setOngoing(true)
                .setShowWhen(false)
                .setSilent(true)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .addAction(0, "Stop", stop)
                .build()
            val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING
            } else {
                0
            }
            ServiceCompat.startForeground(this, SERVICE_NOTIFICATION_ID, alert, type)
            running = true
        } catch (_: RuntimeException) {
            setOptIn(this, false)
            Log.w("SolarDelivery", "Android declined to start the Relay service")
            stopSelf()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        running = false
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL = "solar.relayConnection"
        private const val SERVICE_NOTIFICATION_ID = 1
        private const val ACTION_STOP = "net.solar.orbits.notifications.STOP"
        private const val PREFS = "solar_delivery"
        private const val BACKGROUND = "background_enabled"

        @Volatile
        var running = false
            private set

        fun optedIn(context: Context) =
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(BACKGROUND, false)

        fun setOptIn(context: Context, enabled: Boolean) {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                .putBoolean(BACKGROUND, enabled).apply()
        }

        fun openApp(context: Context): PendingIntent? {
            val launch = context.packageManager.getLaunchIntentForPackage(context.packageName) ?: return null
            return PendingIntent.getActivity(
                context, 0, launch, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
            )
        }
    }
}
