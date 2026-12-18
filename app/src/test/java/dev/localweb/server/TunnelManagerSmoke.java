package dev.localweb.server;

/** Standalone state/log classification smoke test; no live tunnel or credentials. */
public final class TunnelManagerSmoke {
    public static void main(String[] args) {
        require(TunnelManager.failureReason("ERR Unable to reach the origin service: dial tcp 127.0.0.1:8080: connect: connection refused").contains("ulaşamadı"), "origin refusal");
        require(TunnelManager.failureReason("ERR Unable to reach the origin service: context deadline exceeded").contains("zaman aşımı"), "origin timeout");
        require(TunnelManager.failureReason("ERR invalid tunnel token SECRET").contains("anahtarını kabul etmedi"), "token rejected");
        require(!TunnelManager.failureReason("ERR invalid tunnel token SECRET").contains("SECRET"), "secret leaked");
        require(TunnelManager.failureReason("INF harmless message") == null, "unclassified log");
        TunnelManager.wanted = true;
        TunnelManager.active = true;
        TunnelManager.connected = TunnelManager.connectorReady = TunnelManager.originReady = true;
        TunnelManager.serverUnavailable();
        require(TunnelManager.wanted && TunnelManager.active, "recoverable outage cleared explicit tunnel intent");
        require(!TunnelManager.connected && !TunnelManager.connectorReady && !TunnelManager.originReady, "outage left stale health");
        TunnelManager.stop();
        require(!TunnelManager.wanted, "explicit stop left reconnect intent");
        System.out.println("TunnelManager smoke passed.");
    }

    private static void require(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }
}
