package dev.localweb.server;

/** Host-side profile contract (no Android SDK needed). */
public final class PerformanceProfileSmoke {
    public static void main(String[] args) {
        check(PerformanceProfile.parse(null) == PerformanceProfile.BALANCED, "missing");
        check(PerformanceProfile.parse("invalid") == PerformanceProfile.BALANCED, "invalid");
        check(PerformanceProfile.BALANCED.phpWorkers == 4, "default PHP worker count");
        check(PerformanceProfile.BALANCED.rustThreads == 2, "default Rust thread count");
        for (PerformanceProfile p : PerformanceProfile.values()) {
            check(PerformanceProfile.parse(p.key) == p, "round-trip");
            check(p.phpWorkers >= 1 && p.phpWorkers <= 6, "safe worker count");
            check(p.rustThreads >= 1 && p.rustThreads <= 8, "safe thread count");
            check(p.opcacheMegabytes >= 64 && p.opcacheMegabytes <= 128, "bounded opcode cache");
            check(p.description().contains("Rust " + p.rustThreads), "description");
        }
        System.out.println("Android performance profile smoke passed");
    }
    private static void check(boolean value, String message) {
        if (!value) throw new AssertionError(message);
    }
}
