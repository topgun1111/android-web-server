package dev.localweb.server;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

/**
 * İsteğe bağlı: telefon açılınca yalnız yerel sunucuyu başlatır (varsayılan kapalı).
 * İnternet tüneli buradan asla başlatılmaz. Hizmet tipi specialUse; BOOT_COMPLETED
 * ön plan hizmeti başlatma muafiyeti bu tip için Android 15'te de geçerlidir.
 */
public final class BootReceiver extends BroadcastReceiver {
    static final String PREF = "startOnBoot";

    static boolean enabled(Context context) {
        return context.getSharedPreferences("server", Context.MODE_PRIVATE).getBoolean(PREF, false);
    }

    @Override public void onReceive(Context context, Intent intent) {
        if (!Intent.ACTION_BOOT_COMPLETED.equals(intent.getAction())) return;
        if (!enabled(context) || WebService.active) return;
        Diagnostics.init(context);
        if (!RuntimeFiles.site(context).isDirectory()) {
            Diagnostics.add("Açılışta başlatma atlandı: site yok");
            return;
        }
        Diagnostics.add("Telefon açıldı; yerel sunucu otomatik başlatılıyor");
        try {
            context.startForegroundService(new Intent(context, WebService.class));
        } catch (IllegalStateException notAllowed) {
            // Android/üretici izin vermediyse (ForegroundServiceStartNotAllowedException) dokunarak başlatma bildirimi.
            Diagnostics.add("Açılışta başlatmaya izin verilmedi; bildirim gösterildi");
            showTapToStart(context);
        }
    }

    static void showTapToStart(Context context) {
        NotificationManager manager = context.getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel("boot", "Açılışta başlatma", NotificationManager.IMPORTANCE_DEFAULT));
        Intent open = new Intent(context, MainActivity.class).putExtra(MainActivity.EXTRA_START_SERVER, true)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        PendingIntent tap = PendingIntent.getActivity(context, 2, open,
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        manager.notify(2, new Notification.Builder(context, "boot").setContentTitle(context.getString(R.string.app_name))
                .setContentText("Sunucuyu başlatmak için dokun").setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentIntent(tap).setAutoCancel(true).build());
    }
}
