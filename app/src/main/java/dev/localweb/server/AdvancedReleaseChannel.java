package dev.localweb.server;

/** Shared identity of this installation and its exclusively Advanced update channel. */
final class AdvancedReleaseChannel {
    static final String PACKAGE_ID = "dev.localweb.server.rust.advanced";
    static final String APK = "rust-web-server-advanced.apk";
    private static final String TAG_PREFIX = "rust-advanced-v";

    private AdvancedReleaseChannel() {}

    static boolean accepts(String tag) {
        return tag != null && tag.matches("rust-advanced-v[0-9]+\\.[0-9]+\\.[0-9]+");
    }

    static String versionLabel(String tag) {
        if (!accepts(tag)) throw new IllegalArgumentException("Not an Advanced release tag");
        return tag.substring(TAG_PREFIX.length() - 1);
    }

    /** The API lists releases chronologically, not by numeric version. */
    static int compareTags(String left, String right) {
        if (!accepts(left) || !accepts(right))
            throw new IllegalArgumentException("Not an Advanced release tag");
        String[] a = left.substring(TAG_PREFIX.length()).split("\\.");
        String[] b = right.substring(TAG_PREFIX.length()).split("\\.");
        for (int i = 0; i < 3; i++) {
            int comparison = new java.math.BigInteger(a[i]).compareTo(new java.math.BigInteger(b[i]));
            if (comparison != 0) return comparison;
        }
        return 0;
    }
}
