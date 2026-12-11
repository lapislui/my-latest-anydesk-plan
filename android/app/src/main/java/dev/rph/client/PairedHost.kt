package dev.rph.client

import android.content.Context
import android.net.Uri
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The PC this phone is paired with. The token is what proves this phone to the host. */
data class PairedHost(
    val address: String,
    val fingerprint: String,
    val hostName: String,
    val token: ByteArray,
)

/** What a pairing QR code / link carries. */
data class PairingInvite(
    val address: String,
    val fingerprint: String,
    val secret: ByteArray,
    val hostName: String,
) {
    companion object {
        /** Parses rph://pair?a=IP:port&f=<64 hex>&s=<32 hex>&n=<name>. Returns null if invalid. */
        fun parse(text: String): PairingInvite? {
            val uri = try { Uri.parse(text.trim()) } catch (_: Exception) { return null }
            if (uri.scheme != "rph" || uri.host != "pair") return null
            val address = uri.getQueryParameter("a") ?: return null
            val fp = uri.getQueryParameter("f")?.lowercase() ?: return null
            val secret = uri.getQueryParameter("s")?.let(::hexToBytes) ?: return null
            if (MainActivity.parseAddress(address) == null) return null
            if (fp.length != 64 || hexToBytes(fp) == null || secret.size != 16) return null
            return PairingInvite(address, fp, secret, uri.getQueryParameter("n") ?: "PC")
        }
    }
}

/**
 * Stores the paired host. The token is encrypted with an AES key that lives in the Android
 * Keystore (hardware-backed on most phones), so copying the app's files does not expose it.
 */
object PairingStore {
    private const val PREFS = "rph_pairing"
    private const val KEY_ALIAS = "rph_token_key"

    fun load(context: Context): PairedHost? {
        val p = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val address = p.getString("address", null) ?: return null
        val fp = p.getString("fingerprint", null) ?: return null
        val enc = p.getString("token", null) ?: return null
        val token = try { decrypt(enc) } catch (_: Exception) { return null }
        return PairedHost(address, fp, p.getString("hostName", "PC") ?: "PC", token)
    }

    fun save(context: Context, host: PairedHost) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("address", host.address)
            .putString("fingerprint", host.fingerprint)
            .putString("hostName", host.hostName)
            .putString("token", encrypt(host.token))
            .apply()
    }

    fun updateAddress(context: Context, address: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString("address", address).apply()
    }

    fun clear(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().clear().apply()
    }

    fun newToken(): ByteArray = ByteArray(32).also { SecureRandom().nextBytes(it) }

    private fun key(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (ks.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        gen.init(
            KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build()
        )
        return gen.generateKey()
    }

    private fun encrypt(plain: ByteArray): String {
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.ENCRYPT_MODE, key())
        return Base64.encodeToString(c.iv + c.doFinal(plain), Base64.NO_WRAP)
    }

    private fun decrypt(stored: String): ByteArray {
        val all = Base64.decode(stored, Base64.NO_WRAP)
        val c = Cipher.getInstance("AES/GCM/NoPadding")
        c.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, all, 0, 12))
        return c.doFinal(all, 12, all.size - 12)
    }
}

fun hexToBytes(hex: String): ByteArray? {
    if (hex.length % 2 != 0) return null
    val out = ByteArray(hex.length / 2)
    for (i in out.indices) {
        val hi = Character.digit(hex[i * 2], 16)
        val lo = Character.digit(hex[i * 2 + 1], 16)
        if (hi < 0 || lo < 0) return null
        out[i] = ((hi shl 4) or lo).toByte()
    }
    return out
}

fun bytesToHex(bytes: ByteArray): String = bytes.joinToString("") { "%02x".format(it) }
