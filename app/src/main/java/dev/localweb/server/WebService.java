package dev.localweb.server;

import android.app.*;
import android.content.Intent;
import android.os.IBinder;
import java.io.*;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.util.*;

public final class WebService extends Service {
    private static final int FIRST_PORT = 8080;
    static volatile int port;
    static volatile boolean ready;
    static volatile boolean active;
    static volatile String status = "Sunucu kapalı";
    private static final java.util.concurrent.ExecutorService WORK = java.util.concurrent.Executors.newSingleThreadExecutor();
    private Process process;
    private volatile boolean cancelled;

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public synchronized int onStartCommand(Intent intent, int flags, int id) {
        if (active) return START_NOT_STICKY;
        active = true;
        status = "PHP hazırlanıyor…";
        NotificationManager manager = getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel("server", "Web sunucusu", NotificationManager.IMPORTANCE_LOW));
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
        startForeground(1, new Notification.Builder(this, "server").setContentTitle("Android Web Server")
                .setContentText("PHP hazırlanıyor…").setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(open).setOngoing(true).build());
        WORK.execute(() -> runServer(id));
        return START_NOT_STICKY;
    }

    private void runServer(int id) {
        try {
            RuntimeFiles.prepare(this);
            File site = RuntimeFiles.site(this);
            if (!site.isDirectory()) throw new IOException("Önce site ZIP dosyasını aktarın.");
            port = choosePort();
            String libs = getApplicationInfo().nativeLibraryDir;
            List<String> command = new ArrayList<>(Arrays.asList(libs + "/libproot.so", "-0", "--kill-on-exit",
                    "-r", RuntimeFiles.runtime(this).getPath(), "-w", "/site",
                    "-b", "/dev", "-b", "/proc", "-b", site.getPath()+":/site",
                    "/usr/bin/php84", "-d", "display_errors=0",
                    "-d", "session.save_path=/tmp/sessions", "-S", "127.0.0.1:" + port, "-t", "/site", "/router.php"));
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
                    if (!ready && line.contains("Development Server") && line.contains("started")) {
                        ready = true;
                        status = "Sunucu hazır: http://127.0.0.1:" + port;
                        NotificationManager manager = getSystemService(NotificationManager.class);
                        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE);
                        manager.notify(1, new Notification.Builder(this, "server").setContentTitle("Android Web Server")
                                .setContentText(status).setSmallIcon(android.R.drawable.stat_notify_sync)
                                .setContentIntent(open).setOngoing(true).build());
                    } else if (line.contains("[AWS] POST")) {
                        status = line.substring(line.indexOf("[AWS] POST") + 6);
                    } else if (!ready || line.contains("PHP Fatal error")) {
                        status = line;
                    }
                }
            }
            if (!cancelled && process.waitFor() == 0) status = "Sunucu kapalı";
        } catch (Exception error) {
            if (!cancelled) status = "Sunucu hatası: " + error.getMessage();
        } finally {
            ready = false;
            if (!cancelled) { active = false; stopSelf(id); }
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
        throw new IOException("8080–8089 arası bağlantı noktaları dolu.");
    }

    @Override public synchronized void onDestroy() {
        cancelled = true;
        ready = false;
        if (process != null) process.destroyForcibly();
        if (active) status = "Sunucu kapalı";
        active = false;
        super.onDestroy();
    }
}
