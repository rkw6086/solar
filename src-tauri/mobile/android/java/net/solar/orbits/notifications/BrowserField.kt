package net.solar.orbits.notifications

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.os.Build
import android.text.InputFilter
import android.text.InputType
import android.view.View
import android.view.ViewStructure
import android.view.WindowManager
import android.view.autofill.AutofillManager
import android.view.inputmethod.EditorInfo
import android.widget.EditText
import android.widget.FrameLayout
import app.tauri.annotation.InvokeArg
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject

@InvokeArg
internal class BrowserFieldArgs {
    lateinit var origin: String
    lateinit var kind: String
    var name: String? = null
}

// Expose a single field to the user's chosen Autofill service. Report the
// remote origin, never a URL path, page content, current value or field token.
private class BrowserText(context: Context, private val args: BrowserFieldArgs) : EditText(context) {
    init {
        id = View.generateViewId()
        isSaveEnabled = false
        setSingleLine(true)
        filters = arrayOf(InputFilter.LengthFilter(8192))
        inputType = when (args.kind) {
            "password" -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            "otp" -> InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
            "number" -> InputType.TYPE_CLASS_NUMBER
            "email" -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS
            "tel" -> InputType.TYPE_CLASS_PHONE
            "url" -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            else -> InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        }
        imeOptions = EditorInfo.IME_ACTION_DONE or EditorInfo.IME_FLAG_NO_EXTRACT_UI or
            EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        hint = when (args.kind) {
            "otp" -> "Verification code"
            "tel" -> "Phone number"
            "url" -> "Website address"
            "text" -> "Enter text"
            else -> args.kind.replaceFirstChar { it.uppercaseChar() }
        }
        if (Build.VERSION.SDK_INT >= 26) {
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_YES
            when (args.kind) {
                "password" -> setAutofillHints(View.AUTOFILL_HINT_PASSWORD)
                "username" -> setAutofillHints(View.AUTOFILL_HINT_USERNAME)
                "email" -> setAutofillHints(View.AUTOFILL_HINT_EMAIL_ADDRESS, View.AUTOFILL_HINT_USERNAME)
                "tel" -> setAutofillHints(View.AUTOFILL_HINT_PHONE)
                "otp" -> setAutofillHints("one-time-code")
            }
        }
        if (Build.VERSION.SDK_INT >= 30) setImportantForContentCapture(View.IMPORTANT_FOR_CONTENT_CAPTURE_NO)
    }

    override fun onProvideAutofillStructure(structure: ViewStructure, flags: Int) {
        super.onProvideAutofillStructure(structure, flags)
        if (Build.VERSION.SDK_INT < 26) return
        structure.setWebDomain(args.origin)
        structure.setDataIsSensitive(true)
        val htmlType = when (args.kind) {
            "password", "email", "number", "url", "tel", "search" -> args.kind
            else -> "text"
        }
        val html = structure.newHtmlInfoBuilder("input") ?: return
        html.addAttribute("type", htmlType)
        args.name?.let { html.addAttribute("name", it) }
        when (args.kind) {
            "password" -> html.addAttribute("autocomplete", "current-password")
            "username", "email" -> html.addAttribute("autocomplete", "username")
            "otp" -> html.addAttribute("autocomplete", "one-time-code")
        }
        structure.setHtmlInfo(html.build())
    }
}

internal class BrowserFieldPrompt(private val activity: Activity) {
    private var dialog: AlertDialog? = null

    fun dismiss() { dialog?.dismiss() }

    fun show(invoke: Invoke) {
        val args = invoke.parseArgs(BrowserFieldArgs::class.java)
        activity.runOnUiThread {
            if (dialog != null || activity.isFinishing || activity.isDestroyed) {
                invoke.resolve(JSObject())
                return@runOnUiThread
            }
            val editor = BrowserText(activity, args)
            val margin = (24 * activity.resources.displayMetrics.density).toInt()
            val container = FrameLayout(activity).apply {
                setPadding(margin, 0, margin, 0)
                addView(editor)
            }
            val builder = AlertDialog.Builder(activity)
                .setTitle("Fill on the remote computer")
                .setMessage(args.origin + "\n\nCheck the site before sending. The remote browser will receive this value.")
                .setView(container)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton("Fill field", null)
            if (Build.VERSION.SDK_INT >= 26) builder.setNeutralButton("Autofill", null)
            val sheet = builder.create()
            dialog = sheet
            sheet.window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
            sheet.window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE)
            var result: String? = null
            sheet.setOnDismissListener {
                dialog = null
                if (Build.VERSION.SDK_INT >= 26) activity.getSystemService(AutofillManager::class.java)?.cancel()
                editor.text.clear()
                invoke.resolve(JSObject().apply { result?.let { put("value", it) } })
                result = null
            }
            sheet.show()
            editor.requestFocus()
            if (Build.VERSION.SDK_INT >= 26) {
                sheet.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener {
                    val manager = activity.getSystemService(AutofillManager::class.java)
                    if (manager?.isEnabled == true) manager.requestAutofill(editor)
                    else editor.error = "Enable a password manager in Android settings or type a value here."
                }
            }
            // Autofill, keyboard actions and dismissals never authorize a send.
            sheet.getButton(AlertDialog.BUTTON_POSITIVE).apply {
                filterTouchesWhenObscured = true
                setOnClickListener {
                    if (editor.text.isEmpty()) return@setOnClickListener
                    result = editor.text.toString()
                    sheet.dismiss()
                }
            }
        }
    }
}
