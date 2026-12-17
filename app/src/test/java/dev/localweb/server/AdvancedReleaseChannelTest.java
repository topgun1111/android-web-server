package dev.localweb.server;

/**
 * Standalone deterministic test; no Android runtime or test dependency needed.
 * Compile this source and AdvancedReleaseChannel.java, then run this main class.
 */
public final class AdvancedReleaseChannelTest {
    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    public static void main(String[] args) {
        String[] valid = {"rust-advanced-v0.0.1", "rust-advanced-v1.2.3", "rust-advanced-v1.2.100"};
        String[] invalid = {null, "", "rust-v1.2.3", "rust-advanced-v1.2",
                "rust-advanced-v1.2.3-preview", "rust-advanced-v1.2.3\n",
                "rust-advanced-v1.2.3/", "rust-advanced-v1.2.-3"};
        for (String tag : valid) require(AdvancedReleaseChannel.accepts(tag), "Rejected: " + tag);
        for (String tag : invalid) require(!AdvancedReleaseChannel.accepts(tag), "Accepted: " + tag);
        require(AdvancedReleaseChannel.compareTags("rust-advanced-v1.10.0", "rust-advanced-v1.2.9") > 0,
                "Wrong numeric minor ordering");
        require(AdvancedReleaseChannel.compareTags("rust-advanced-v1.2.100", "rust-advanced-v1.2.3") > 0,
                "Wrong numeric patch ordering");
        require(AdvancedReleaseChannel.compareTags("rust-advanced-v1.2.3", "rust-advanced-v2.0.0") < 0,
                "Wrong numeric major ordering");
        require(AdvancedReleaseChannel.compareTags("rust-advanced-v1.2.3", "rust-advanced-v1.2.3") == 0,
                "Wrong equality");
        require(AdvancedReleaseChannel.versionLabel("rust-advanced-v1.2.3").equals("v1.2.3"),
                "Wrong release label");
        require(AdvancedReleaseChannel.PACKAGE_ID.equals("dev.localweb.server.rust.advanced"),
                "Wrong package ID");
        require(AdvancedReleaseChannel.APK.equals("rust-web-server-advanced.apk"), "Wrong APK asset");
        boolean rejected = false;
        try { AdvancedReleaseChannel.compareTags("rust-v2.0.0", "rust-advanced-v1.0.0"); }
        catch (IllegalArgumentException expected) { rejected = true; }
        require(rejected, "Cross-channel comparison accepted");
        System.out.println("Advanced release channel tests passed.");
    }
}
