package net.solar.orbits.widgets

import android.app.Activity
import android.appwidget.AppWidgetManager
import android.content.Intent
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.widget.ArrayAdapter
import android.widget.ImageView
import android.widget.ListView
import android.widget.TextView
import net.solar.orbits.MainActivity
import net.solar.orbits.R

/** The launcher opens this picker for every new instance and for Edit widget. */
class SpriteWidgetConfiguration : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val id = intent.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
        val result = Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, id)
        setResult(RESULT_CANCELED, result)
        if (!SolarWidgets.valid(this, id, SpriteWidgetProvider::class.java)) {
            finish()
            return
        }

        setContentView(R.layout.solar_picker)
        val choices = SolarWidgets.sprites(this).sortedWith(compareBy({ it.name.lowercase() }, { it.source }))
        val selected = SolarWidgets.selection(this, id)
        val list = findViewById<ListView>(R.id.solar_list)
        if (choices.isEmpty()) {
            findViewById<TextView>(R.id.solar_hint).setText(R.string.solar_widget_empty)
            findViewById<View>(R.id.solar_open).apply {
                visibility = View.VISIBLE
                setOnClickListener {
                    startActivity(Intent(this@SpriteWidgetConfiguration, MainActivity::class.java))
                    finish()
                }
            }
        } else {
            list.adapter = object : ArrayAdapter<WidgetSprite>(this, R.layout.solar_choice, choices) {
                override fun getView(position: Int, recycled: View?, parent: ViewGroup): View {
                    val row = recycled ?: layoutInflater.inflate(R.layout.solar_choice, parent, false)
                    val sprite = choices[position]
                    row.findViewById<TextView>(R.id.solar_name).text = sprite.name
                    row.findViewById<TextView>(R.id.solar_source).text = sprite.source
                    row.findViewById<ImageView>(R.id.solar_avatar).setImageBitmap(
                        WidgetArt.render(sprite.color, sprite.identity, false, WidgetMood.IDLE)
                    )
                    row.isActivated = selected == sprite.key
                    return row
                }
            }
            list.setOnItemClickListener { _, _, position, _ ->
                if (SolarWidgets.configure(this, id, choices[position].key)) setResult(RESULT_OK, result)
                finish()
            }
        }
        findViewById<View>(R.id.solar_cancel).setOnClickListener { finish() }
    }
}
