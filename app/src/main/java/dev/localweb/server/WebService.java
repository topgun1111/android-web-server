package dev.localweb.server;

import android.app.*;
import android.content.Intent;
import android.os.IBinder;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.PowerManager;
import android.content.Context;
import java.io.*;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.util.*;

public final class WebService extends Service {
    /** Yedek port aralığı: tercih edilen port doluysa (ör. Stable çalışıyorsa) 8090–8099 kullanılır. */
    static final int FIRST_PORT = 8090;
    /** Tercih edilen port: Stable ile aynı 8080; böylece tek Cloudflare adresi hangisi çalışıyorsa ona gider. */
    static final int DEFAULT_PREFERRED_PORT = 8080;
    /** Bu çalıştırmada tünelin beklediği port (tercih edilen port). */
    static volatile int tunnelPort = DEFAULT_PREFERRED_PORT;

    static int preferredPort(android.content.Context context) {
        int value = context.getSharedPreferences("ports", MODE_PRIVATE).getInt("preferred", DEFAULT_PREFERRED_PORT);
        return value >= 1024 && value <= 65535 ? value : DEFAULT_PREFERRED_PORT;
    }
    static volatile int port;
    static volatile boolean ready;
    static volatile boolean active;
    static volatile String status = "Sunucu kapalı";
    private static volatile WebService running;
    private PowerManager.WakeLock cpuWakeLock;

    private static final int SERVER_NOTIFICATION_ID = 1;
    private static final String SERVER_CHANNEL = "server";
    private static final long NOTIFICATION_INTERVAL_MS = 1500;
    private final Handler notificationHandler = new Handler(Looper.getMainLooper());
    private volatile String notificationLocalState = "PHP hazırlanıyor…";
    private String lastNotification;
    private static final long PUBLIC_PROBE_INTERVAL_MS = 30000;
    // These fields are owned by the notification Handler on the main thread.
    private String publicHost = "", publicResult = "";
    private boolean publicProbeInFlight;
    private long nextPublicProbe;
    private int publicGeneration;
    private final Runnable notificationRefresh = new Runnable() {
        @Override public void run() {
            // This belongs to the foreground service, not the Activity.
            // Never resurrect a notification after an explicit stop or service destruction.
            if (cancelled || !active || running != WebService.this) return;
            refreshNotification();
            notificationHandler.removeCallbacks(this);
            notificationHandler.postDelayed(this, NOTIFICATION_INTERVAL_MS);
        }
    };

    static boolean keepCpuAwake(Context c) {
        return c.getSharedPreferences("server", MODE_PRIVATE).getBoolean("keepCpuAwake", false);
    }

    static void setKeepCpuAwake(Context c, boolean enabled) {
        c.getSharedPreferences("server", MODE_PRIVATE).edit().putBoolean("keepCpuAwake", enabled).apply();
        WebService service = running;
        if (service != null) service.updateCpuWakeLock();
    }

    private synchronized void updateCpuWakeLock() {
        if (!cancelled && active && keepCpuAwake(this)) {
            if (cpuWakeLock != null && cpuWakeLock.isHeld()) return;
            try {
                PowerManager power = getSystemService(PowerManager.class);
                cpuWakeLock = power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "RustWebServer:LocalHost");
                cpuWakeLock.setReferenceCounted(false);
                cpuWakeLock.acquire();
                Diagnostics.add("CPU uyanık tutma etkin");
            } catch (RuntimeException unavailable) {
                cpuWakeLock = null;
                Diagnostics.add("CPU uyanık tutma etkinleştirilemedi");
            }
        } else releaseCpuWakeLock();
    }

    private synchronized void releaseCpuWakeLock() {
        if (cpuWakeLock == null) return;
        if (cpuWakeLock.isHeld()) {
            cpuWakeLock.release();
            Diagnostics.add("CPU uyanık tutma kapalı");
        }
        cpuWakeLock = null;
    }
    private static final java.util.concurrent.ExecutorService WORK = java.util.concurrent.Executors.newSingleThreadExecutor();
    /** PRoot içindeki motor klasörü (fpm.conf, soket, günlük). */
    private static final String ENGINE_DIR = "tmp/aws-engine";
    private static final String PROFILE_PREF = "performanceProfile";
    static volatile PerformanceProfile activeProfile;
    private PerformanceProfile profile = PerformanceProfile.BALANCED;

    static PerformanceProfile selectedProfile(Context context) {
        try {
            return PerformanceProfile.parse(context.getSharedPreferences("server", MODE_PRIVATE)
                    .getString(PROFILE_PREF, PerformanceProfile.BALANCED.key));
        } catch (ClassCastException invalidPreference) {
            return PerformanceProfile.BALANCED;
        }
    }

    static void setPerformanceProfile(Context context, PerformanceProfile selected) {
        context.getSharedPreferences("server", MODE_PRIVATE).edit().putString(PROFILE_PREF, selected.key).apply();
    }
    private Process process;
    private int serverGroup;
    private boolean engine;
    private volatile boolean cancelled;
    /** Motor PHP'yi yeniden başlatırken true; HTTP dinleyicisi açık kalır (ready değişmez). */
    static volatile boolean degraded;
    /** Hizmetin kendi yeniden denemeleri (elapsedRealtime); 10 dakikada en çok 3. */
    private final ArrayDeque<Long> retries = new ArrayDeque<>();
    private static final int MAX_RETRIES = 3;
    private static final long RETRY_WINDOW_MS = 10 * 60 * 1000L, RETRY_DELAY_MS = 5000L;
    /** Son protokol dışı çıktı satırı (başlatma hatası metni için). */
    private String lastLine;

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public synchronized int onStartCommand(Intent intent, int flags, int id) {
        Diagnostics.init(this);
        if (active) return START_NOT_STICKY;
        profile = selectedProfile(this);
        activeProfile = profile;
        active = true;
        running = this;
        port = 0;
        status = "PHP hazırlanıyor…";
        Diagnostics.add("Sunucuyu başlatma isteği");
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(SERVER_CHANNEL, getString(R.string.app_name),
                NotificationManager.IMPORTANCE_LOW));
        notificationLocalState = "PHP hazırlanıyor…";
        startForeground(SERVER_NOTIFICATION_ID, buildNotification(notificationSummary(), notificationText()));
        // A user who grants notification permission later should see the current state.
        notificationHandler.post(notificationRefresh);
        updateCpuWakeLock();
        GameSync.foreground(this, true);
        WORK.execute(() -> runServer(id));
        // NOT_STICKY: Android süreci öldürürse kullanıcının haberi olmadan yeniden başlatılmaz.
        return START_NOT_STICKY;
    }

    static boolean notificationEnabled(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        NotificationChannel channel = manager.getNotificationChannel(SERVER_CHANNEL);
        return manager.areNotificationsEnabled()
                && (channel == null || channel.getImportance() != NotificationManager.IMPORTANCE_NONE);
    }

    static Intent notificationSettings(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        if (manager.getNotificationChannel(SERVER_CHANNEL) != null) {
            return new Intent(android.provider.Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                    .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, context.getPackageName())
                    .putExtra(android.provider.Settings.EXTRA_CHANNEL_ID, SERVER_CHANNEL);
        }
        return new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, context.getPackageName());
    }

    private String configuredPublicHost() {
        // Check/display only the configured HTTPS host; never use credentials, a query, or a redirect.
        try {
            java.net.URI url = new java.net.URI(TunnelManager.address(this));
            if ("https".equalsIgnoreCase(url.getScheme()) && url.getHost() != null && url.getUserInfo() == null
                    && url.getPort() == -1 && url.getQuery() == null && url.getFragment() == null
                    && (url.getPath().isEmpty() || url.getPath().equals("/"))) {
                return "https://" + url.getHost();
            }
        } catch (java.net.URISyntaxException ignored) {}
        return "";
    }

    private boolean internetConnected() {
        return ready && !degraded && TunnelManager.active && TunnelManager.wanted
                && TunnelManager.connectorReady && TunnelManager.originReady;
    }

    private String internetLabel() {
        if (!internetConnected()) return "İNTERNET: ÇEVRİMDIŞI";
        if (publicHost.isEmpty()) return "İNTERNET: DOĞRULANAMADI";
        return "İNTERNET: " + (publicResult.isEmpty() ? "KONTROL EDİLİYOR" : publicResult);
    }

    private void refreshPublicStatus() {
        String host = internetConnected() ? configuredPublicHost() : "";
        if (!host.equals(publicHost)) {
            publicHost = host;
            publicResult = "";
            nextPublicProbe = 0;
            publicGeneration++;
        }
        long now = android.os.SystemClock.elapsedRealtime();
        if (host.isEmpty() || publicProbeInFlight || now < nextPublicProbe) return;
        publicProbeInFlight = true;
        nextPublicProbe = now + PUBLIC_PROBE_INTERVAL_MS;
        final int generation = publicGeneration;
        Thread probe = new Thread(() -> {
            String result = probePublicHost(host);
            notificationHandler.post(() -> {
                publicProbeInFlight = false;
                if (!cancelled && active && running == WebService.this && generation == publicGeneration
                        && internetConnected() && host.equals(configuredPublicHost())) {
                    publicResult = result;
                    refreshNotification();
                }
            });
        }, "public-https-health");
        probe.setDaemon(true);
        probe.start();
    }

    private static String probePublicHost(String host) {
        javax.net.ssl.HttpsURLConnection connection = null;
        try {
            connection = (javax.net.ssl.HttpsURLConnection) new java.net.URL(host + "/").openConnection();
            connection.setConnectTimeout(4500);
            connection.setReadTimeout(4500);
            connection.setInstanceFollowRedirects(false);
            connection.setUseCaches(false);
            connection.setRequestProperty("Cache-Control", "no-cache");
            connection.setRequestMethod("HEAD");
            int code = connection.getResponseCode();
            if (code >= 200 && code < 400) return "ÇEVRİMİÇİ";
            if (code >= 500) return "ÇEVRİMDIŞI (HTTP " + code + ")";
            return "DOĞRULANAMADI (HTTP " + code + ")";
        } catch (IOException | RuntimeException unreachable) {
            return "ÇEVRİMDIŞI";
        } finally {
            if (connection != null) connection.disconnect();
        }
    }

    private String notificationText() {
        boolean localReady = ready && port > 0;
        String local = localReady
                ? "Yerel: http://127.0.0.1:" + port + (degraded ? " · PHP yeniden başlatılıyor" : " · Hazır")
                : "Yerel: " + notificationLocalState;
        String tunnel = TunnelManager.status.replace(" · Genel adres doğrulanmadı", "");
        String host = configuredPublicHost();
        return internetLabel() + "\n" + local + "\n" + tunnel
                + (TunnelManager.active || TunnelManager.wanted ? " · Yeniden deneme: " + TunnelManager.retries : "")
                + (host.isEmpty() ? "" : "\nHTTPS: " + host);
    }

    private String notificationSummary() {
        String local = ready && port > 0 ? "Yerel: " + port + (degraded ? " (PHP bekleniyor)" : " hazır")
                : "Yerel sunucu hazırlanıyor";
        return local + (TunnelManager.connectorReady ? " · Cloudflare bağlı" : " · Cloudflare bağlı değil");
    }

    private Notification buildNotification(String summary, String detail) {
        PendingIntent open = PendingIntent.getActivity(this, 0,
                new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification.Builder builder = new Notification.Builder(this, SERVER_CHANNEL)
                .setContentTitle(internetLabel())
                .setContentText(summary)
                .setStyle(new Notification.BigTextStyle().bigText(detail))
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(open)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setCategory(Notification.CATEGORY_SERVICE)
                .setVisibility(Notification.VISIBILITY_PRIVATE);
        if (Build.VERSION.SDK_INT >= 31)
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        return builder.build();
    }

    private void refreshNotification() {
        // Android 13+ permits the foreground service itself without notification permission.
        // Keep detecting permission changes so the notification can appear after permission is granted.
        if (!notificationEnabled(this)) {
            lastNotification = null;
            return;
        }
        refreshPublicStatus();
        String detail = notificationText();
        String summary = notificationSummary();
        String snapshot = summary + "\n" + detail;
        if (snapshot.equals(lastNotification)) return;
        getSystemService(NotificationManager.class).notify(SERVER_NOTIFICATION_ID, buildNotification(summary, detail));
        lastNotification = snapshot;
    }

    private void notifyStatus(String text) {
        notificationLocalState = text;
        notificationHandler.removeCallbacks(notificationRefresh);
        notificationHandler.post(notificationRefresh);
    }

    /** AWS_STATE=READY veya AWS_RUST_HTTP=ready; hangisi önce gelirse. Tekrar çağrılması zararsız. */
    private void markReady() {
        if (ready && !degraded) return;
        boolean recovered = ready;
        ready = true;
        degraded = false;
        status = "Sunucu hazır: http://127.0.0.1:" + port;
        Diagnostics.add(recovered ? "PHP yeniden hazır" : "PHP dinlemeye başladı");
        notifyStatus(status);
        // P5: ek siteler ana sunucu hazır olunca başlar; hata ana siteyi etkilemez.
        ExtraSites.startEnabled(this);
        // P7: yedek zamanlayıcısı; hata ana siteyi etkilemez.
        BackupScreen.startTicker(this);
    }

    /** Motor modu çıkış kodları: engine/src/status.rs içindeki sözleşme. */
    private static boolean retryable(int code) { return code == 3 || code == 5; }

    private void runServer(int id) {
        try {
            while (true) {
                int exitCode;
                try {
                    exitCode = runOnce();
                } catch (Exception error) {
                    exitCode = -1;
                    if (!cancelled) {
                        status = "Sunucu hatası: " + error.getMessage();
                        Diagnostics.add("Başlatma hatası: " + error.getClass().getSimpleName());
                    }
                } finally {
                    // Her denemeden sonra (yeniden denemeden önce de) grup ve FPM temizlenir.
                    ready = false;
                    degraded = false;
                    port = 0;
                    // Keep the user's explicit tunnel request through a recoverable engine restart.
                    if (cancelled) TunnelManager.stop();
                    else TunnelManager.serverUnavailable();
                    synchronized (this) { stopGroup(); }
                }
                if (cancelled || !engine || !retryable(exitCode)) break;
                long now = android.os.SystemClock.elapsedRealtime();
                while (!retries.isEmpty() && now - retries.peekFirst() > RETRY_WINDOW_MS) retries.removeFirst();
                if (retries.size() >= MAX_RETRIES) {
                    status = "Sunucu tekrar tekrar durdu; Tanılama'ya bakın";
                    Diagnostics.add("Yeniden deneme sınırı doldu (10 dakikada " + MAX_RETRIES + ")");
                    break;
                }
                retries.addLast(now);
                status = "Sunucu durdu; 5 sn sonra yeniden başlatılıyor (" + retries.size() + "/" + MAX_RETRIES + ")…";
                Diagnostics.add("Otomatik yeniden başlatma " + retries.size() + "/" + MAX_RETRIES + " (çıkış kodu " + exitCode + ")");
                notifyStatus(status);
                for (int i = 0; i < RETRY_DELAY_MS / 250 && !cancelled; i++) Thread.sleep(250);
                if (cancelled) break;
                status = "PHP hazırlanıyor…";
                notifyStatus(status);
            }
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
        } finally {
            ExtraSites.stopAll(this);
            BackupScreen.stopTicker();
            TunnelManager.stop();
            synchronized (this) {
                // Clean up workers even if the parent exits unexpectedly.
                stopGroup();
            }
            ready = false;
            degraded = false;
            port = 0;
            if (cancelled) status = "Sunucu kapalı";
            active = false;
            activeProfile = null;
            releaseCpuWakeLock();
            if (!cancelled) stopSelf(id);
        }
    }

    /** Çalıştırıcıyı bir kez başlatır ve bitene kadar okur; çıkış kodunu döndürür (iptalde -1). */
    private int runOnce() throws Exception {
        lastLine = null;
        RuntimeFiles.prepare(this);
        RuntimeFiles.requireExternal(this);
        File site = RuntimeFiles.site(this);
        if (!site.isDirectory()) throw new IOException("Önce site ZIP dosyasını aktarın.");
        tunnelPort = preferredPort(this);
        port = choosePort(tunnelPort);
        Diagnostics.add("Yerel port seçildi: " + port);
        String libs = getApplicationInfo().nativeLibraryDir;
        File runtime = RuntimeFiles.runtime(this);
        // P4: SQLite dosyaları uygulamaya özel klasörde (site dışında, web'den indirilemez); PRoot içinde /db.
        File dbDir = databaseDir(this);
        if (!dbDir.isDirectory()) dbDir.mkdirs();
        try { android.system.Os.chmod(dbDir.getPath(), 0700); } catch (android.system.ErrnoException ignored) { }
        List<String> proot = Arrays.asList(libs + "/libproot.so", "-0", "--kill-on-exit",
                "-r", runtime.getPath(), "-w", "/site",
                "-b", "/dev", "-b", "/proc", "-b", site.getPath()+":/site", "-b", dbDir.getPath()+":/db");
        File engineDir = new File(runtime, ENGINE_DIR);
        File socket = new File(engineDir, "fpm.sock");
        engine = !getSharedPreferences("server", MODE_PRIVATE).getBoolean("legacyPhpServer", false);
        if (engine && !new File(runtime, RuntimeFiles.FPM).isFile()) {
            engine = false;
            Diagnostics.add("PHP-FPM bulunamadı; eski PHP sunucusu kullanılıyor");
        } else if (engine && socket.getPath().getBytes(java.nio.charset.StandardCharsets.UTF_8).length >= 108) {
            engine = false;
            Diagnostics.add("Soket yolu çok uzun; eski PHP sunucusu kullanılıyor");
        }
        List<String> command = new ArrayList<>();
        if (engine) {
            // Rust dinler ve statik dosyaları verir; PHP sayfaları PRoot içindeki php-fpm84'e gider.
            killFpm(engineDir);
            writeFpmConfig(engineDir, profile);
            command.addAll(Arrays.asList(libs + "/libwebserver_runner.so", "--engine",
                    "--listen", "127.0.0.1:" + port, "--site", site.getPath(), "--php-root", "/site",
                    "--fpm-socket", socket.getPath(), "--fpm-log", new File(engineDir, "fpm-error.log").getPath(),
                    "--fpm-pid", new File(engineDir, "fpm.pid").getPath(),
                    "--state-dir", MonitorScreen.stateDir(this).getPath(),
                    "--db-dir", dbDir.getPath(),
                    "--workers", String.valueOf(profile.phpWorkers),
                    "--threads", String.valueOf(profile.rustThreads),
                    "--verify-opcache", "--exit-on-stdin-eof", "--"));
            command.addAll(proot);
            command.addAll(Arrays.asList("/usr/sbin/php-fpm84", "-F", "-R",
                    "-d", "opcache.enable=1",
                    "-d", "opcache.memory_consumption=" + profile.opcacheMegabytes,
                    "-d", "opcache.validate_timestamps=1",
                    "-d", "opcache.revalidate_freq=0",
                    "-d", "opcache.jit_buffer_size=0",
                    "-d", "realpath_cache_size=4M",
                    "-d", "realpath_cache_ttl=60",
                    "-y", "/" + ENGINE_DIR + "/fpm.conf"));
            Diagnostics.add("Rust HTTP motoru + PHP-FPM başlatılıyor");
            Diagnostics.add("Performans profili: " + profile.description());
        } else {
            command.addAll(proot);
            command.addAll(Arrays.asList("/usr/bin/php84", "-d", "display_errors=0",
                    "-d", "session.save_path=/tmp/sessions", "-S", "127.0.0.1:" + port, "-t", "/site", "/router.php"));
            command.add(0, libs + "/libwebserver_runner.so");
        }
        // Start a new session so all forked PHP workers belong to a private group.
        // The shell reports its real PID before exec; it becomes the group leader.
        command.addAll(0, Arrays.asList("/system/bin/toybox", "setsid", "/system/bin/sh", "-c",
                "printf 'AWS_GROUP=%s\\n' \"$$\"; exec \"$@\"", "aws-server"));
        ProcessBuilder builder = new ProcessBuilder(command).redirectErrorStream(true);
        if (!engine) builder.environment().put("PHP_CLI_SERVER_WORKERS", "4");
        builder.environment().put("PROOT_LOADER", libs + "/libproot-loader.so");
        builder.environment().put("PROOT_TMP_DIR", getCacheDir().getPath());
        builder.environment().put("PROOT_NO_SECCOMP", "1");
        synchronized (this) {
            if (cancelled) return -1;
            process = builder.start();
        }
        try (BufferedReader lines = new BufferedReader(new InputStreamReader(process.getInputStream()))) {
            String line;
            while ((line = lines.readLine()) != null) {
                if (line.matches("AWS_GROUP=[0-9]+")) {
                    synchronized (this) {
                        serverGroup = Integer.parseInt(line.substring("AWS_GROUP=".length()));
                        if (serverGroup <= 1) throw new IOException("Invalid PHP process group");
                        if (cancelled) stopGroup();
                    }
                    continue;
                }
                if (cancelled) continue;
                if (engine && line.startsWith(GoogleVisit.PREFIX)) {
                    googleVisit(this, line);
                    continue;
                }
                if (line.equals("AWS_RUST_RUNNER=started")) {
                    android.util.Log.i("LocalWebServer", "Rust PHP runner started");
                    continue;
                }
                if (engine && line.matches("AWS_PERF (portal|php|static) [0-9]{3} route=[0-9]+ms head=[0-9]+ms body=[0-9]+B total=[0-9]+ms end=(true|false) #[0-9a-f]{8}")) {
                    Diagnostics.add(line);
                    continue;
                }
                if (engine && line.matches("AWS_RUNTIME_PROBE=(active|inactive|unavailable) [0-9]+")) {
                    String[] probe = line.substring("AWS_RUNTIME_PROBE=".length()).split(" ");
                    String result = "active".equals(probe[0]) ? "etkin" : "inactive".equals(probe[0])
                            ? "etkin değil" : "doğrulanamadı";
                    Diagnostics.add("PHP-FPM OPcache: " + result + " · " + probe[1] + " ms");
                    continue;
                }
                if (engine && line.startsWith("AWS_STATE=")) {
                    onState(line.substring("AWS_STATE=".length()));
                    continue;
                }
                if (engine ? line.equals("AWS_RUST_HTTP=ready")
                        : !ready && line.contains("Development Server") && line.contains("started")) {
                    markReady();
                } else if (line.contains("[AWS] ")) {
                    String event = line.substring(line.indexOf("[AWS] ") + 6);
                    if (event.matches("(GET|HEAD|POST|OTHER) (portal|php|static) (başladı #[0-9a-f]+|HTTP [0-9]{3} · [0-9]+ ms #[0-9a-f]+)")) {
                        Diagnostics.add(event);
                        if (event.startsWith("POST ")) status = event;
                    }
                } else if (!ready || line.contains("PHP Fatal error")) {
                    status = line;
                    lastLine = line;
                    if (line.contains("PHP Fatal error")) Diagnostics.add("PHP ölümcül hata bildirdi");
                }
            }
        }
        if (cancelled) return -1;
        int exitCode = process.waitFor();
        Diagnostics.add("PHP işlem çıkış kodu: " + exitCode);
        if (exitCode == 0) status = "Sunucu kapalı";
        else if (engine && exitCode == 4) status = "Bağlantı noktası kullanımda";
        else if (engine && exitCode == 1) status = lastLine == null
                ? "Sunucu başlatılamadı; Tanılama'ya bakın" : "Sunucu başlatılamadı: " + lastLine;
        return exitCode;
    }

    static final String GOOGLE_EXTRA = "googleVisits";
    /** Tek iş parçacığı ve sınırlı kuyruk: sahte bot seli ağı ve belleği doldurmasın. */
    private static final java.util.concurrent.ThreadPoolExecutor VISITS = new java.util.concurrent.ThreadPoolExecutor(1, 1, 30,
            java.util.concurrent.TimeUnit.SECONDS, new java.util.concurrent.ArrayBlockingQueue<>(200),
            new java.util.concurrent.ThreadPoolExecutor.DiscardPolicy());
    static { VISITS.allowCoreThreadTimeOut(true); }
    /** Adres → denetim zamanı (gerçekse artı, sahteyse eksi). Yalnız VISITS kullanır. */
    private static final Map<String, Long> VISIT_ADDRESSES = new HashMap<>();

    static File googleVisitFile(Context context) { return new File(MonitorScreen.stateDir(context), "google-visits.txt"); }

    /** Motorun Google botu satırı: adres doğrulanırsa kaydedilir; site başına günde en çok bir bildirim çıkar. */
    static void googleVisit(Context context, String line) {
        GoogleVisit visit = GoogleVisit.parse(line, System.currentTimeMillis());
        if (visit == null) return;
        Context app = context.getApplicationContext();
        VISITS.execute(() -> {
            long now = android.os.SystemClock.elapsedRealtime() + 1;
            Long known = VISIT_ADDRESSES.get(visit.ip);
            if (known == null || now - Math.abs(known) > 60 * 60 * 1000L) {
                known = visit.verified() ? now : -now;
                if (VISIT_ADDRESSES.size() >= 256) VISIT_ADDRESSES.clear();
                VISIT_ADDRESSES.put(visit.ip, known);
            }
            if (known < 0) return;
            try {
                if (!GoogleVisit.append(googleVisitFile(app), visit)) return;
            } catch (IOException unsaved) {
                Diagnostics.add("Google botu ziyareti kaydedilemedi");
                return;
            }
            String site = "-".equals(visit.site) ? "Siteniz" : visit.site;
            Diagnostics.add("Google botu siteyi ziyaret etti: " + site);
            NotificationManager manager = app.getSystemService(NotificationManager.class);
            manager.createNotificationChannel(new NotificationChannel("google", "Google botu ziyareti",
                    NotificationManager.IMPORTANCE_DEFAULT));
            Intent open = new Intent(app, MainActivity.class).putExtra(GOOGLE_EXTRA, true)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
            manager.notify(3, new Notification.Builder(app, "google").setContentTitle("Google botu geldi")
                    .setContentText(site + " taranıyor. Ayrıntılar için dokunun.")
                    .setSmallIcon(android.R.drawable.ic_menu_search)
                    .setContentIntent(PendingIntent.getActivity(app, 3, open,
                            PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT))
                    .setAutoCancel(true).build());
        });
    }

    /** Çalıştırıcının AWS_STATE satırları (engine/src/status.rs). */
    private void onState(String value) {
        int space = value.indexOf(' ');
        String state = space < 0 ? value : value.substring(0, space);
        String reason = space < 0 ? "" : value.substring(space + 1).trim();
        switch (state) {
            case "READY":
                markReady();
                break;
            case "DEGRADED":
                Diagnostics.add("PHP sorunu: " + (reason.isEmpty() ? "neden bildirilmedi" : reason));
                if (!degraded) {
                    degraded = true;
                    status = "PHP yeniden başlatılıyor…";
                    notifyStatus(status);
                }
                break;
            case "STOPPING":
                Diagnostics.add("Motor durduruluyor");
                break;
            case "STOPPED":
                Diagnostics.add("Motor durdu");
                break;
            case "STARTING":
                Diagnostics.add("Motor başlatılıyor");
                break;
            default:
                break;
        }
    }

    /** Her başlatmada yeniden yazılır; eski soket ve günlük silinir. */
    /** P4: SQLite klasörü (uygulamaya özel; site klasörünün dışında). */
    static File databaseDir(android.content.Context context) { return new File(context.getFilesDir(), "databases"); }

    private static void writeFpmConfig(File dir, PerformanceProfile profile) throws IOException {
        writeFpmConfig(dir, profile, "/" + ENGINE_DIR, "/tmp/sessions");
    }

    /** P5: ek siteler için aynı yapılandırma; motor klasörü ve oturum klasörü (PRoot içi yollar) site başınadır. */
    static void writeFpmConfig(File dir, PerformanceProfile profile, String guest, String sessionPath) throws IOException {
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("PHP-FPM klasörü oluşturulamadı");
        try {
            android.system.Os.chmod(dir.getPath(), 0700);
        } catch (android.system.ErrnoException error) {
            throw new IOException("PHP-FPM klasör izni ayarlanamadı");
        }
        new File(dir, "fpm.sock").delete();
        new File(dir, "fpm-error.log").delete();
        String config = "[global]\n"
                + "daemonize = no\n"
                // PRoot içinde /proc/self/fd/2 yeniden açılamıyor; günlük dosyaya yazılır.
                + "error_log = " + guest + "/fpm-error.log\n"
                // FPM setsid() yapar; durdururken bu PID ile oturum grubu ayrıca öldürülür.
                + "pid = " + guest + "/fpm.pid\n"
                + "[www]\n"
                // -0 ile sahte root; gerçek Android root değil.
                + "user = root\n"
                + "group = root\n"
                + "listen = " + guest + "/fpm.sock\n"
                + "listen.mode = 0600\n"
                + "pm = static\n"
                + "pm.max_children = " + profile.phpWorkers + "\n"
                + "pm.max_requests = 500\n"
                + "request_terminate_timeout = 120s\n"
                + "catch_workers_output = yes\n"
                + "clear_env = yes\n"
                // P4: PHP sayfaları getenv('RWS_DB_DIR') ile SQLite klasörünü bulur.
                + "env[RWS_DB_DIR] = /db\n"
                + "security.limit_extensions = .php\n"
                + "php_admin_flag[display_errors] = off\n"
                + "php_value[session.save_path] = " + sessionPath + "\n"
                // Eski php -S (CLI) gibi süre sınırı yok; üst sınır request_terminate_timeout.
                + "php_value[max_execution_time] = 0\n";
        // Probe lives in the private runtime, outside the document root. The runner calls
        // it directly over the Unix FastCGI socket before serving HTTP. Never expose it as a URL.
        File probePending = new File(dir, "opcache-probe.php.pending");
        try (OutputStream out = new FileOutputStream(probePending)) {
            out.write(("<?php $s = function_exists('opcache_get_status') ? opcache_get_status(false) : false; "
                    + "echo is_array($s) && !empty($s['opcache_enabled']) ? 'active' : 'inactive';")
                    .getBytes(java.nio.charset.StandardCharsets.US_ASCII));
        }
        java.nio.file.Files.move(probePending.toPath(), new File(dir, "opcache-probe.php").toPath(),
                java.nio.file.StandardCopyOption.REPLACE_EXISTING, java.nio.file.StandardCopyOption.ATOMIC_MOVE);
        File pending = new File(dir, "fpm.conf.pending");
        try (OutputStream out = new FileOutputStream(pending)) {
            out.write(config.getBytes(java.nio.charset.StandardCharsets.UTF_8));
        }
        java.nio.file.Files.move(pending.toPath(), new File(dir, "fpm.conf").toPath(),
                java.nio.file.StandardCopyOption.REPLACE_EXISTING, java.nio.file.StandardCopyOption.ATOMIC_MOVE);
    }

    /** fpm.pid içindeki süreç gerçekten php-fpm ise tüm oturum grubunu öldürür (PID yeniden kullanımına karşı kontrol). */
    static void killFpm(File engineDir) {
        File pidFile = new File(engineDir, "fpm.pid");
        try {
            String text = new String(java.nio.file.Files.readAllBytes(pidFile.toPath()),
                    java.nio.charset.StandardCharsets.UTF_8).trim();
            int pid = Integer.parseInt(text);
            if (pid <= 1) return;
            byte[] cmdline = java.nio.file.Files.readAllBytes(new File("/proc/" + pid + "/cmdline").toPath());
            if (!new String(cmdline, java.nio.charset.StandardCharsets.ISO_8859_1).contains("php-fpm")) return;
            try { android.system.Os.kill(-pid, android.system.OsConstants.SIGKILL); } catch (android.system.ErrnoException ignored) {}
            try { android.system.Os.kill(pid, android.system.OsConstants.SIGKILL); } catch (android.system.ErrnoException ignored) {}
            Diagnostics.add("PHP-FPM durduruldu");
        } catch (IOException | NumberFormatException ignored) {
            // Dosya yok / okunamadı: durdurulacak FPM yok.
        } finally {
            pidFile.delete();
        }
    }

    private static int choosePort(int preferred) throws IOException {
        List<Integer> candidates = new ArrayList<>();
        candidates.add(preferred);
        for (int candidate = FIRST_PORT; candidate < FIRST_PORT + 10; candidate++) {
            if (candidate != preferred) candidates.add(candidate);
        }
        for (int candidate : candidates) {
            try (ServerSocket probe = new ServerSocket()) {
                probe.setReuseAddress(true);
                probe.bind(new InetSocketAddress("127.0.0.1", candidate));
                return candidate;
            } catch (java.net.BindException unavailable) {
                // Another server may already be running on this device.
            }
        }
        throw new IOException(preferred + " ve " + FIRST_PORT + "–" + (FIRST_PORT + 9) + " arası bağlantı noktaları dolu.");
    }

    @Override public synchronized void onDestroy() {
        // Durdur: yeniden deneme döngüsü bunu görür ve bir daha başlatmaz.
        cancelled = true;
        GameSync.foreground(this, false);
        notificationHandler.removeCallbacks(notificationRefresh);
        stopForeground(STOP_FOREGROUND_REMOVE);
        if (running == this) running = null;
        releaseCpuWakeLock();
        ExtraSites.stopAll(this);
        BackupScreen.stopTicker();
        TunnelManager.stop();
        Diagnostics.add("Sunucu hizmeti durdu");
        ready = false;
        if (active) status = "Sunucu durduruluyor…";
        // If startup is still reading the group marker, it will stop the group
        // itself as soon as that marker arrives. Do not kill the tracer alone.
        stopGroup();
        super.onDestroy();
    }

    private void stopGroup() {
        // Önce PHP-FPM: kendi oturumunda çalıştığı için grup öldürmesine dahil değil.
        if (engine) killFpm(new File(RuntimeFiles.runtime(this), ENGINE_DIR));
        if (serverGroup <= 1) return;
        int group = serverGroup;
        serverGroup = 0;
        try {
            android.system.Os.kill(-group, android.system.OsConstants.SIGKILL);
            Diagnostics.add("PHP işlem grubu durduruldu");
        } catch (android.system.ErrnoException error) {
            if (error.errno != android.system.OsConstants.ESRCH) {
                Diagnostics.add("PHP işlem grubu durdurma hatası: " + error.errno);
                if (process != null) process.destroyForcibly();
            }
        }
    }
}
