package dev.localweb.server;

import android.content.Context;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;

/**
 * P5.3 Ek siteler: her site kendi çalıştırıcı sürecidir (kendi portu, PHP-FPM'i, durum/db/run klasörü, oturum klasörü).
 * Bir sitenin çökmesi ya da durması diğerlerini etkilemez. Ana site (`main`) hâlâ yalnız WebService ile çalışır.
 * Bu sınıf Android Service değildir; WebService ana sunucu hazır olunca startEnabled, durunca stopAll çağırır.
 * Başarısız siteyi döngüyle yeniden başlatmaz: bir deneme, sonra hata gösterilir.
 */
final class ExtraSites {
    enum State { STOPPED, STARTING, RUNNING, ERROR }

    /** `list` çıktısındaki bir satır. */
    static final class Site {
        final String id, name, root, host;
        final int port;
        final boolean enabled, isDefault;

        Site(String id, String name, String root, String host, int port, boolean enabled, boolean isDefault) {
            this.id = id; this.name = name; this.root = root; this.host = host;
            this.port = port; this.enabled = enabled; this.isDefault = isDefault;
        }

        boolean isMain() { return "main".equals(id); }
        String url() { return "http://127.0.0.1:" + port; }
    }

    /** Bir sitenin o anki çalışma kaydı. */
    private static final class Run {
        final Site site;
        volatile State state = State.STARTING;
        volatile String message = "";
        volatile boolean cancelled;
        Process process;
        int group;

        Run(Site site) { this.site = site; }
        boolean alive() { return state == State.STARTING || state == State.RUNNING; }
    }

    private static final int MAX_OUTPUT = 64 * 1024;
    private static final Map<String, Run> RUNS = new ConcurrentHashMap<>();

    private ExtraSites() { }

    // ---- Klasörler ve komut satırı ----

    static File configDir(Context context) { return new File(context.getFilesDir(), "sites-config"); }

    static File dataDir(Context context) { return new File(context.getFilesDir(), "sites-data"); }

    /** `--sites <cfgDir> <komut> ...`; çıktıyı döndürür, hata varsa mesajıyla IOException. */
    static String cli(Context context, String... args) throws IOException, InterruptedException {
        File cfg = configDir(context);
        if (!cfg.isDirectory()) cfg.mkdirs();
        List<String> command = new ArrayList<>();
        command.add(context.getApplicationInfo().nativeLibraryDir + "/libwebserver_runner.so");
        command.add("--sites");
        command.add(cfg.getPath());
        command.addAll(Arrays.asList(args));
        Process process = new ProcessBuilder(command).redirectErrorStream(true).start();
        process.getOutputStream().close();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        try (InputStream in = process.getInputStream()) {
            byte[] buffer = new byte[4096];
            int n;
            while ((n = in.read(buffer)) > 0) if (out.size() < MAX_OUTPUT) out.write(buffer, 0, Math.min(n, MAX_OUTPUT - out.size()));
        }
        String text = out.toString("UTF-8");
        if (process.waitFor() != 0) throw new IOException(text.trim());
        return text;
    }

    /** Ana site ve ek siteler. İlk açılışta `init` ile sites.tsv oluşturulur. */
    static List<Site> init(Context context) throws IOException, InterruptedException {
        return parse(cli(context, "init", RuntimeFiles.site(context).getPath(),
                String.valueOf(WebService.preferredPort(context))));
    }

    static List<Site> list(Context context) throws IOException, InterruptedException {
        return parse(cli(context, "list"));
    }

    static List<Site> parse(String text) {
        List<Site> sites = new ArrayList<>();
        for (String line : text.split("\n")) {
            String[] c = line.split("\t", -1);
            if (c.length < 8 || !"site".equals(c[0])) continue;
            try {
                sites.add(new Site(c[1], c[2], c[3], c[4], Integer.parseInt(c[5].trim()),
                        "1".equals(c[6].trim()), "1".equals(c[7].trim())));
            } catch (NumberFormatException ignored) { }
        }
        return sites;
    }

    static boolean portFree(int port) {
        try (ServerSocket probe = new ServerSocket()) {
            probe.setReuseAddress(true);
            probe.bind(new InetSocketAddress("127.0.0.1", port));
            return true;
        } catch (IOException unavailable) {
            return false;
        }
    }

    // ---- Durum ----

    static State state(String id) {
        Run run = RUNS.get(id);
        return run == null ? State.STOPPED : run.state;
    }

    static String message(String id) {
        Run run = RUNS.get(id);
        return run == null ? "" : run.message;
    }

    // ---- Yaşam döngüsü ----

    /** Ana sunucu hazır olunca: etkin ek siteleri başlatır. Ek site yoksa hiçbir süreç açılmaz. Asla istisna fırlatmaz. */
    static void startEnabled(Context context) {
        try {
            final Context app = context.getApplicationContext();
            // Hiç ek site eklenmediyse (sites.tsv yok) ana sitenin davranışı aynen kalır.
            if (!new File(configDir(app), "sites.tsv").isFile()) return;
            Thread thread = new Thread(() -> {
                try {
                    for (Site site : list(app)) if (!site.isMain() && site.enabled) start(app, site);
                } catch (Exception error) {
                    Diagnostics.add("Ek siteler başlatılamadı: " + brief(error));
                }
            }, "extra-sites-start");
            thread.setDaemon(true);
            thread.start();
        } catch (Throwable error) {
            Diagnostics.add("Ek siteler başlatılamadı: " + brief(error));
        }
    }

    /** Ana sunucu durunca tüm ek siteleri durdurur. Asla istisna fırlatmaz. */
    static void stopAll(Context context) {
        try {
            for (String id : new ArrayList<>(RUNS.keySet())) stop(context, id);
        } catch (Throwable error) {
            Diagnostics.add("Ek siteler durdurulamadı: " + brief(error));
        }
    }

    /** Bir siteyi başlatır (zaten çalışıyorsa bir şey yapmaz). Hata durumu sitenin durum satırında görünür. */
    static void start(Context context, Site site) {
        try {
            final Context app = context.getApplicationContext();
            final Run run;
            synchronized (RUNS) {
                Run old = RUNS.get(site.id);
                if (old != null && old.alive()) return;
                run = new Run(site);
                RUNS.put(site.id, run);
            }
            Thread thread = new Thread(() -> runSite(app, run), "extra-site-" + site.id);
            thread.setDaemon(true);
            thread.start();
        } catch (Throwable error) {
            Diagnostics.add("Site başlatılamadı (" + site.id + "): " + brief(error));
        }
    }

    /** Bir sitenin süreç grubunu ve PHP-FPM'ini öldürür; durumu "durdu" yapar. */
    static void stop(Context context, String id) {
        Run run = RUNS.get(id);
        if (run == null) return;
        run.cancelled = true;
        killGroup(run);
        WebService.killFpm(engineDir(context, id));
        if (run.state != State.ERROR) { run.state = State.STOPPED; run.message = ""; }
        Diagnostics.add("Ek site durduruldu: " + id);
    }

    private static File engineDir(Context context, String id) {
        return new File(RuntimeFiles.runtime(context), "tmp/aws-engine-" + id);
    }

    private static void killGroup(Run run) {
        int group;
        Process process;
        synchronized (run) {
            group = run.group;
            run.group = 0;
            process = run.process;
        }
        if (group > 1) {
            try {
                android.system.Os.kill(-group, android.system.OsConstants.SIGKILL);
            } catch (android.system.ErrnoException error) {
                if (error.errno != android.system.OsConstants.ESRCH && process != null) process.destroyForcibly();
            }
        } else if (process != null && run.cancelled) {
            process.destroyForcibly();
        }
    }

    private static String brief(Throwable error) {
        String m = error.getMessage();
        String name = error.getClass().getSimpleName();
        return m == null || m.isEmpty() ? name : name + ": " + m.substring(0, Math.min(m.length(), 120));
    }

    private static void fail(Run run, String message) {
        run.state = State.ERROR;
        run.message = message;
        Diagnostics.add("Ek site hatası (" + run.site.id + "): " + message);
    }

    // ---- Başlatma ----

    private static void runSite(Context context, Run run) {
        try {
            launch(context, run);
        } catch (Exception error) {
            if (!run.cancelled && run.state != State.ERROR) {
                String m = error.getMessage();
                fail(run, "Başlatılamadı: " + (m == null || m.isEmpty() ? error.getClass().getSimpleName() : m));
            }
        } finally {
            killGroup(run);
            if (!run.cancelled) WebService.killFpm(engineDir(context, run.site.id));
            if (run.alive()) {
                if (run.cancelled) { run.state = State.STOPPED; run.message = ""; }
                else fail(run, "Site beklenmedik şekilde durdu.");
            }
        }
    }

    private static void launch(Context context, Run run) throws Exception {
        final Site site = run.site;
        final String id = site.id;
        File siteRoot = new File(site.root);
        if (!siteRoot.isDirectory()) { fail(run, "Site klasörü bulunamadı: " + site.root); return; }
        RuntimeFiles.validateExternal(context, siteRoot);
        if (site.port < 1024 || site.port > 65535) { fail(run, "Geçersiz port: " + site.port); return; }
        if (!portFree(site.port)) {
            fail(run, "Port " + site.port + " dolu. Siteyi düzenleyip başka bir port seçin.");
            return;
        }
        String libs = context.getApplicationInfo().nativeLibraryDir;
        File runtime = RuntimeFiles.runtime(context);
        if (!new File(runtime, RuntimeFiles.FPM).isFile()) { fail(run, "PHP-FPM bulunamadı."); return; }
        File engineDir = engineDir(context, id);
        File socket = new File(engineDir, "fpm.sock");
        if (socket.getPath().getBytes(StandardCharsets.UTF_8).length >= 108) {
            fail(run, "Soket yolu çok uzun; kısa bir site kimliği kullanın.");
            return;
        }
        // Site başına durum / veritabanı klasörleri (Rust `paths` komutu).
        File stateDir = null, dbDir = null;
        for (String line : cli(context, "paths", dataDir(context).getPath(), id).split("\n")) {
            String[] c = line.split("\t", -1);
            if (c.length < 2) continue;
            if ("state".equals(c[0])) stateDir = new File(c[1].trim());
            else if ("db".equals(c[0])) dbDir = new File(c[1].trim());
        }
        if (stateDir == null || dbDir == null) { fail(run, "Site veri klasörleri okunamadı."); return; }
        if (!stateDir.isDirectory()) stateDir.mkdirs();
        if (!dbDir.isDirectory()) dbDir.mkdirs();
        try { android.system.Os.chmod(dbDir.getPath(), 0700); } catch (android.system.ErrnoException ignored) { }
        // PHP oturumları site başına ayrı (PRoot içinde /tmp/sessions-<id>).
        File sessions = new File(runtime, "tmp/sessions-" + id);
        if (!sessions.isDirectory() && !sessions.mkdirs()) { fail(run, "Oturum klasörü oluşturulamadı."); return; }
        PerformanceProfile profile = WebService.selectedProfile(context);
        WebService.killFpm(engineDir);
        WebService.writeFpmConfig(engineDir, profile, "/tmp/aws-engine-" + id, "/tmp/sessions-" + id);

        List<String> proot = Arrays.asList(libs + "/libproot.so", "-0", "--kill-on-exit",
                "-r", runtime.getPath(), "-w", "/site",
                "-b", "/dev", "-b", "/proc", "-b", siteRoot.getPath() + ":/site", "-b", dbDir.getPath() + ":/db");
        List<String> command = new ArrayList<>();
        command.addAll(Arrays.asList("/system/bin/toybox", "setsid", "/system/bin/sh", "-c",
                "printf 'AWS_GROUP=%s\\n' \"$$\"; exec \"$@\"", "aws-server"));
        command.addAll(Arrays.asList(libs + "/libwebserver_runner.so", "--engine",
                "--listen", "127.0.0.1:" + site.port, "--site", siteRoot.getPath(), "--php-root", "/site",
                "--fpm-socket", socket.getPath(), "--fpm-log", new File(engineDir, "fpm-error.log").getPath(),
                "--fpm-pid", new File(engineDir, "fpm.pid").getPath(),
                "--state-dir", stateDir.getPath(),
                "--db-dir", dbDir.getPath(),
                "--workers", String.valueOf(profile.phpWorkers),
                "--threads", String.valueOf(profile.rustThreads)));
        if (site.host != null && !site.host.isEmpty()) command.addAll(Arrays.asList("--allowed-host", site.host));
        command.addAll(Arrays.asList("--verify-opcache", "--exit-on-stdin-eof", "--"));
        command.addAll(proot);
        command.addAll(Arrays.asList("/usr/sbin/php-fpm84", "-F", "-R",
                "-d", "opcache.enable=1",
                "-d", "opcache.memory_consumption=" + profile.opcacheMegabytes,
                "-d", "opcache.validate_timestamps=1",
                "-d", "opcache.revalidate_freq=0",
                "-d", "opcache.jit_buffer_size=0",
                "-d", "realpath_cache_size=4M",
                "-d", "realpath_cache_ttl=60",
                "-y", "/tmp/aws-engine-" + id + "/fpm.conf"));
        ProcessBuilder builder = new ProcessBuilder(command).redirectErrorStream(true);
        builder.environment().put("PROOT_LOADER", libs + "/libproot-loader.so");
        builder.environment().put("PROOT_TMP_DIR", context.getCacheDir().getPath());
        builder.environment().put("PROOT_NO_SECCOMP", "1");
        Diagnostics.add("Ek site başlatılıyor: " + id + " (port " + site.port + ")");
        Process process;
        synchronized (run) {
            if (run.cancelled) return;
            process = builder.start();
            run.process = process;
        }
        String lastLine = null;
        try (BufferedReader lines = new BufferedReader(new InputStreamReader(process.getInputStream(), StandardCharsets.UTF_8))) {
            String line;
            while ((line = lines.readLine()) != null) {
                if (line.matches("AWS_GROUP=[0-9]+")) {
                    synchronized (run) {
                        int group = Integer.parseInt(line.substring("AWS_GROUP=".length()));
                        if (group <= 1) throw new IOException("Geçersiz işlem grubu");
                        run.group = group;
                    }
                    if (run.cancelled) killGroup(run);
                    continue;
                }
                if (run.cancelled) continue;
                if (line.equals("AWS_RUST_HTTP=ready") || line.equals("AWS_STATE=READY")) {
                    if (run.state != State.RUNNING) {
                        run.state = State.RUNNING;
                        run.message = "";
                        Diagnostics.add("Ek site hazır: " + id + " · " + site.url());
                    }
                } else if (line.startsWith("AWS_")) {
                    // Diğer protokol satırları (PERF, PROBE, STATE...) yok sayılır.
                } else if (run.state != State.RUNNING || line.contains("PHP Fatal error")) {
                    lastLine = line;
                }
            }
        }
        if (run.cancelled) return;
        int exitCode = process.waitFor();
        Diagnostics.add("Ek site (" + id + ") çıkış kodu: " + exitCode);
        if (exitCode == 0) { run.state = State.STOPPED; run.message = ""; }
        else if (exitCode == 4) fail(run, "Port " + site.port + " dolu. Siteyi düzenleyip başka bir port seçin.");
        else if (exitCode == 1) fail(run, lastLine == null ? "Site başlatılamadı; Tanılama'ya bakın." : "Site başlatılamadı: " + lastLine);
        else fail(run, "Site durdu (çıkış kodu " + exitCode + ")" + (lastLine == null ? "" : ": " + lastLine));
    }
}
