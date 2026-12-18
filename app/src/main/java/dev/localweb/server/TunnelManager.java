package dev.localweb.server;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.system.Os;
import android.system.OsConstants;
import java.io.*;
import java.net.*;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicReference;
import java.util.concurrent.TimeUnit;

/** Supervised, explicitly started named tunnel. Never logs credentials. */
final class TunnelManager {
    static volatile boolean active, wanted, connected;
    static volatile String status = "İnternet erişimi kapalı";
    static volatile int retries;
    private static Process process;
    private static int group;
    private static final java.util.concurrent.ExecutorService WORK = java.util.concurrent.Executors.newSingleThreadExecutor();
    static SharedPreferences settings(Context c) { return c.getSharedPreferences("tunnel", Context.MODE_PRIVATE); }
    static String address(Context c) { return settings(c).getString("address", ""); }
    static boolean configured(Context c) { return !address(c).isEmpty() && !settings(c).getString("token", "").isEmpty(); }
    static synchronized String save(Context c, String address, String token, boolean reconnect) {
        if (active) return "Ayarları değiştirmek için önce tüneli kapatın.";
        try {
            URI uri = new URI(address);
            if (!"https".equalsIgnoreCase(uri.getScheme()) || uri.getHost() == null ||
                    uri.getUserInfo() != null || uri.getPort() != -1 || uri.getQuery() != null ||
                    uri.getFragment() != null || !(uri.getPath().isEmpty() || uri.getPath().equals("/")))
                return "HTTPS adresi yalnızca alan adını içermeli. Örnek: https://ufukvatan.com.tr";
        } catch (java.net.URISyntaxException invalid) {
            return "HTTPS adresi okunamadı. Adresteki boşlukları kontrol edin.";
        }

        try {
            token = parseToken(token.isEmpty() ? settings(c).getString("token", "") : token);
        } catch (IllegalArgumentException invalid) {
            return invalid.getMessage();
        }
        return settings(c).edit().putString("address", address).putString("token", token)
                .putBoolean("reconnect", reconnect).commit() ? null : "Tünel ayarları telefona kaydedilemedi.";
    }

    static String parseToken(String value) {
        String token = value.replaceAll("[\\p{Cf}\\u00AD]", "")
                .replace('\u00A0', ' ').replace('\u202F', ' ')
                .replace('\u201C', '"').replace('\u201D', '"')
                .replace('\u2018', '\'').replace('\u2019', '\'').trim();
        if (token.isEmpty()) throw new IllegalArgumentException("Cloudflare tünel anahtarı boş.");
        if (token.indexOf('*') >= 0 || token.indexOf('•') >= 0 || token.indexOf('…') >= 0)
            throw new IllegalArgumentException("Maskeli değer kopyalandı. Tunnel token satırındaki kopyala simgesini kullanın.");
        java.util.regex.Matcher command = java.util.regex.Pattern.compile(
                "(?i)(?:^|\\s)(?:--token(?:\\s+|\\s*=\\s*)|service\\s+install\\s+)")
                .matcher(token);
        if (command.find()) token = token.substring(command.end()).trim();
        if (token.length() >= 2 && ((token.startsWith("\"") && token.endsWith("\""))
                || (token.startsWith("'") && token.endsWith("'")) || (token.startsWith("\u0060") && token.endsWith("\u0060"))))
            token = token.substring(1, token.length() - 1);
        token = token.replaceAll("[\\r\\n\\t ]+", "");
        if (token.matches("(?i)[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}"))
            throw new IllegalArgumentException("Tunnel ID kopyalandı. Alt bölümdeki Tunnel token değerini kopyalayın.");
        if (!token.matches("[A-Za-z0-9_+/=-]{20,8192}"))
            throw new IllegalArgumentException("Panodaki metin tünel anahtarı biçiminde değil. Token veya bağlantı komutunu yeniden kopyalayın.");
        return token;
    }

    static synchronized void start(Context context) {
        Context c = context.getApplicationContext();
        if (active) return;
        if (!WebService.ready) { status = "Önce yerel sunucuyu başlatın"; return; }
        if (WebService.port != WebService.tunnelPort) { status = "Tünel için yerel port " + WebService.tunnelPort + " gerekli (Stable çalışıyorsa durdurun)"; return; }
        if (!configured(c)) { status = "Önce tünel ayarlarını kaydedin"; return; }
        wanted = true;
        active = true;
        retries = 0;
        status = "Tünel başlatılıyor…";
        WORK.execute(() -> supervise(c));
    }
    static synchronized void stop() {
        wanted = false;
        connected = false;
        status = active ? "Tünel durduruluyor…" : "İnternet erişimi kapalı";
        killGroup();
    }
    private static synchronized void killGroup() {
        if (group > 1) {
            try { Os.kill(-group, OsConstants.SIGKILL); } catch (android.system.ErrnoException ignored) {}
            group = 0;
        }
    }
    private static boolean shouldRun() { return wanted && WebService.ready && WebService.port == WebService.tunnelPort; }
    private static void supervise(Context c) {
        try {
            while (shouldRun()) {
                try {
                    TunnelCheck.run(c); // Install/update the bundled executable and test it offline.
                    if (!shouldRun()) break;
                    runOnce(c);
                } catch (Exception e) {
                    if (shouldRun()) {
                        status = "No active DNS".equals(e.getMessage()) ? "Telefonda etkin bir DNS sunucusu bulunamadı."
                                : "Tünel başlatılamadı (" + e.getClass().getSimpleName() + ").";
                        Diagnostics.add(status);
                    }
                } finally {
                    synchronized (TunnelManager.class) {
                        killGroup();
                        if (process != null && process.isAlive()) process.destroyForcibly();
                        process = null;
                    }
                    connected = false;
                }
                if (!shouldRun() || !settings(c).getBoolean("reconnect", true)) break;
                retries++;
                status = "Yeniden bağlanılıyor (" + retries + ")… " + status;
                Diagnostics.add(status);
                long delay = Math.min(30, 1L << Math.min(5, retries));
                for (int i = 0; i < delay * 4 && shouldRun(); i++) Thread.sleep(250);
            }
        } catch (InterruptedException e) { Thread.currentThread().interrupt(); }
        finally {
            synchronized (TunnelManager.class) {
                killGroup();
                if (process != null && process.isAlive()) process.destroyForcibly();
                process = null;
                boolean stopped = !wanted || !WebService.ready;
                wanted = false;
                connected = false;
                active = false;
                if (stopped) status = "İnternet erişimi kapalı";
            }
        }
    }
    private static void runOnce(Context c) throws Exception {
        File root = RuntimeFiles.runtime(c);
        String libs = c.getApplicationInfo().nativeLibraryDir;
        int metrics;
        try (ServerSocket probe = new ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))) { metrics = probe.getLocalPort(); }
        // Docker's original resolver may point to a container-only DNS server.
        File resolv = new File(c.getNoBackupFilesDir(), "tunnel-resolv.conf");
        ConnectivityManager cm = c.getSystemService(ConnectivityManager.class);
        LinkProperties lp = cm.getLinkProperties(cm.getActiveNetwork());
        if (lp == null || lp.getDnsServers().isEmpty()) throw new IOException("No active DNS");
        try (PrintWriter out = new PrintWriter(resolv)) {
            for (InetAddress dns : lp.getDnsServers()) out.println("nameserver " + dns.getHostAddress());
            if (out.checkError()) throw new IOException("DNS file write failed");
        }
        List<String> command = new ArrayList<>(Arrays.asList("/system/bin/toybox", "setsid", "/system/bin/sh", "-c",
                "printf 'AWS_TUNNEL_GROUP=%s\\n' \"$$\"; exec \"$@\"", "aws-tunnel",
                libs + "/libproot.so", "-0", "--kill-on-exit", "-r", root.getPath(), "-w", "/",
                "-b", "/dev", "-b", "/proc", "-b", resolv.getPath() + ":/etc/resolv.conf",
                "/cloudflared", "tunnel", "--no-autoupdate", "--protocol", "auto",
                "--metrics", "127.0.0.1:" + metrics, "run"));
        ProcessBuilder builder = new ProcessBuilder(command).redirectErrorStream(true);
        builder.environment().put("PROOT_LOADER", libs + "/libproot-loader.so");
        builder.environment().put("PROOT_TMP_DIR", c.getCacheDir().getPath());
        builder.environment().put("PROOT_NO_SECCOMP", "1");
        builder.environment().put("TUNNEL_TOKEN", settings(c).getString("token", ""));
        builder.environment().put("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt");
        final Process launched;
        synchronized (TunnelManager.class) {
            if (!shouldRun()) return;
            launched = process = builder.start();
        }
        AtomicReference<String> failure = new AtomicReference<>();
        Thread output = new Thread(() -> {
            try (BufferedReader lines = new BufferedReader(new InputStreamReader(launched.getInputStream()))) {
                String line;
                while ((line = lines.readLine()) != null) {
                    if (line.matches("AWS_TUNNEL_GROUP=[0-9]+")) {
                        synchronized (TunnelManager.class) {
                            if (process != launched) continue;
                            group = Integer.parseInt(line.substring("AWS_TUNNEL_GROUP=".length()));
                            if (!shouldRun()) killGroup();
                        }
                    } else if (line.contains("Registered tunnel connection")) {
                        failure.set(null);
                        Diagnostics.add("Cloudflare bağlantısı kaydedildi");
                    } else {
                        String reason = failureReason(line);
                        if (reason != null && !reason.equals(failure.getAndSet(reason))) Diagnostics.add(reason);
                    }
                    // Do not persist raw cloudflared output: it may contain sensitive details.
                }
            } catch (IOException ignored) {}
        }, "tunnel-output");
        output.setDaemon(true);
        output.start();
        long offlineSince = android.os.SystemClock.elapsedRealtime();
        while (shouldRun() && launched.isAlive()) {
            boolean online = ready(metrics);
            if (online) offlineSince = android.os.SystemClock.elapsedRealtime();
            if (connected != online) Diagnostics.add(online ? "Tünel hazır" : "Tünel bağlantısı kesildi");
            connected = online;
            status = online ? "Tünel bağlı" : failure.get() != null ? failure.get() : "Cloudflare bağlantısı bekleniyor…";
            if (!online && android.os.SystemClock.elapsedRealtime() - offlineSince > 90000) {
                status = failure.get() != null ? failure.get() : "Tünel bağlantısı zaman aşımı";
                break;
            }
            Thread.sleep(1500);
        }
        if (shouldRun() && !launched.isAlive()) {
            output.join(500);
            String detail = failure.get();
            status = (detail == null ? "Tünel işlemi kapandı" : detail) + " (kod " + launched.exitValue() + ")";
            Diagnostics.add(status);
        }
    }
    private static String failureReason(String line) {
        String lower = line.toLowerCase(Locale.ROOT);
        if (lower.contains("invalid tunnel token") || lower.contains("token is not valid")
                || lower.contains("invalid token") || lower.contains("failed to parse token")
                || lower.contains("tunnel credentials") || lower.contains("unauthorized"))
            return "Cloudflare tünel anahtarını kabul etmedi.";
        if (lower.contains("no such host") || lower.contains("could not resolve")
                || lower.contains("lookup ") && (lower.contains("failed") || lower.contains("timeout")))
            return "Telefon Cloudflare adresini DNS üzerinden çözemedi.";
        if (lower.contains("x509:") || lower.contains("certificate signed") || lower.contains("tls handshake"))
            return "Cloudflare ile güvenli TLS bağlantısı kurulamadı.";
        if (lower.contains("7844") && (lower.contains("timeout") || lower.contains("failed")
                || lower.contains("refused") || lower.contains("unreachable")))
            return "Cloudflare’in 7844 bağlantı noktasına ulaşılamadı.";
        if (lower.startsWith("proot error") || lower.startsWith("proot fatal"))
            return "Android, Cloudflare istemcisini çalıştıramadı (PRoot).";
        return null;
    }

    private static boolean ready(int port) {
        HttpURLConnection request = null;
        try {
            request = (HttpURLConnection) new URL("http://127.0.0.1:" + port + "/ready").openConnection(java.net.Proxy.NO_PROXY);
            request.setConnectTimeout(1000);
            request.setReadTimeout(1000);
            request.setInstanceFollowRedirects(false);
            return request.getResponseCode() == 200;
        } catch (IOException ignored) { return false; }
        finally { if (request != null) request.disconnect(); }
    }
}
