package net.solar.orbits.theme

import android.app.Activity
import android.graphics.Color
import androidx.core.view.WindowCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin

@InvokeArg
class BarsArgs {
  lateinit var background: String
  lateinit var mode: String
}

@TauriPlugin
class SolarThemePlugin(private val activity: Activity) : Plugin(activity) {
  @Command
  fun setBars(invoke: Invoke) {
    val args = invoke.parseArgs(BarsArgs::class.java)
    activity.runOnUiThread {
      val window = activity.window
      WindowCompat.setDecorFitsSystemWindows(window, false)
      val color = Color.parseColor(args.background)
      @Suppress("DEPRECATION")
      window.statusBarColor = color
      @Suppress("DEPRECATION")
      window.navigationBarColor = color
      val light = args.mode == "light"
      val controller = WindowCompat.getInsetsController(window, window.decorView)
      controller.isAppearanceLightStatusBars = light
      controller.isAppearanceLightNavigationBars = light
    }
    invoke.resolve()
  }
}
