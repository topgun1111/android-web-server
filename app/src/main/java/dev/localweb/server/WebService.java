package dev.localweb.server;

import android.app.*;
import android.content.Intent;
import android.os.IBinder;
import java.io.*;
import java.util.*;

public final class WebService extends Service {
    static final int PORT = 8080;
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
                .setContentText("http://127.0.0.1:" + PORT).setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(open).setOngoing(true).build());
        WORK.execute(() -> runServer(id));
        return START_NOT_STICKY;
    }

    private void runServer(int id) {
        try {
            RuntimeFiles.prepare(this);
            File site = RuntimeFiles.site(this);
            if (!site.isDirectory()) throw new IOException("Önce site ZIP dosyasını aktarın.");
            String libs = getApplicationInfo().nativeLibraryDir;
            List<String> command = new ArrayList<>(Arrays.asList(libs + "/libproot.so", "-0", "--kill-on-exit",
                    "-r", RuntimeFiles.runtime(this).getPath(), "-w", "/site",
                    "-b", "/dev", "-b", "/proc", "-b", site.getPath()+":/site",
                    "/usr/bin/php84", "-d", "display_errors=0",
                    "-d", "session.save_path=/tmp/sessions", "-S", "127.0.0.1:" + PORT, "-t", "/site", "/router.php"));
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
                    status = line;
                }
            }
            if (!cancelled && process.waitFor() == 0) status = "Sunucu kapalı";
        } catch (Exception error) {
            if (!cancelled) status = "Sunucu hatası: " + error.getMessage();
        } finally {
            if (!cancelled) { active = false; stopSelf(id); }
        }
    }

    @Override public synchronized void onDestroy() {
        cancelled = true;
        if (process != null) process.destroyForcibly();
        if (active) status = "Sunucu kapalı";
        active = false;
        super.onDestroy();
    }
}
