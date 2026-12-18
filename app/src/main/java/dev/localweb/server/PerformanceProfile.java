package dev.localweb.server;

/** Conservative fixed profiles. The selected profile is snapshotted at server start. */
enum PerformanceProfile {
    ECO("eco", "Pil tasarrufu", 2, 2, 64),
    BALANCED("balanced", "Dengeli", 2, 4, 128),
    PERFORMANCE("performance", "Performans", 4, 6, 128);

    final String key, label;
    final int rustThreads, phpWorkers, opcacheMegabytes;

    PerformanceProfile(String key, String label, int rustThreads, int phpWorkers, int opcacheMegabytes) {
        this.key = key;
        this.label = label;
        this.rustThreads = rustThreads;
        this.phpWorkers = phpWorkers;
        this.opcacheMegabytes = opcacheMegabytes;
    }

    static PerformanceProfile parse(String value) {
        for (PerformanceProfile profile : values()) {
            if (profile.key.equals(value)) return profile;
        }
        return BALANCED;
    }

    String description() {
        return label + " · Rust " + rustThreads + " · PHP " + phpWorkers;
    }
}
