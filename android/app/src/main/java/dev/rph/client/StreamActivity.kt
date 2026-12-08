package dev.rph.client

import android.app.Activity
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.view.Gravity
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.TextView

/** Full-screen video with a small stats overlay in the corner. */
class StreamActivity : Activity(), SurfaceHolder.Callback, StreamClient.Listener {

    private lateinit var surfaceView: SurfaceView
    private lateinit var statsText: TextView
    private lateinit var root: FrameLayout
    private var client: StreamClient? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
        surfaceView = SurfaceView(this)
        root.addView(surfaceView, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT, Gravity.CENTER))

        statsText = TextView(this).apply {
            setTextColor(Color.WHITE)
            setBackgroundColor(0x88000000.toInt())
            textSize = 12f
            setPadding(12, 8, 12, 8)
            text = "Connecting…"
        }
        root.addView(statsText, FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.TOP or Gravity.START))

        setContentView(root)
        hideSystemBars()
        surfaceView.holder.addCallback(this)
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        val host = intent.getStringExtra(EXTRA_HOST) ?: run { finish(); return }
        val port = intent.getIntExtra(EXTRA_PORT, MainActivity.DEFAULT_PORT)
        client = StreamClient(host, port, holder.surface, this).also { it.start() }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {}

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        client?.stop()
        client = null
    }

    override fun onStats(text: String) {
        runOnUiThread { statsText.text = text }
    }

    override fun onVideoSize(width: Int, height: Int) {
        // Letterbox: fit the video inside the screen without stretching (16:9 on a 20:9 phone).
        runOnUiThread {
            val rw = root.width
            val rh = root.height
            if (width <= 0 || height <= 0 || rw <= 0 || rh <= 0) return@runOnUiThread
            val scale = minOf(rw.toFloat() / width, rh.toFloat() / height)
            surfaceView.layoutParams = FrameLayout.LayoutParams(
                (width * scale).toInt(), (height * scale).toInt(), Gravity.CENTER)
        }
    }

    override fun onDisconnected(reason: String) {
        runOnUiThread { statsText.text = "Disconnected: $reason\nPress back to return." }
    }

    @Suppress("DEPRECATION")
    private fun hideSystemBars() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let {
                it.hide(WindowInsets.Type.systemBars())
                it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            window.decorView.systemUiVisibility = (View.SYSTEM_UI_FLAG_FULLSCREEN
                or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                or View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN)
        }
    }

    companion object {
        const val EXTRA_HOST = "host"
        const val EXTRA_PORT = "port"
    }
}
