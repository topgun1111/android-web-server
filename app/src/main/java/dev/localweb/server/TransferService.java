package dev.localweb.server;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PowerManager;
import java.util.ArrayList;
import java.util.List;
import java.util.function.Supplier;

/**
 * GitHub/FTP aktarımı sürerken uygulamayı ön planda tutar. Bu hizmet olmadan Android, sunucu kapalıyken
 * arka plana alınan uygulamayı dondurur ve aktarım yarıda kalır. Son iş bitince kendini kapatır.
 */
public final class TransferService extends Service {
    private static final int NOTIFICATION_ID = 3;
    private static final String CHANNEL = "transfer", ACTION_STOP = "dev.localweb.server.STOP_TRANSFER";
    private static final long REFRESH_MS = 1000, WAKE_LIMIT_MS = 4 * 60 * 60 * 1000L;
    private static final Object LOCK = new Object();
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    // Aşağıdaki alanlar LOCK ile korunur.
    private static final List<Hold> HOLDS = new ArrayList<>();
    private static TransferService running;
    private static PowerManager.WakeLock wakeLock;

    private int lastStartId;
    private String shown;

    /** Süren tek bir iş; bitince (hata olsa da) close() çağrılmalıdır. */
    static final class Hold {
        private final String title, stopLabel;
        private final Supplier<String> progress;
        private final Runnable stop;
        private Hold(String title, Supplier<String> progress, String stopLabel, Runnable stop) {
            this.title = title; this.progress = progress; this.stopLabel = stopLabel; this.stop = stop;
        }
        void close() {
            synchronized (LOCK) {
                if (!HOLDS.remove(this) || !HOLDS.isEmpty()) return;
                if (wakeLock != null && wakeLock.isHeld()) wakeLock.release();
                wakeLock = null;
            }
            MAIN.post(TransferService::stopIfIdle);
        }
    }

    /** stop null ise bildirimde durdurma düğmesi olmaz. */
    static Hold begin(Context context, String title, Supplier<String> progress, String stopLabel, Runnable stop) {
        Context app = context.getApplicationContext();
        Hold hold = new Hold(title, progress, stopLabel, stop);
        synchronized (LOCK) {
            HOLDS.add(hold);
            try {
                if (wakeLock == null) {
                    wakeLock = app.getSystemService(PowerManager.class)
                            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "RustWebServer:Transfer");
                    wakeLock.setReferenceCounted(false);
                }
                wakeLock.acquire(WAKE_LIMIT_MS);
            } catch (RuntimeException unavailable) {
                wakeLock = null;
            }
            if (running == null) {
                try { app.startForegroundService(new Intent(app, TransferService.class)); }
                catch (RuntimeException refused) {
                    // Android 12+ arka plandan başlatmaya izin vermez; sunucu açıksa onun hizmeti zaten korur.
                    if (!WebService.active) Diagnostics.add("Aktarım arka plan koruması başlatılamadı");
                }
            }
        }
        return hold;
    }

    private final Runnable refresh = new Runnable() {
        @Override public void run() {
            synchronized (LOCK) { if (running != TransferService.this) return; }
            Notification next = notification(false);
            if (next != null) getSystemService(NotificationManager.class).notify(NOTIFICATION_ID, next);
            MAIN.postDelayed(this, REFRESH_MS);
        }
    };

    @Override public IBinder onBind(Intent intent) { return null; }

    @Override public int onStartCommand(Intent intent, int flags, int id) {
        lastStartId = id;
        boolean stop = intent != null && ACTION_STOP.equals(intent.getAction());
        List<Hold> current;
        synchronized (LOCK) { current = new ArrayList<>(HOLDS); }
        if (stop && current.isEmpty()) {
            // Düğmeye iş biterken basıldı; durdurulacak bir şey kalmadı.
            stopSelf(id);
            return START_NOT_STICKY;
        }
        getSystemService(NotificationManager.class).createNotificationChannel(
                new NotificationChannel(CHANNEL, "Eşitleme ve aktarım", NotificationManager.IMPORTANCE_LOW));
        // İş bu arada bitmiş olsa bile önce çağrılmalı; yoksa Android uygulamayı çökertir.
        startForeground(NOTIFICATION_ID, notification(true));
        synchronized (LOCK) { running = this; }
        if (stop) for (Hold hold : current) if (hold.stop != null) hold.stop.run();
        MAIN.removeCallbacks(refresh);
        MAIN.postDelayed(refresh, REFRESH_MS);
        stopIfIdle();
        return START_NOT_STICKY;
    }

    private static void stopIfIdle() {
        synchronized (LOCK) {
            TransferService service = running;
            if (service == null || !HOLDS.isEmpty()) return;
            running = null;
            MAIN.removeCallbacks(service.refresh);
            service.stopForeground(STOP_FOREGROUND_REMOVE);
            // Numara verilir: bu arada istenen yeni bir başlatma iptal edilmez.
            service.stopSelf(service.lastStartId);
        }
    }

    /** Metin değişmediyse ve zorunlu değilse null döner. */
    private Notification notification(boolean force) {
        Hold hold;
        synchronized (LOCK) { hold = HOLDS.isEmpty() ? null : HOLDS.get(HOLDS.size() - 1); }
        String title = hold == null ? "Aktarım tamamlandı" : hold.title;
        String text = hold == null ? "" : hold.progress.get();
        String snapshot = title + "\n" + text;
        if (!force && snapshot.equals(shown)) return null;
        shown = snapshot;
        PendingIntent open = PendingIntent.getActivity(this, 0,
                new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification.Builder builder = new Notification.Builder(this, CHANNEL)
                .setContentTitle(title)
                .setContentText(text)
                .setStyle(new Notification.BigTextStyle().bigText(text))
                .setSmallIcon(android.R.drawable.stat_sys_download)
                .setContentIntent(open)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setProgress(0, 0, hold != null)
                .setCategory(Notification.CATEGORY_PROGRESS);
        if (hold != null && hold.stop != null) {
            PendingIntent stop = PendingIntent.getService(this, 1,
                    new Intent(this, TransferService.class).setAction(ACTION_STOP),
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
            builder.addAction(new Notification.Action.Builder(null, hold.stopLabel, stop).build());
        }
        if (Build.VERSION.SDK_INT >= 31)
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE);
        return builder.build();
    }

    @Override public void onDestroy() {
        MAIN.removeCallbacks(refresh);
        synchronized (LOCK) { if (running == this) running = null; }
        super.onDestroy();
    }
}
