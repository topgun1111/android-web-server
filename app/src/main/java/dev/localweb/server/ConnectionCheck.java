package dev.localweb.server;

import android.content.Context;
import android.os.SystemClock;
import java.io.InputStream;
import java.io.IOException;
import java.net.HttpURLConnection;
import java.net.InetSocketAddress;
import java.net.Proxy;
import java.net.Socket;
import java.net.URL;

final class ConnectionCheck {
    private static final String HOST = "127.0.0.1";
    private static final int TIMEOUT = 4000;
    private static final int MAX_BODY = 1024 * 1024;

    private ConnectionCheck() {}

    static void run(Context context) {
        int port = WebService.port;
        if (!WebService.active || port == 0) {
            Diagnostics.add("Bağlantı testi: sunucu henüz bir port dinlemiyor");
            return;
        }
        long start = SystemClock.elapsedRealtime();
        try (Socket socket = new Socket(Proxy.NO_PROXY)) {
            socket.connect(new InetSocketAddress(HOST, port), TIMEOUT);
            Diagnostics.add("Bağlantı testi TCP " + HOST + ":" + port + " · " + elapsed(start) + " ms");
        } catch (IOException error) {
            Diagnostics.add("Bağlantı testi TCP başarısız · " + elapsed(start) + " ms · " + error.getClass().getSimpleName());
            return;
        }
        get(port, "/_android_server_check", "Yerel HTTP");
        String path = new java.io.File(RuntimeFiles.site(context), "portal.php").isFile() ? "/portal.php" : "/";
        get(port, path, "Site " + path);
    }

    private static void get(int port, String path, String label) {
        HttpURLConnection connection = null;
        long start = SystemClock.elapsedRealtime();
        try {
            connection = (HttpURLConnection) new URL("http", HOST, port, path).openConnection(Proxy.NO_PROXY);
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(TIMEOUT);
            connection.setReadTimeout(TIMEOUT);
            connection.setUseCaches(false);
            connection.setRequestProperty("Connection", "close");
            int status = connection.getResponseCode();
            String owner = "1".equals(connection.getHeaderField("X-Android-Web-Server"))
                    ? "uygulama sunucusu" : "sunucu kimliği doğrulanamadı";
            Diagnostics.add("Bağlantı testi " + label + " HTTP " + status + " · başlık "
                    + elapsed(start) + " ms · " + owner);
            if (status >= 300) return;
            int size = 0;
            try (InputStream body = connection.getInputStream()) {
                byte[] buffer = new byte[8192];
                int count;
                while (size < MAX_BODY && (count = body.read(buffer, 0, Math.min(buffer.length, MAX_BODY - size))) != -1) {
                    size += count;
                    if (elapsed(start) > TIMEOUT * 2L) throw new java.net.SocketTimeoutException();
                }
            }
            Diagnostics.add("Bağlantı testi " + label + " gövde " + size + " bayt · "
                    + elapsed(start) + " ms" + (size == MAX_BODY ? " · ölçüm sınırı" : ""));
        } catch (IOException error) {
            Diagnostics.add("Bağlantı testi " + label + " başarısız · " + elapsed(start)
                    + " ms · " + error.getClass().getSimpleName());
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    // User-triggered, credential-free probe. Never follow an Access/login redirect.
    static void publicCheck(Context context) {
        String address = TunnelManager.address(context);
        if (address.isEmpty()) {
            Diagnostics.add("HTTPS testi: adres tanımlanmamış");
            return;
        }
        HttpURLConnection connection = null;
        long start = SystemClock.elapsedRealtime();
        try {
            java.net.URI base = new java.net.URI(address);
            if (!"https".equalsIgnoreCase(base.getScheme()) || base.getHost() == null
                    || base.getUserInfo() != null || base.getPort() != -1) {
                Diagnostics.add("HTTPS testi: geçersiz adres");
                return;
            }
            connection = (HttpURLConnection) base.resolve("/_android_server_check").toURL().openConnection();
            connection.setInstanceFollowRedirects(false);
            connection.setConnectTimeout(TIMEOUT);
            connection.setReadTimeout(TIMEOUT);
            connection.setUseCaches(false);
            connection.setRequestMethod("GET");
            connection.setRequestProperty("Cache-Control", "no-cache");
            connection.setRequestProperty("Connection", "close");
            int code = connection.getResponseCode();
            String result = code >= 200 && code < 300 && "1".equals(connection.getHeaderField("X-Android-Web-Server"))
                    ? "uygulama sunucusu erişilebilir (PHP ayrıca test edilmeli)"
                    : code >= 300 && code < 400 || code == 401 || code == 403
                    ? "erişim koruması veya yönlendirme; sunucu doğrulanamadı"
                    : code >= 500 ? "ağ geçidi/sunucu hatası" : "sunucu kimliği doğrulanamadı";
            Diagnostics.add("HTTPS testi HTTP " + code + " · " + result + " · " + elapsed(start) + " ms");
        } catch (Exception error) {
            Diagnostics.add("HTTPS testi başarısız · " + error.getClass().getSimpleName());
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private static long elapsed(long start) {
        return SystemClock.elapsedRealtime() - start;
    }
}
