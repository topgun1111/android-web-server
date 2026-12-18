package dev.localweb.server;

import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

/** Dependency-free host JDK tests; run without Android or Gradle. No real credentials. */
public final class SettingsCipherSmoke {
    private interface Attempt { void run() throws Exception; }
    private static void check(boolean value, String label) {
        if (!value) throw new AssertionError(label);
    }
    private static void reject(Attempt attempt, String label) throws Exception {
        try { attempt.run(); } catch (Exception expected) { return; }
        throw new AssertionError("Accepted: " + label);
    }

    public static void main(String[] args) throws Exception {
        char[] password = "test-only-strong-password-ı".toCharArray();
        byte[] payload = ("{\"schema\":1,\"platform\":\"android\",\"settings\":{" +
                "\"ftp\":{\"password\":\"fixture-password-not-a-secret\"}," +
                "\"tunnel\":{\"token\":\"fixture-token-not-a-secret\"}}}").getBytes(StandardCharsets.UTF_8);
        byte[] one = SettingsCipher.encrypt(payload, password);
        byte[] two = SettingsCipher.encrypt(payload, password);
        check(Arrays.equals(payload, SettingsCipher.decrypt(one, password)), "complete round trip");
        check(Arrays.equals(payload, SettingsCipher.decrypt(two, password)), "second round trip");
        check(!Arrays.equals(one, two), "must use random salt and nonce");
        check(!new String(one, StandardCharsets.ISO_8859_1).contains("fixture-password-not-a-secret"), "password leaked");
        check(!new String(one, StandardCharsets.ISO_8859_1).contains("fixture-token-not-a-secret"), "token leaked");
        reject(() -> SettingsCipher.decrypt(one, "wrong-password-123456".toCharArray()), "wrong password");
        byte[] corrupted = one.clone();
        corrupted[corrupted.length - 1] ^= 1;
        reject(() -> SettingsCipher.decrypt(corrupted, password), "tampered authentication tag");
        byte[] saltTamper = one.clone();
        saltTamper[12] ^= 1;
        reject(() -> SettingsCipher.decrypt(saltTamper, password), "tampered authenticated salt");
        byte[] nonceTamper = one.clone();
        nonceTamper[SettingsCipher.HEADER - 1] ^= 1;
        reject(() -> SettingsCipher.decrypt(nonceTamper, password), "tampered authenticated nonce");
        byte[] badMagic = one.clone();
        badMagic[0] ^= 1;
        reject(() -> SettingsCipher.decrypt(badMagic, password), "wrong version");
        byte[] badWorkFactor = one.clone();
        ByteBuffer.wrap(badWorkFactor).putInt(8, Integer.MAX_VALUE);
        reject(() -> SettingsCipher.decrypt(badWorkFactor, password), "unbounded iterations");
        reject(() -> SettingsCipher.decrypt(Arrays.copyOf(one, one.length - 1), password), "truncated ciphertext");
        reject(() -> SettingsCipher.decrypt(new byte[SettingsCipher.MAX_FILE + 1], password), "oversized file");
        reject(() -> SettingsCipher.decrypt(payload, password), "plaintext file");
        reject(() -> SettingsCipher.encrypt(new byte[SettingsCipher.MAX_PLAIN + 1], password), "oversized plaintext");
        reject(() -> SettingsCipher.encrypt(new byte[0], password), "empty plaintext");
        reject(() -> SettingsCipher.encrypt(payload, "short".toCharArray()), "short password");
        reject(() -> SettingsCipher.encrypt(payload, "                 ".toCharArray()), "whitespace-only password");
        reject(() -> SettingsCipher.encrypt(payload, new char[SettingsCipher.MAX_PASSWORD + 1]), "oversized password");

        // Pure validation methods preserve exact stored values while rejecting unsafe or malformed values.
        check(PortableSettingsRules.host("ftp.example.test").equals("ftp.example.test"), "FTP host");
        check(PortableSettingsRules.secret("a b ! İ", 4096, "FTP").equals("a b ! İ"), "exact FTP password");
        check(PortableSettingsRules.tunnel("https://Example.test/").equals("https://Example.test/"), "exact tunnel URL");
        check(PortableSettingsRules.siteName("İç klasör 1").equals("İç klasör 1"), "Unicode office site name");
        check(PortableSettingsRules.repository("").isEmpty(), "no saved GitHub repository");
        reject(() -> PortableSettingsRules.host("http://example.test"), "FTP host not a URL");
        reject(() -> PortableSettingsRules.integer(0, 1, 65535, "port"), "port out of range");
        reject(() -> PortableSettingsRules.tunnel("http://example.test"), "non-HTTPS tunnel");
        reject(() -> PortableSettingsRules.siteName("../other"), "site traversal");
        reject(() -> PortableSettingsRules.external("relative/path"), "relative path");
        Arrays.fill(password, '\0');
        System.out.println("Android encrypted settings smoke passed.");
    }
}
