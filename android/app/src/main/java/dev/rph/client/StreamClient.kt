package dev.rph.client

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface
import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.concurrent.CopyOnWriteArrayList
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLException
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory
import javax.net.ssl.X509TrustManager
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * Connects to the host, receives H.264 frames over TCP and decodes them straight onto [surface].
 *
 * Threads: one reads the socket and feeds the decoder, one drains decoded frames to the screen,
 * one sends a ping every second so we can show round-trip time.
 * Wire format: see host/src/protocol.rs.
 */
class StreamClient(
    private val host: String,
    private val port: Int,
    private val target: Target,
    private val surface: Surface,
    private val listener: Listener,
) {
    /** Where to connect, which host key to accept, and what to say after the handshake. */
    class Target(val address: String, val fingerprint: String, val hello: ByteArray)

    interface Listener {
        fun onAuthenticated()
        fun onStats(text: String)
        fun onVideoSize(width: Int, height: Int)
        fun onDisconnected(reason: String)
    }

    private val running = AtomicBoolean(false)
    private var socket: Socket? = null
    private var decoder: MediaCodec? = null
    private var decoderName = "none"
    private val threads = CopyOnWriteArrayList<Thread>()

    // Stats, reset every second by the ping thread.
    private val framesIn = AtomicLong()
    private val framesOut = AtomicLong()
    private val bytesIn = AtomicLong()
    private val decodeUsTotal = AtomicLong()
    private val decodeUsMax = AtomicLong()
    @Volatile private var rttMs = -1.0
    @Volatile private var lowLatencyMode = "unknown"

    fun start() {
        if (!running.compareAndSet(false, true)) return
        threads += Thread(::networkLoop, "rph-net").apply { start() }
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        try { socket?.close() } catch (_: IOException) {}
        threads.forEach { if (it !== Thread.currentThread()) it.join(1000) }
        threads.clear()
        releaseDecoder()
    }

    // ---------------------------------------------------------------- network + input side

    private fun networkLoop() {
        try {
            val plain = Socket()
            plain.tcpNoDelay = true
            plain.receiveBufferSize = 1 shl 20
            socket = plain
            listener.onStats("Connecting to $host:$port…")
            plain.connect(InetSocketAddress(host, port), CONNECT_TIMEOUT_MS)
            plain.soTimeout = HELLO_TIMEOUT_MS

            // TLS 1.3, accepting only the host key we pinned at pairing time.
            val tls = pinnedSocketFactory(target.fingerprint)
                .createSocket(plain, host, port, true) as SSLSocket
            tls.enabledProtocols = arrayOf("TLSv1.3")
            socket = tls
            try {
                tls.startHandshake()
            } catch (e: SSLException) {
                throw IOException("this PC's security key does not match the paired one. " +
                    "If you reinstalled the host, unpair and pair again.", e)
            }

            val input = DataInputStream(BufferedInputStream(tls.inputStream, 1 shl 16))
            val output = DataOutputStream(tls.outputStream)
            output.write(target.hello)
            output.flush()

            val magic = ByteArray(4)
            input.readFully(magic)
            val status = input.readUnsignedByte()
            if (String(magic, Charsets.US_ASCII) != "RPH2") throw IOException("not a Remote Play host (or an older version)")
            when (status) {
                0 -> {}
                1 -> throw IOException("the PC doesn't know this phone. Unpair and pair again.")
                2 -> throw IOException("the PC isn't in pairing mode. Start the host with --pair and scan the new QR code.")
                3 -> throw IOException("pairing code is wrong or expired (codes last 5 minutes). Scan the new QR code.")
                else -> throw IOException("the PC rejected the request (status $status)")
            }
            tls.soTimeout = 0
            listener.onAuthenticated()
            listener.onStats("Connected, waiting for video…")
            threads += Thread({ pingLoop(output) }, "rph-ping").apply { start() }

            var buffer = ByteArray(1 shl 20)
            while (running.get()) {
                val length = input.readInt()
                val flags = input.readUnsignedByte()
                input.readLong() // host time; used from Phase 2 on for clock sync
                if (length < 0 || length > MAX_FRAME_BYTES) throw IOException("bad frame length $length")
                if (buffer.size < length) buffer = ByteArray(length)
                input.readFully(buffer, 0, length)

                if (flags and FLAG_PONG != 0) {
                    val sentUs = ByteBuffer.wrap(buffer, 0, 8).long
                    rttMs = (nowUs() - sentUs) / 1000.0
                    continue
                }
                framesIn.incrementAndGet()
                bytesIn.addAndGet(length.toLong())
                feedDecoder(buffer, length, flags and FLAG_KEYFRAME != 0)
            }
        } catch (e: Exception) {
            if (running.get()) {
                Log.w(TAG, "stream ended", e)
                listener.onDisconnected(e.message ?: e.javaClass.simpleName)
            }
        } finally {
            running.set(false)
            try { socket?.close() } catch (_: IOException) {}
        }
    }

    private fun pingLoop(output: DataOutputStream) {
        val msg = ByteBuffer.allocate(9)
        try {
            while (running.get()) {
                msg.clear()
                msg.put(MSG_PING.toByte()).putLong(nowUs())
                output.write(msg.array())
                output.flush()
                Thread.sleep(1000)
                publishStats()
            }
        } catch (_: InterruptedException) {
        } catch (_: IOException) {
            // The network thread reports the disconnect.
        }
    }

    private fun feedDecoder(data: ByteArray, length: Int, keyframe: Boolean) {
        val codec: MediaCodec = decoder ?: run {
            if (!keyframe) return // can't start mid-GOP; the host sends a keyframe first anyway
            val created = createDecoder(data, length)
            decoder = created
            threads += Thread({ outputLoop(created) }, "rph-render").apply { start() }
            created
        }
        var index: Int
        do {
            index = codec.dequeueInputBuffer(INPUT_TIMEOUT_US)
            if (!running.get()) return
        } while (index < 0)
        val buf = codec.getInputBuffer(index) ?: throw IOException("decoder gave a null input buffer")
        buf.clear()
        buf.put(data, 0, length)
        // presentationTimeUs = arrival time, so the output side can measure decode time.
        codec.queueInputBuffer(index, 0, length, nowUs(), 0)
    }

    // ---------------------------------------------------------------- decoder setup

    private fun createDecoder(keyframe: ByteArray, length: Int): MediaCodec {
        val nals = splitAnnexB(keyframe, length)
        val sps = nals.firstOrNull { (keyframe[it.first].toInt() and 0x1f) == 7 }
        val pps = nals.firstOrNull { (keyframe[it.first].toInt() and 0x1f) == 8 }
            ?: throw IOException("first keyframe has no SPS/PPS")
        if (sps == null) throw IOException("first keyframe has no SPS/PPS")

        val info = pickDecoder() ?: throw IOException("this phone has no H.264 decoder")
        decoderName = info.name

        // Try the most aggressive low-latency options first and back off if configure() rejects them.
        var lastError: Exception? = null
        for (level in 0..2) {
            val format = MediaFormat.createVideoFormat(MIME, 1920, 1080).apply {
                setByteBuffer("csd-0", withStartCode(keyframe, sps))
                setByteBuffer("csd-1", withStartCode(keyframe, pps))
                applyLowLatency(this, level)
            }
            val codec = MediaCodec.createByCodecName(info.name)
            try {
                codec.configure(format, surface, null, 0)
                codec.start()
                lowLatencyMode = describeLevel(info, level)
                Log.i(TAG, "decoder ${info.name} started, $lowLatencyMode")
                return codec
            } catch (e: Exception) {
                Log.w(TAG, "configure failed at level $level", e)
                lastError = e
                codec.release()
            }
        }
        throw IOException("decoder ${info.name} refused every configuration: ${lastError?.message}")
    }

    /** Prefers a hardware decoder; on Android 10+ we can ask directly. */
    private fun pickDecoder(): MediaCodecInfo? {
        val all = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { info ->
            !info.isEncoder && info.supportedTypes.any { it.equals(MIME, ignoreCase = true) }
        }
        val hardware = all.filter { info ->
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) info.isHardwareAccelerated
            else !info.name.startsWith("OMX.google.") && !info.name.startsWith("c2.android.")
        }
        return hardware.firstOrNull() ?: all.firstOrNull()
    }

    /**
     * level 0: Android 11 low-latency key + MediaTek's vdec-lowlatency + realtime priority
     * level 1: vdec-lowlatency + realtime priority
     * level 2: realtime priority only
     * The A31's decoder is MediaTek, which is why vdec-lowlatency is here; Moonlight's
     * MediaCodecHelper uses the same key for MediaTek chips.
     */
    private fun applyLowLatency(format: MediaFormat, level: Int) {
        if (level == 0 && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        }
        if (level <= 1) format.setInteger("vdec-lowlatency", 1)
        format.setInteger(MediaFormat.KEY_PRIORITY, 0)
    }

    private fun supportsLowLatencyFeature(info: MediaCodecInfo): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
            info.getCapabilitiesForType(MIME).isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)

    private fun describeLevel(info: MediaCodecInfo, level: Int): String {
        val official = if (supportsLowLatencyFeature(info)) "yes" else "no"
        return "low-latency level $level (official support: $official)"
    }

    // ---------------------------------------------------------------- output side

    private fun outputLoop(codec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        try {
            while (running.get()) {
                val index = codec.dequeueOutputBuffer(info, OUTPUT_TIMEOUT_US)
                when {
                    index >= 0 -> {
                        val decodeUs = nowUs() - info.presentationTimeUs
                        decodeUsTotal.addAndGet(decodeUs)
                        decodeUsMax.accumulateAndGet(decodeUs) { a, b -> maxOf(a, b) }
                        framesOut.incrementAndGet()
                        codec.releaseOutputBuffer(index, true) // render now, no vsync wait
                    }
                    index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        val f = codec.outputFormat
                        val w = videoDimension(f, "crop-right", "crop-left", MediaFormat.KEY_WIDTH)
                        val h = videoDimension(f, "crop-bottom", "crop-top", MediaFormat.KEY_HEIGHT)
                        listener.onVideoSize(w, h)
                    }
                }
            }
        } catch (e: IllegalStateException) {
            // Decoder released during shutdown.
        }
    }

    private fun videoDimension(f: MediaFormat, hiKey: String, loKey: String, plainKey: String): Int =
        if (f.containsKey(hiKey) && f.containsKey(loKey)) f.getInteger(hiKey) - f.getInteger(loKey) + 1
        else f.getInteger(plainKey)

    private fun publishStats() {
        val inN = framesIn.getAndSet(0)
        val outN = framesOut.getAndSet(0)
        val mbps = bytesIn.getAndSet(0) * 8 / 1_000_000.0
        val decTotal = decodeUsTotal.getAndSet(0)
        val decMax = decodeUsMax.getAndSet(0)
        val avgDecode = if (outN > 0) decTotal / outN / 1000.0 else 0.0
        val rtt = if (rttMs >= 0) "%.1f ms".format(rttMs) else "—"
        listener.onStats(
            "recv %d fps · shown %d fps · %.1f Mbit/s\ndecode avg %.1f ms, max %.1f ms · network RTT %s\n%s · %s".format(
                inN, outN, mbps, avgDecode, decMax / 1000.0, rtt, decoderName, lowLatencyMode
            )
        )
    }

    private fun releaseDecoder() {
        val codec = decoder ?: return
        decoder = null
        try { codec.stop() } catch (_: Exception) {}
        try { codec.release() } catch (_: Exception) {}
    }

    companion object {
        private const val TAG = "RemotePlay"
        private const val MIME = MediaFormat.MIMETYPE_VIDEO_AVC
        private const val CONNECT_TIMEOUT_MS = 5000
        private const val HELLO_TIMEOUT_MS = 10_000
        private const val INPUT_TIMEOUT_US = 10_000L
        private const val OUTPUT_TIMEOUT_US = 10_000L
        private const val MAX_FRAME_BYTES = 16 shl 20
        private const val FLAG_KEYFRAME = 1
        private const val FLAG_PONG = 2
        private const val MSG_PING = 1

        private fun nowUs(): Long = System.nanoTime() / 1000

        fun authHello(token: ByteArray): ByteArray =
            "RPH2".toByteArray(Charsets.US_ASCII) + byteArrayOf(1) + token

        fun pairHello(secret: ByteArray, token: ByteArray, deviceName: String): ByteArray {
            val name = deviceName.toByteArray(Charsets.UTF_8).let { if (it.size > 64) it.copyOf(64) else it }
            return "RPH2".toByteArray(Charsets.US_ASCII) + byteArrayOf(2) + secret + token +
                byteArrayOf(name.size.toByte()) + name
        }

        /**
         * Trusts exactly one certificate: the one whose SHA-256 matches [fingerprintHex].
         * No certificate authorities are involved, so nobody can impersonate the PC
         * even with a "valid" certificate.
         */
        fun pinnedSocketFactory(fingerprintHex: String): SSLSocketFactory {
            val pinned = fingerprintHex.lowercase()
            val trust = object : X509TrustManager {
                override fun checkClientTrusted(chain: Array<X509Certificate>, authType: String) {
                    throw CertificateException("client certificates are not used")
                }

                override fun checkServerTrusted(chain: Array<X509Certificate>, authType: String) {
                    if (chain.isEmpty()) throw CertificateException("no certificate")
                    val actual = bytesToHex(MessageDigest.getInstance("SHA-256").digest(chain[0].encoded))
                    if (!MessageDigest.isEqual(actual.toByteArray(), pinned.toByteArray())) {
                        throw CertificateException("host key mismatch")
                    }
                }

                override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
            }
            return SSLContext.getInstance("TLS").apply { init(null, arrayOf(trust), null) }.socketFactory
        }

        /** Returns (start, endExclusive) of each NAL payload, start codes excluded. */
        fun splitAnnexB(data: ByteArray, length: Int): List<Pair<Int, Int>> {
            val starts = mutableListOf<Int>()
            var i = 0
            while (i + 3 <= length) {
                if (data[i].toInt() == 0 && data[i + 1].toInt() == 0 && data[i + 2].toInt() == 1) {
                    starts += i + 3
                    i += 3
                } else {
                    i++
                }
            }
            return starts.mapIndexed { n, start ->
                var end = if (n + 1 < starts.size) starts[n + 1] - 3 else length
                // a 4-byte start code leaves one extra zero before the next NAL
                if (n + 1 < starts.size && end > start && data[end - 1].toInt() == 0) end--
                start to end
            }
        }

        private fun withStartCode(data: ByteArray, nal: Pair<Int, Int>): ByteBuffer {
            val out = ByteBuffer.allocate(4 + nal.second - nal.first)
            out.put(byteArrayOf(0, 0, 0, 1)).put(data, nal.first, nal.second - nal.first)
            out.flip()
            return out
        }
    }
}
