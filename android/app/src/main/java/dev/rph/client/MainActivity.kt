package dev.rph.client

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView

/** Connect screen: type the address the host prints, tap Connect. */
class MainActivity : Activity() {

    private lateinit var addressField: EditText
    private lateinit var errorText: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val pad = (24 * resources.displayMetrics.density).toInt()
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(pad, pad * 2, pad, pad)
        }

        root.addView(TextView(this).apply {
            text = "Remote Play — Phase 1"
            textSize = 22f
        })
        root.addView(TextView(this).apply {
            text = "Enter the address shown in the host window (PC and phone on the same Wi-Fi)."
            setPadding(0, pad / 2, 0, pad / 2)
        })

        addressField = EditText(this).apply {
            hint = "192.168.1.20:47900"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            setSingleLine()
            setText(prefs().getString(KEY_ADDRESS, ""))
        }
        root.addView(addressField, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT))

        root.addView(Button(this).apply {
            text = "Connect"
            setOnClickListener { connect() }
        })

        errorText = TextView(this).apply { setPadding(0, pad / 2, 0, 0) }
        root.addView(errorText)

        setContentView(root)
    }

    private fun connect() {
        val parsed = parseAddress(addressField.text.toString())
        if (parsed == null) {
            errorText.text = "Use the form 192.168.1.20:47900 (port is optional)."
            return
        }
        errorText.text = ""
        prefs().edit().putString(KEY_ADDRESS, addressField.text.toString().trim()).apply()
        startActivity(Intent(this, StreamActivity::class.java).apply {
            putExtra(StreamActivity.EXTRA_HOST, parsed.first)
            putExtra(StreamActivity.EXTRA_PORT, parsed.second)
        })
    }

    private fun prefs() = getSharedPreferences("rph", MODE_PRIVATE)

    companion object {
        private const val KEY_ADDRESS = "address"
        const val DEFAULT_PORT = 47900

        /** Returns (host, port) or null if the text is not a usable address. */
        fun parseAddress(raw: String): Pair<String, Int>? {
            val text = raw.trim()
            if (text.isEmpty()) return null
            val colon = text.lastIndexOf(':')
            if (colon < 0) return text to DEFAULT_PORT
            val host = text.substring(0, colon)
            val port = text.substring(colon + 1).toIntOrNull() ?: return null
            if (host.isEmpty() || port !in 1..65535) return null
            return host to port
        }
    }
}
