package dev.localweb.server;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.os.Build;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.text.SimpleDateFormat;
import java.util.ArrayDeque;
import java.util.Date;
import java.util.Locale;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

final class Diagnostics {
    private static final int MAX_EVENTS = 150;
    private static final int MAX_EVENT_CHARS = 320;
    // A 320-character UTF-8 line plus timestamp is at most ~1.4 KiB.
    private static final long MAX_FILE_BYTES = 256 * 1024L;
    private static final ArrayDeque<String> events = new ArrayDeque<>();
    private static final ScheduledExecutorService WRITER = Executors.newSingleThreadScheduledExecutor();
    private static boolean initialized, flushScheduled;
    private static File journal;

    private Diagnostics() {}

    /** The journal is private, excluded from Android backup, and loaded/written off the UI thread. */
    static synchronized void init(Context context) {
        if (initialized) return;
        initialized = true;
        Context app = context.getApplicationContext();
        WRITER.execute(() -> load(app));
    }

    /** Only pass curated events, never raw process output, exception messages, or site/credential data. */
    static synchronized void add(String event) {
        String time = new SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS", Locale.ROOT).format(new Date());
        append(time + "  " + sanitize(event));
        scheduleFlush();
    }

    private static void append(String line) {
        if (events.size() >= MAX_EVENTS) events.removeFirst();
        events.addLast(line);
    }

    // Defense-in-depth only: callers must still provide curated strings, not arbitrary logs.
    static String sanitize(String event) {
        if (event == null) return "[ayrıntı yok]";
        // Limit processing of accidentally large/raw strings; do not truncate secrets before redacting.
        if (event.length() > 4096) return "[uzun ayrıntı gizlendi]";
        String value = event.replaceAll("[\\p{Cc}\\p{Cf}]", " ").trim();
        // A command, assignment, or authorization header may contain credentials in any format.
        if (value.matches("(?is).*(?:--token(?:\\s|=)|service\\s+install\\s+"
                + "|\\b(?:token|tunnel[_ -]?token|password|passwd|secret|authorization|cookie|api[_ -]?key|credentials)\\s*[:=]).*"))
            return "[hassas ayrıntı gizlendi]";
        // Strip non-loopback URLs, absolute device paths, and opaque credential-like strings.
        value = value.replaceAll("(?i)\\b(?:https?|ftp)://(?!127\\.0\\.0\\.1(?=[:/\\s]|$))\\S+", "[URL]")
                .replaceAll("(?i)(?:/storage/|/sdcard/|/data/(?:data|user)/|/proc/)[^\\s]*", "[yol]")
                .replaceAll("[A-Za-z0-9_+/=.-]{32,}", "[gizli]");
        return value.length() > MAX_EVENT_CHARS ? value.substring(0, MAX_EVENT_CHARS) + "…" : value;
    }

    private static void load(Context app) {
        File path = new File(app.getNoBackupFilesDir(), "diagnostics-recent.log");
        ArrayDeque<String> previous = new ArrayDeque<>();
        try {
            if (path.isFile() && path.length() <= MAX_FILE_BYTES) {
                for (String line : Files.readAllLines(path.toPath(), StandardCharsets.UTF_8)) {
                    if (!line.matches("^\\d{4}-\\d{2}-\\d{2} \\d{2}:\\d{2}:\\d{2}\\.\\d{3}  .*$")) continue;
                    if (previous.size() >= MAX_EVENTS) previous.removeFirst();
                    previous.addLast(line.substring(0, 25) + sanitize(line.substring(25)));
                }
            }
        } catch (IOException ignored) {
            // A corrupt/unreadable journal must never prevent server startup.
        }
        synchronized (Diagnostics.class) {
            ArrayDeque<String> current = new ArrayDeque<>(events);
            events.clear();
            for (String line : previous) append(line);
            for (String line : current) append(line);
            journal = path;
            // Persist any events that arrived while loading (also replaces a corrupt journal).
            scheduleFlush();
        }
    }

    /** Coalesce bursts into a single atomic snapshot, at most one queued writer task. */
    private static void scheduleFlush() {
        if (journal == null || flushScheduled) return;
        flushScheduled = true;
        WRITER.schedule(Diagnostics::flush, 250, TimeUnit.MILLISECONDS);
    }

    private static void flush() {
        File path;
        String snapshot;
        synchronized (Diagnostics.class) {
            path = journal;
            snapshot = String.join("\n", events) + "\n";
            flushScheduled = false;
        }
        File pending = new File(path.getParentFile(), path.getName() + ".pending");
        try {
            byte[] bytes = snapshot.getBytes(StandardCharsets.UTF_8);
            if (bytes.length > MAX_FILE_BYTES) return;
            try (FileOutputStream output = new FileOutputStream(pending)) {
                output.write(bytes);
                output.getFD().sync();
            }
            Files.move(pending.toPath(), path.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (IOException ignored) {
            // Diagnostic storage failure must never interrupt HTTP/PHP/tunnel work.
        } finally {
            pending.delete();
        }
    }

    static synchronized String report(Context context) {
        init(context);
        File site = RuntimeFiles.site(context);
        String version = "?";
        try {
            PackageInfo info = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
            version = info.versionName + " (" + info.versionCode + ")";
        } catch (android.content.pm.PackageManager.NameNotFoundException ignored) {}
        StringBuilder report = new StringBuilder()
                .append(context.getString(R.string.app_name)).append(" ").append(version).append('\n')
                .append("Android ").append(Build.VERSION.RELEASE).append(" · SDK ").append(Build.VERSION.SDK_INT).append('\n')
                .append("Cihaz: ").append(Build.MANUFACTURER).append(' ').append(Build.MODEL).append('\n')
                .append("Mimari: ").append(String.join(", ", Build.SUPPORTED_64_BIT_ABIS)).append('\n')
                .append("Sunucu: ").append(WebService.ready ? "hazır" : WebService.active ? "başlatılıyor" : "kapalı").append('\n')
                .append("Yerel adres: ").append(WebService.port == 0 ? "henüz seçilmedi" : "http://127.0.0.1:" + WebService.port).append('\n')
                .append("İnternet tüneli: ").append(TunnelManager.status).append('\n')
                .append("Cloudflare bağlantısı: ").append(TunnelManager.connectorReady ? "hazır" : "hazır değil").append('\n')
                .append("Yerel HTTP erişimi: ").append(TunnelManager.originReady ? "hazır" : "doğrulanmadı").append('\n')
                .append("Tünel yeniden deneme: ").append(TunnelManager.retries).append('\n')
                .append("PHP çalışma zamanı: ").append(new File(RuntimeFiles.runtime(context), ".ready").isFile() ? "hazır" : "kurulmamış").append('\n')
                .append("Site aktarıldı: ").append(site.isDirectory()).append('\n')
                .append("portal.php mevcut: ").append(new File(site, "portal.php").isFile()).append('\n')
                .append("Parola özeti dosyası okunabilir: ").append(new File(site, "data/password.hash").canRead()).append('\n')
                .append("Oturum klasörü yazılabilir: ").append(new File(site, "data/sessions").canWrite()).append('\n')
                .append("Boş alan: ").append(context.getFilesDir().getUsableSpace() / (1024 * 1024)).append(" MB\n")
                .append("\nSon olaylar (en çok ").append(MAX_EVENTS).append(")\n");
        if (events.isEmpty()) report.append("Henüz kayıt yok.\n");
        for (String event : events) report.append(event).append('\n');
        return report.toString();
    }
}
