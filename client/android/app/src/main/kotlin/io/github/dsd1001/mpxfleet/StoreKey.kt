package io.github.dsd1001.mpxfleet

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * What the core encrypts the subscription with. The file is worth nothing
 * without a key in the Android Keystore, which never leaves this phone.
 */
object StoreKey {
    private const val ALIAS = "core"
    private const val CIPHER = "AES/GCM/NoPadding"

    fun get(context: Context): String {
        val file = File(context.filesDir, "core.key")
        val kept = runCatching {
            val data = file.readBytes()
            Cipher.getInstance(CIPHER).run {
                init(Cipher.DECRYPT_MODE, keystoreKey(), GCMParameterSpec(128, data, 0, 12))
                doFinal(data, 12, data.size - 12)
            }
        }.getOrNull()
        val key = kept?.takeIf { it.size == 32 } ?: ByteArray(32).also { fresh ->
            SecureRandom().nextBytes(fresh)
            val cipher = Cipher.getInstance(CIPHER).apply { init(Cipher.ENCRYPT_MODE, keystoreKey()) }
            file.writeBytes(cipher.iv + cipher.doFinal(fresh))
        }
        return key.joinToString("") { "%02x".format(it) }
    }

    private fun keystoreKey(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(
                KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build(),
            )
            generateKey()
        }
    }
}
