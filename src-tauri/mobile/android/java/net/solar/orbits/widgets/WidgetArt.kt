package net.solar.orbits.widgets

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import androidx.core.graphics.PathParser
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.roundToInt
import kotlin.math.sin

internal enum class WidgetMood { IDLE, BUSY, ATTENTION, OFFLINE, METEOR, ALIEN }

/** Native counterpart of Planet.tsx, also available when the WebView isn't running. */
internal object WidgetArt {
    // Keep the order and hash in sync with orbitIdentity.ts, including supplementary Unicode.
    private enum class Eyes { BRIGHT, HAPPY, CURIOUS, RELAXED, SPARKLE, ROUND, WINK, WIDE, SLEEPY, FOCUSED, LASHES, GLASSES, STAR, CRESCENT }
    private enum class Mouth { SMILE, GRIN, CHEEKY, BEAM, SOFT, SMIRK, OPEN, DELIGHTED, CAT, TOOTH, SURPRISED }
    private enum class Surface { ROCKY, OCEAN, CLOUDY, BANDED, CRATERED, ICY, LAVA, CRYSTAL, MARBLED }

    private fun pick(key: String, count: Int): Int {
        var hash = 0x811c9dc5.toInt()
        var index = 0
        while (index < key.length) {
            val code = key.codePointAt(index)
            hash = (hash xor code) * 16777619
            index += Character.charCount(code)
        }
        hash = (hash xor (hash ushr 16)) * 0x7feb352d
        return (((hash xor (hash ushr 15)).toLong() and 0xffffffffL) % count).toInt()
    }

    fun render(color: String, identity: String, sun: Boolean, mood: WidgetMood, blink: Boolean = false): Bitmap {
        val base = if (color.length == 7 && color.startsWith('#')) color.substring(1).toIntOrNull(16) else null
        val art = Portrait("$identity:$color", base ?: if (sun) 0xe8aa62 else 0x79bcb5, sun, mood)
        // Six physical pixels per design unit keep the half-pixel details sharp at small sizes.
        return Bitmap.createBitmap(144, 144, Bitmap.Config.ARGB_8888).also {
            it.density = Bitmap.DENSITY_NONE
            art.draw(Canvas(it), blink)
        }
    }

    private class Portrait(val key: String, val base: Int, val sun: Boolean, val mood: WidgetMood) {
        private val phase = pick("$key:variation", 8)
        private val surface = Surface.entries[pick("$key:surface", Surface.entries.size)]
        private val rings = if (sun) 0 else pick("$key:rings", 7)
        private val markings = if (sun) 2 else pick("$key:markings", 4)
        private val dark = Color.red(base) * .21 + Color.green(base) * .72 + Color.blue(base) * .07 < 95
        private val ink = if (dark) 0xfffff0d3.toInt() else 0xff20252a.toInt()
        private val glint = if (dark) 0xff253037.toInt() else 0xfffff4da.toInt()
        private val paint = Paint(0).apply { strokeJoin = Paint.Join.ROUND }

        fun draw(canvas: Canvas, blink: Boolean) = with(canvas) {
            scale(6f, 6f)
            if (rings >= 4) ring(front = false)
            val oblate = !sun && (surface == Surface.BANDED || surface == Surface.CLOUDY)
            val radius = if (sun) 7.8 else 8.7
            paint.style = Paint.Style.FILL
            for (y in 0..23) for (x in 0..23) {
                val dx = x - 11.5
                val dy = y - 11.5
                val distance = if (oblate) hypot(dx / 1.04, dy / .94) else hypot(dx, dy)
                val edge = if (!sun && surface == Surface.CRYSTAL) (max(abs(dx), abs(dy)) + distance) / 2 else distance
                paint.color = when {
                    edge <= radius -> {
                        var light = -(2.6 * (dx + dy)).roundToInt()
                        if (x < 7 && y < 10) light += 24
                        if (edge > radius - 1) light -= 30
                        if (sun) shade(light.toDouble()) else pattern(x, y, light)
                    }
                    sun && distance > 9 && distance < 11.6 && ((x + y) % 5 == 0 || x == 11 || y == 11) -> shade(-20.0)
                    else -> continue
                }
                drawRect(x.toFloat(), y.toFloat(), x + 1f, y + 1f, paint)
            }
            if (!sun) shape("M7 7h3v1H7zM6 8h2v2H6z", shade(48.0), alpha = 140)
            if (rings >= 4) ring(front = true)
            face(blink)
            if (markings and 1 != 0) {
                shape("M6 13h.5v.5H6zM7 13.5h.5v.5H7zM16 13h.5v.5H16zM15 13.5h.5v.5H15z", alpha = 115)
            }
            if (markings and 2 != 0) shape("M6 13h2v1H6zM15 13h2v1h-2z", 0xdf8c81, alpha = 115)
            if (mood == WidgetMood.ATTENTION) {
                // A stepped speech balloon stays visible on both pale and dark wallpapers.
                val bubble = "M16 .5H22.5V1.5H23.5V7H22.5V8H19L16 10V8H15V1.5H16Z"
                shape(bubble, 0xfff4d9)
                shape(bubble, 0x28202a, .65f)
                shape("M18.5 1.5h2L20 5h-1zM18.75 5.75h1.5v1.5h-1.5z", 0xb92a43)
            }
        }

        private fun shade(amount: Double, accent: Int = base, mix: Double = 0.0): Int {
            fun channel(shift: Int): Int {
                val a = (base shr shift) and 255
                val b = (accent shr shift) and 255
                return (a * (1 - mix) + b * mix + amount).roundToInt().coerceIn(0, 255)
            }
            return Color.rgb(channel(16), channel(8), channel(0))
        }

        private fun pattern(x: Int, y: Int, light: Int): Int {
            val soften = if (x in 7..16 && y in 10..16) .35 else 1.0
            fun tint(amount: Int, accent: Int = base, mix: Double = 0.0) =
                shade(light + amount * soften, accent, mix * soften)
            return when (surface) {
                Surface.OCEAN -> {
                    val land = sin((x + phase) * .65) + cos(y * .7 - phase) + sin((x + y) * .38)
                    if (land > .75) tint(7, 0xb5c988, .5) else tint(-5, 0x558fb3, .16)
                }
                Surface.CLOUDY -> if ((y / 3 + phase) % 3 == 0) tint(21, 0xf2e6da, .22) else tint(-7)
                Surface.BANDED -> when ((floor((y + sin(x * .3 + phase)) / 2).toInt() + phase + 10) % 4) {
                    0 -> tint(16)
                    1 -> tint(-17, 0xb798cb, .18)
                    2 -> tint(4)
                    else -> tint(-8)
                }
                Surface.CRATERED -> {
                    fun pit(cx: Int, cy: Int, size: Double): Int? {
                        val distance = hypot((x - cx).toDouble(), (y - cy).toDouble())
                        return when {
                            distance < size -> -27
                            distance < size + .8 -> if (x < cx) 16 else -6
                            else -> null
                        }
                    }
                    tint(pit(6, 7, 2.0) ?: pit(17, 7 + phase % 3, 2.4) ?: pit(6 + phase % 2, 17, 1.8) ?: pit(16, 18, 1.4) ?: 0)
                }
                Surface.ICY -> {
                    val ice = (x + y * 2 + phase) % 11 == 0 || (x * 2 - y + phase + 24) % 15 == 0
                    tint(if (ice) 29 else -4, 0xd5f2ed, .25)
                }
                Surface.LAVA -> if (abs(sin(x * .53 + phase) + cos(y * .68)) < .22) {
                    tint(14, 0xf6ae66, .7)
                } else tint(-15, 0x724b68, .23)
                Surface.CRYSTAL -> tint(if (x + y < 17 + phase) 20 else if (x - y > phase - 2) -19 else 3, 0xdfd2f4, .18)
                Surface.MARBLED -> tint(if (sin(x * .55 + sin(y * .5 + phase) * 2.1) > .25) 17 else -13, 0xe6c38e, .18)
                Surface.ROCKY -> tint(((x / 3 * 7 + y / 3 * 11 + phase) % 5 - 2) * 7)
            }
        }

        private fun Canvas.ring(front: Boolean) {
            save()
            if (rings != 4) rotate(if (phase % 2 == 0) -17f else 17f, 12f, 12f)
            paint.style = Paint.Style.STROKE
            paint.color = shade(36.0, 0xf4d8b0, .35)
            paint.alpha = if (front) 242 else 179
            paint.strokeWidth = .9f
            val sweep = if (front) 180f else 360f
            drawArc(1f, 6.75f, 23f, 17.25f, 0f, sweep, false, paint)
            if (rings == 6) {
                paint.strokeWidth = .45f
                drawArc(.5f, 5.65f, 23.5f, 18.35f, 0f, sweep, false, paint)
            }
            restore()
        }

        private fun Canvas.shape(data: String, color: Int = ink, width: Float = 0f, alpha: Int = 255) {
            paint.color = color
            paint.alpha = alpha
            paint.style = if (width == 0f) Paint.Style.FILL else Paint.Style.STROKE
            paint.strokeWidth = width
            drawPath(PathParser.createPathFromPathData(data), paint)
        }

        private fun Canvas.face(blink: Boolean) {
            val eyes = when {
                mood == WidgetMood.ALIEN -> Eyes.HAPPY
                mood == WidgetMood.METEOR || mood == WidgetMood.ATTENTION -> Eyes.WIDE
                sun -> Eyes.BRIGHT
                mood == WidgetMood.BUSY -> Eyes.FOCUSED
                mood == WidgetMood.OFFLINE -> Eyes.SLEEPY
                else -> Eyes.entries[pick("$key:eyes", Eyes.entries.size)]
            }
            val mouth = when {
                sun -> Mouth.SMILE
                mood == WidgetMood.BUSY -> Mouth.SMIRK
                mood == WidgetMood.ATTENTION -> Mouth.DELIGHTED
                mood == WidgetMood.OFFLINE -> Mouth.SOFT
                else -> Mouth.entries[pick("$key:smile", Mouth.entries.size)]
            }
            val dots = "M8 11h1v2H8zM14 11h1v2h-1z"
            if (blink) shape("M7.5 12h2M13.5 12h2", width = .75f)
            else when (eyes) {
                Eyes.BRIGHT, Eyes.GLASSES -> shape(dots)
                Eyes.HAPPY -> shape("M7.5 12l1-1 1 1M13.5 12l1-1 1 1", width = .65f)
                Eyes.RELAXED -> shape("M7.5 11.5h2M13.5 11.5h2", width = .65f)
                Eyes.CURIOUS -> {
                    shape("M8 11h1v2H8zM14 10.5h1.5V13H14z")
                    shape("M13.5 9h2", width = .65f)
                }
                Eyes.SPARKLE -> shape("M8.5 10.5v3M7 12h3M14.5 10.5v3M13 12h3", width = .65f)
                Eyes.ROUND, Eyes.WIDE -> {
                    shape(if (eyes == Eyes.WIDE) "M7.5 10.5h2v3h-2zM13.5 10.5h2v3h-2z" else "M7.5 11h2v2h-2zM13.5 11h2v2h-2z")
                    shape("M8 11v.75M14 11v.75", glint, .65f)
                }
                Eyes.WINK -> {
                    shape("M8 11h1.5v2H8z")
                    shape("M13.5 11l2 1-2 1", width = .65f)
                }
                Eyes.SLEEPY -> {
                    shape("M7.5 11h2v1h-2M13.5 11h2v1h-2", width = .65f)
                    shape("M7 9.5h2M14 9.5h2", width = .65f, alpha = 166)
                }
                Eyes.FOCUSED -> {
                    shape("M7 10l3 1M13 11l3-1", width = .65f)
                    shape(dots)
                }
                Eyes.LASHES -> shape("M7.5 11.5l1 1 1-1M13.5 11.5l1 1 1-1M7 10.5l.5 1M16 10.5l-.5 1", width = .65f)
                Eyes.STAR -> shape("M8.5 10l.5 1 1 .5-1 1-.5 1-.5-1-1-1 1-.5zM14.5 10l.5 1 1 .5-1 1-.5 1-.5-1-1-1 1-.5z")
                Eyes.CRESCENT -> shape("M8.5 10.5l-1 1.5 1 1M14.5 10.5l1 1.5-1 1", width = .65f)
            }
            if (eyes == Eyes.GLASSES) shape("M6.5 10.5h4v3h-4zM12.5 10.5h4v3h-4zM10.5 11.5h2", width = .5f)
            if (mood == WidgetMood.METEOR) {
                shape("M10.5 14h2v.5h.5V17h-.5v.5h-2V17H10v-2.5h.5z")
                shape("M10.75 16.5h1.5v.5h-1.5z", 0xe9a9a0)
                return
            }
            if (mood == WidgetMood.ALIEN) {
                shape("M8 13.5h7V16h-1v1h-1v.5h-3V17H9v-1H8z")
                shape("M8.75 14.25h5.5v1h-1V16h-3.5v-.75h-1z", glint)
                shape("M10.5 14.25V15m2-.75V15", width = .25f)
                return
            }
            when (mouth) {
                Mouth.SMILE -> shape("M10 14h1v1h2v-1h1", width = .7f)
                Mouth.GRIN, Mouth.DELIGHTED -> {
                    shape(if (mouth == Mouth.GRIN) "M9 14h5v1l-1 1h-3l-1-1z" else "M9 14h5l-1 2.5h-3z")
                    shape("M10 14.5h3", glint, .65f)
                }
                Mouth.CHEEKY -> shape("M10 14.5h2l2-1M14 13v1.5", width = .7f)
                Mouth.BEAM -> shape("M9 14l1 2h3l1-2z")
                Mouth.SOFT -> shape("M10 14.5l1.5.5 1.5-.5", width = .7f)
                Mouth.SMIRK -> shape("M9.5 15h2l2-1.5M13.5 13v1.5", width = .7f)
                Mouth.OPEN -> {
                    shape("M10 14h3v2h-3z")
                    shape("M10.5 15.7h2", 0xe9a9a0, .7f)
                }
                Mouth.CAT -> shape("M9 14.5l1 1 1.5-1 1.5 1 1-1M11.5 14v.5", width = .7f)
                Mouth.TOOTH -> {
                    shape("M9.5 14h4v2h-4z")
                    shape("M11 14.3h1v.7h-1z", glint)
                }
                Mouth.SURPRISED -> shape("M11 14h1v2h-1z")
            }
        }
    }
}
