package dev.localweb.server;

import android.app.*;
import android.content.Intent;
import android.os.IBinder;
import java.io.*;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.util.*;

public final class WebService extends Service {
    static final int FIRST_PORT = 8090;
    static volatile int port;
    static volatile boolean ready;
    static volatile boolean active;
    static volatile String status = "Sunucu kapalı";
    private static final java.util.concurrent.ExecutorService WORK = java.util.concurrent.Executors.newSingleThreadExecutor();
    /** PRoot içindeki motor klasörü (fpm.conf, soket, günlük). */
    private static final String ENGINE_DIR = "tmp/aws-engine";
    private static final int FPM_WORKERS = 4;
    private Process process;
    private int serverGroup;
    private boolean engine;
    private volatile boolean cancelled;

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public synchronized int onStartCommand(Intent intent, int flags, int id) {
        if (active) return START_NOT_STICKY;
        active = true;
        port = 0;
        status = "PHP hazırlanıyor…";
        Diagnostics.add("Sunucuyu başlatma isteği");
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel("server", getString(R.string.app_name), NotificationManager.IMPORTANCE_LOW));
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        startForeground(1, new Notification.Builder(this, "server").setContentTitle(getString(R.string.app_name))
                .setContentText("PHP hazırlanıyor…").setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(open).setOngoing(true).build());
        WORK.execute(() -> runServer(id));
        return START_NOT_STICKY;
    }

    private void runServer(int id) {
        try {
            RuntimeFiles.prepare(this);
            RuntimeFiles.requireExternal(this);
            File site = RuntimeFiles.site(this);
            if (!site.isDirectory()) throw new IOException("Önce site ZIP dosyasını aktarın.");
            port = choosePort();
            Diagnostics.add("Yerel port seçildi: " + port);
            String libs = getApplicationInfo().nativeLibraryDir;
            File runtime = RuntimeFiles.runtime(this);
            List<String> proot = Arrays.asList(libs + "/libproot.so", "-0", "--kill-on-exit",
                    "-r", runtime.getPath(), "-w", "/site",
                    "-b", "/dev", "-b", "/proc", "-b", site.getPath()+":/site");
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
                writeFpmConfig(engineDir);
                command.addAll(Arrays.asList(libs + "/libwebserver_runner.so", "--engine",
                        "--listen", "127.0.0.1:" + port, "--site", site.getPath(), "--php-root", "/site",
                        "--fpm-socket", socket.getPath(), "--fpm-log", new File(engineDir, "fpm-error.log").getPath(),
                        "--fpm-pid", new File(engineDir, "fpm.pid").getPath(),
                        "--workers", String.valueOf(FPM_WORKERS), "--exit-on-stdin-eof", "--"));
                command.addAll(proot);
                command.addAll(Arrays.asList("/usr/sbin/php-fpm84", "-F", "-R", "-y", "/" + ENGINE_DIR + "/fpm.conf"));
                Diagnostics.add("Rust HTTP motoru + PHP-FPM başlatılıyor");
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
                if (cancelled) return;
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
                    if (line.equals("AWS_RUST_RUNNER=started")) {
                        android.util.Log.i("LocalWebServer", "Rust PHP runner started");
                        continue;
                    }
                    if (!ready && (engine ? line.equals("AWS_RUST_HTTP=ready")
                            : line.contains("Development Server") && line.contains("started"))) {
                        ready = true;
                        status = "Sunucu hazır: http://127.0.0.1:" + port;
                        Diagnostics.add("PHP dinlemeye başladı");
                        NotificationManager manager = getSystemService(NotificationManager.class);
                        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
                        manager.notify(1, new Notification.Builder(this, "server").setContentTitle(getString(R.string.app_name))
                                .setContentText(status).setSmallIcon(android.R.drawable.stat_notify_sync)
                                .setContentIntent(open).setOngoing(true).build());
                    } else if (line.contains("[AWS] ")) {
                        String event = line.substring(line.indexOf("[AWS] ") + 6);
                        if (event.matches("(GET|HEAD|POST|OTHER) (portal|php|static) (başladı #[0-9a-f]+|HTTP [0-9]{3} · [0-9]+ ms #[0-9a-f]+)")) {
                            Diagnostics.add(event);
                            if (event.startsWith("POST ")) status = event;
                        }
                    } else if (!ready || line.contains("PHP Fatal error")) {
                        status = line;
                        if (line.contains("PHP Fatal error")) Diagnostics.add("PHP ölümcül hata bildirdi");
                    }
                }
            }
            if (!cancelled) {
                int exitCode = process.waitFor();
                Diagnostics.add("PHP işlem çıkış kodu: " + exitCode);
                if (exitCode == 0) status = "Sunucu kapalı";
            }
        } catch (Exception error) {
            if (!cancelled) {
                status = "Sunucu hatası: " + error.getMessage();
                Diagnostics.add("Başlatma hatası: " + error.getClass().getSimpleName());
            }
        } finally {
            TunnelManager.stop();
            synchronized (this) {
                // Clean up workers even if the parent exits unexpectedly.
                stopGroup();
            }
            ready = false;
            port = 0;
            if (cancelled) status = "Sunucu kapalı";
            active = false;
            if (!cancelled) stopSelf(id);
        }
    }

    /** Her başlatmada yeniden yazılır; eski soket ve günlük silinir. */
    private static void writeFpmConfig(File dir) throws IOException {
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("PHP-FPM klasörü oluşturulamadı");
        try {
            android.system.Os.chmod(dir.getPath(), 0700);
        } catch (android.system.ErrnoException error) {
            throw new IOException("PHP-FPM klasör izni ayarlanamadı");
        }
        new File(dir, "fpm.sock").delete();
        new File(dir, "fpm-error.log").delete();
        String guest = "/" + ENGINE_DIR;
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
                + "pm.max_children = " + FPM_WORKERS + "\n"
                + "pm.max_requests = 500\n"
                + "request_terminate_timeout = 120s\n"
                + "catch_workers_output = yes\n"
                + "clear_env = yes\n"
                + "security.limit_extensions = .php\n"
                + "php_admin_flag[display_errors] = off\n"
                + "php_value[session.save_path] = /tmp/sessions\n"
                // Eski php -S (CLI) gibi süre sınırı yok; üst sınır request_terminate_timeout.
                + "php_value[max_execution_time] = 0\n";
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

    private static int choosePort() throws IOException {
        for (int candidate = FIRST_PORT; candidate < FIRST_PORT + 10; candidate++) {
            try (ServerSocket probe = new ServerSocket()) {
                probe.setReuseAddress(true);
                probe.bind(new InetSocketAddress("127.0.0.1", candidate));
                return candidate;
            } catch (java.net.BindException unavailable) {
                // Another server may already be running on this device.
            }
        }
        throw new IOException(FIRST_PORT + "–" + (FIRST_PORT + 9) + " arası bağlantı noktaları dolu.");
    }

    @Override public synchronized void onDestroy() {
        cancelled = true;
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
