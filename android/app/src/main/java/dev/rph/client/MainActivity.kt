package dev.rph.client

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning

/**
 * Home screen. Not paired yet: scan the QR the host shows (or paste its link).
 * Paired: one Connect button, with the PC address editable in case its IP changed.
 */
class MainActivity : Activity() {

    private lateinit var root: LinearLayout
    private lateinit var statusText: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pad = dp(24)
        root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(pad, pad * 2, pad, pad)
        }
        setContentView(root)
    }

    override fun onResume() {
        super.onResume()
        render()
    }

    private fun render() {
        root.removeAllViews()
        root.addView(TextView(this).apply { text = "Remote Play"; textSize = 24f })
        val paired = PairingStore.load(this)
        if (paired == null) renderUnpaired() else renderPaired(paired)
        statusText = TextView(this).apply { setPadding(0, dp(12), 0, 0) }
        root.addView(statusText)
    }

    private fun renderUnpaired() {
        root.addView(text("Pair this phone with your PC once. On the PC, start the host: it shows a QR code."))
        root.addView(button("Scan QR code") { scanQr() })
        root.addView(text("Or paste the pairing link the host printed:"))
        val linkField = EditText(this).apply {
            hint = "rph://pair?…"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            setSingleLine()
        }
        root.addView(linkField, matchWidth())
        root.addView(button("Pair") { startPairing(linkField.text.toString()) })
    }

    private fun renderPaired(host: PairedHost) {
        root.addView(text("Paired with ${host.hostName}. The connection is encrypted and only this phone is allowed in."))
        val addressField = EditText(this).apply {
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            setSingleLine()
            setText(host.address)
        }
        root.addView(text("PC address (change it only if the PC's IP changed):"))
        root.addView(addressField, matchWidth())
        root.addView(button("Connect") {
            val address = addressField.text.toString().trim()
            if (parseAddress(address) == null) {
                statusText.text = "Use the form 192.168.1.20:47900."
                return@button
            }
            if (address != host.address) PairingStore.updateAddress(this, address)
            startActivity(Intent(this, StreamActivity::class.java))
        })
        root.addView(button("Unpair and pair again") {
            PairingStore.clear(this)
            render()
        })
    }

    private fun scanQr() {
        val options = GmsBarcodeScannerOptions.Builder()
            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
            .build()
        GmsBarcodeScanning.getClient(this, options).startScan()
            .addOnSuccessListener { code -> startPairing(code.rawValue ?: "") }
            .addOnCanceledListener { statusText.text = "Scan cancelled." }
            .addOnFailureListener { e ->
                statusText.text = "Scanner unavailable (${e.message}). Paste the link instead."
            }
    }

    private fun startPairing(link: String) {
        val invite = PairingInvite.parse(link)
        if (invite == null) {
            statusText.text = "That is not a Remote Play pairing code."
            return
        }
        startActivity(Intent(this, StreamActivity::class.java).apply {
            putExtra(StreamActivity.EXTRA_PAIR_LINK, link.trim())
        })
    }

    private fun text(s: String) = TextView(this).apply { text = s; setPadding(0, dp(12), 0, dp(6)) }

    private fun button(label: String, onClick: (View) -> Unit) = Button(this).apply {
        text = label
        setOnClickListener(onClick)
    }

    private fun matchWidth() = LinearLayout.LayoutParams(
        LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT)

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

    companion object {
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
