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
    private Process process;
    private int serverGroup;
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
            List<String> command = new ArrayList<>(Arrays.asList(libs + "/libproot.so", "-0", "--kill-on-exit",
                    "-r", RuntimeFiles.runtime(this).getPath(), "-w", "/site",
                    "-b", "/dev", "-b", "/proc", "-b", site.getPath()+":/site",
                    "/usr/bin/php84", "-d", "display_errors=0",
                    "-d", "session.save_path=/tmp/sessions", "-S", "127.0.0.1:" + port, "-t", "/site", "/router.php"));
            // Start a new session so all forked PHP workers belong to a private group.
            // The shell reports its real PID before exec; it becomes the group leader.
            command.add(0, libs + "/libwebserver_runner.so");
            command.addAll(0, Arrays.asList("/system/bin/toybox", "setsid", "/system/bin/sh", "-c",
                    "printf 'AWS_GROUP=%s\\n' \"$$\"; exec \"$@\"", "aws-server"));
            ProcessBuilder builder = new ProcessBuilder(command).redirectErrorStream(true);
            builder.environment().put("PHP_CLI_SERVER_WORKERS", "4");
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
                    if (!ready && line.contains("Development Server") && line.contains("started")) {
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
