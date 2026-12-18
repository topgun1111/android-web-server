package dev.localweb.server;

import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.SecureRandom;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.SecretKeyFactory;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.PBEKeySpec;
import javax.crypto.spec.SecretKeySpec;

/** Portable v1 binary envelope. All settings are encrypted; the header is authenticated. */
final class SettingsCipher {
    static final int MAX_PLAIN = 64 * 1024;
    static final int ITERATIONS = 600_000;
    private static final byte[] MAGIC = "RWSSET01".getBytes(StandardCharsets.US_ASCII);
    private static final int SALT = 16, NONCE = 12, TAG = 16;
    static final int HEADER = MAGIC.length + 4 + SALT + NONCE;
    static final int MAX_FILE = HEADER + MAX_PLAIN + TAG;
    static final int MIN_PASSWORD = 12, MAX_PASSWORD = 1024;
    private static final SecureRandom RANDOM = new SecureRandom();

    private SettingsCipher() {}

    static boolean validPassword(char[] password) {
        if (password == null || password.length < MIN_PASSWORD || password.length > MAX_PASSWORD) return false;
        for (char ch : password)
            if (!Character.isWhitespace(ch) && !Character.isSpaceChar(ch) && !Character.isISOControl(ch)) return true;
        return false;
    }

    private static void checkPassword(char[] password) throws IOException {
        if (!validPassword(password)) throw new IOException("Yedek parolası 12-1024 karakter olmalı ve yalnız boşluk içeremez.");
    }

    private static Cipher cipher(int mode, char[] password, byte[] salt, byte[] nonce, byte[] header)
            throws GeneralSecurityException {
        PBEKeySpec spec = new PBEKeySpec(password, salt, ITERATIONS, 256);
        byte[] key = null;
        try {
            key = SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256").generateSecret(spec).getEncoded();
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(mode, new SecretKeySpec(key, "AES"), new GCMParameterSpec(TAG * 8, nonce));
            cipher.updateAAD(header);
            return cipher;
        } finally {
            spec.clearPassword();
            if (key != null) Arrays.fill(key, (byte) 0);
        }
    }

    static byte[] encrypt(byte[] plain, char[] password) throws Exception {
        checkPassword(password);
        if (plain.length == 0 || plain.length > MAX_PLAIN) throw new IOException("Ayar dosyası çok büyük veya boş.");
        byte[] salt = new byte[SALT], nonce = new byte[NONCE];
        RANDOM.nextBytes(salt);
        RANDOM.nextBytes(nonce);
        byte[] header = ByteBuffer.allocate(HEADER).put(MAGIC).putInt(ITERATIONS).put(salt).put(nonce).array();
        byte[] encrypted = cipher(Cipher.ENCRYPT_MODE, password, salt, nonce, header).doFinal(plain);
        return ByteBuffer.allocate(header.length + encrypted.length).put(header).put(encrypted).array();
    }

    static byte[] decrypt(byte[] file, char[] password) throws Exception {
        checkPassword(password);
        if (file.length <= HEADER + TAG || file.length > MAX_FILE) throw new IOException("Ayar dosyası boyutu geçersiz.");
        ByteBuffer buffer = ByteBuffer.wrap(file);
        byte[] magic = new byte[MAGIC.length]; buffer.get(magic);
        // Reject unknown versions and work factors before the costly derivation.
        if (!Arrays.equals(magic, MAGIC) || buffer.getInt() != ITERATIONS)
            throw new IOException("Desteklenmeyen şifreli Android ayar dosyası.");
        byte[] salt = new byte[SALT], nonce = new byte[NONCE];
        buffer.get(salt); buffer.get(nonce);
        return cipher(Cipher.DECRYPT_MODE, password, salt, nonce, Arrays.copyOf(file, HEADER))
                .doFinal(file, HEADER, file.length - HEADER);
    }
}
