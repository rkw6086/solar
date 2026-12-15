package net.solar.orbits.widgets

import android.animation.ValueAnimator
import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.util.Log
import android.widget.RemoteViews
import app.tauri.plugin.JSObject
import net.solar.orbits.MainActivity
import net.solar.orbits.R
import org.json.JSONArray
import org.json.JSONObject

/** Sprites on different hosts can have the same name and even the same local ID. */
internal class WidgetSprite(private val data: JSONObject) {
    val host = data.getString("hostId")
    val id = data.getString("spriteId")
    val key = JSONArray().put(host).put(id).toString()
    val name = data.getString("name")
    val source = data.getString("source")
    val identity = data.getString("identity")
    val color = data.getString("color")
    val mood = when {
        data.optBoolean("attention") -> WidgetMood.ATTENTION
        !data.optBoolean("online") -> WidgetMood.OFFLINE
        data.optBoolean("busy") -> WidgetMood.BUSY
        else -> WidgetMood.IDLE
    }

    fun target() = JSObject().apply {
        put("page", "chat")
        put("hostId", host)
        put("spriteId", id)
        if (mood == WidgetMood.ATTENTION && !data.isNull("threadId")) {
            put("threadId", data.getString("threadId"))
        }
    }
}

// Keep a private cache of display metadata so the launcher never has to start
// the Relay or a WebView to redraw a widget after a reboot or a resize.
internal object SolarWidgets {
    private const val DIRECTORY = "directory"
    private const val OPEN = "net.solar.orbits.widget.OPEN"
    private const val WIDGET_ID = AppWidgetManager.EXTRA_APPWIDGET_ID
    private fun prefs(context: Context) = context.getSharedPreferences("solar_widgets", Context.MODE_PRIVATE)
    private fun binding(id: Int) = "sprite.$id"
    fun selection(context: Context, id: Int) = prefs(context).getString(binding(id), null)

    private fun entries(array: JSONArray) = (0 until array.length()).map { array.getJSONObject(it) }

    private fun cached(context: Context) = JSONArray(prefs(context).getString(DIRECTORY, "[]"))
    fun sprites(context: Context) = entries(cached(context)).map(::WidgetSprite)

    @Synchronized
    fun sync(context: Context, args: JSONObject) {
        val offline = args.getJSONArray("offlineHosts")
        val keep = (0 until offline.length()).mapTo(mutableSetOf()) { offline.getString(it) }
        val before = entries(cached(context))
        val next = args.getJSONArray("sprites")
        // Only retain hosts the Relay still authorizes and has yet to rediscover.
        for (item in before) if (item.getString("hostId") in keep) {
            next.put(JSONObject(item.toString()).apply {
                put("online", false)
                put("busy", false)
                put("attention", false)
                remove("threadId")
            })
        }
        val encoded = next.toString()
        if (encoded == prefs(context).getString(DIRECTORY, "[]")) return
        prefs(context).edit().putString(DIRECTORY, encoded).apply()
        val old = before.associateBy { WidgetSprite(it).key }
        val current = entries(next).associateBy { WidgetSprite(it).key }
        val manager = AppWidgetManager.getInstance(context)
        val ids = manager.getAppWidgetIds(ComponentName(context, SpriteWidgetProvider::class.java))
        for (id in ids) {
            val key = selection(context, id) ?: continue
            val item = current[key]
            if (old[key]?.toString() != item?.toString()) {
                render(context, id, false, item?.let(::WidgetSprite))
            }
        }
    }

    @Synchronized
    fun configure(context: Context, id: Int, key: String): Boolean {
        if (!valid(context, id, SpriteWidgetProvider::class.java)) return false
        val sprite = sprites(context).find { it.key == key } ?: return false
        if (!render(context, id, false, sprite)) return false
        prefs(context).edit().putString(binding(id), key).apply()
        return true
    }

    fun forget(context: Context, ids: IntArray) {
        prefs(context).edit().apply { ids.forEach { remove(binding(it)) } }.apply()
    }

    fun restore(context: Context, old: IntArray, new: IntArray) {
        val assignments = old.zip(new).map { (from, to) -> to to selection(context, from) }
        prefs(context).edit().apply {
            old.forEach { remove(binding(it)) }
            assignments.forEach { (id, value) -> putString(binding(id), value) }
        }.apply()
    }

    fun valid(context: Context, id: Int, provider: Class<out AppWidgetProvider>): Boolean =
        id > 0 && AppWidgetManager.getInstance(context).getAppWidgetInfo(id)?.provider == ComponentName(context, provider)

    // Resolve the current binding on tap, never accept chat identifiers from
    // an external Intent or keep an outdated thread in a cached PendingIntent.
    fun target(context: Context, intent: Intent): JSObject? {
        if (intent.action != OPEN || (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) return null
        val id = intent.getIntExtra(WIDGET_ID, 0)
        intent.removeExtra(WIDGET_ID)
        if (valid(context, id, SunWidgetProvider::class.java)) return JSObject().apply { put("page", "inbox") }
        if (!valid(context, id, SpriteWidgetProvider::class.java)) return null
        val key = selection(context, id) ?: return null
        return sprites(context).find { it.key == key }?.target()
    }

    private fun tap(context: Context, id: Int, choose: Boolean): PendingIntent {
        val intent = if (choose) {
            Intent(context, SpriteWidgetConfiguration::class.java).setAction(AppWidgetManager.ACTION_APPWIDGET_CONFIGURE)
        } else {
            Intent(context, MainActivity::class.java).setAction(OPEN)
        }
        intent.putExtra(WIDGET_ID, id)
        return PendingIntent.getActivity(context, id, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
    }

    fun render(context: Context, id: Int, sun: Boolean, sprite: WidgetSprite? = null): Boolean {
        val choose = !sun && sprite == null
        val color = if (sun) "#e8aa62" else sprite?.color ?: "#85919a"
        val identity = sprite?.identity ?: if (sun) "Solar" else "Sprite"
        val mood = sprite?.mood ?: if (sun) WidgetMood.IDLE else WidgetMood.OFFLINE
        val description = when {
            sun -> context.getString(R.string.solar_widget_sun_description)
            sprite == null -> context.getString(R.string.solar_widget_configure)
            mood == WidgetMood.ATTENTION -> context.getString(R.string.solar_widget_waiting, sprite.name)
            mood == WidgetMood.BUSY -> context.getString(R.string.solar_widget_working, sprite.name)
            mood == WidgetMood.OFFLINE -> context.getString(R.string.solar_widget_offline, sprite.name)
            else -> sprite.name
        }
        fun layout() = RemoteViews(context.packageName, R.layout.solar_widget).apply {
            setContentDescription(R.id.solar_widget, description)
            setOnClickPendingIntent(R.id.solar_widget, tap(context, id, choose))
            removeAllViews(R.id.solar_widget)
        }
        val views = layout()
        val face = WidgetArt.render(color, identity, sun, mood)
        val animate = !choose && (Build.VERSION.SDK_INT < 26 || ValueAnimator.areAnimatorsEnabled())
        val attention = mood == WidgetMood.ATTENTION
        fun base(blink: Boolean): RemoteViews {
            val base = RemoteViews(context.packageName, R.layout.solar_base)
            base.setImageViewBitmap(R.id.solar_base, if (blink) WidgetArt.render(color, identity, sun, mood, true) else face)
            return base
        }
        if (!animate || !attention) views.addView(R.id.solar_widget, base(animate))
        if (animate) {
            val motion = RemoteViews(context.packageName, if (attention) R.layout.solar_attention else R.layout.solar_blink)
            motion.setImageViewBitmap(R.id.solar_face_a, face)
            motion.setImageViewBitmap(R.id.solar_face_b, face)
            // A different cadence even for duplicate copies of the same Sprite.
            val interval = if (attention) 2400 + id * 479L % 1301 else 4100 + id * 1291L % 3503
            motion.setInt(R.id.solar_motion, "setFlipInterval", interval.toInt())
            views.addView(R.id.solar_widget, motion)
            if (sun) {
                val visits = RemoteViews(context.packageName, R.layout.solar_visitors)
                visits.setImageViewBitmap(R.id.solar_reaction_meteor, WidgetArt.render(color, identity, true, WidgetMood.METEOR))
                visits.setImageViewBitmap(R.id.solar_reaction_alien, WidgetArt.render(color, identity, true, WidgetMood.ALIEN))
                views.addView(R.id.solar_widget, visits)
            }
        }
        fun publish(content: RemoteViews) = try {
            AppWidgetManager.getInstance(context).updateAppWidget(id, content)
            true
        } catch (_: RuntimeException) {
            Log.w("SolarWidgets", "The launcher declined a widget update")
            false
        }
        // Retry with a single frame if this host won't accept the animated layout.
        return publish(views) || (animate && publish(layout().apply { addView(R.id.solar_widget, base(false)) }))
    }
}

class SunWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        ids.forEach { SolarWidgets.render(context, it, true) }
    }
}

class SpriteWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        val sprites = SolarWidgets.sprites(context).associateBy { it.key }
        ids.forEach { SolarWidgets.render(context, it, false, sprites[SolarWidgets.selection(context, it)]) }
    }

    override fun onDeleted(context: Context, ids: IntArray) = SolarWidgets.forget(context, ids)
    override fun onRestored(context: Context, oldIds: IntArray, newIds: IntArray) =
        SolarWidgets.restore(context, oldIds, newIds)
}
