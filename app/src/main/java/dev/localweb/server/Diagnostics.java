package dev.localweb.server;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.os.Build;
import java.io.File;
import java.text.SimpleDateFormat;
import java.util.ArrayDeque;
import java.util.Date;
import java.util.Locale;

final class Diagnostics {
    private static final int MAX_EVENTS = 150;
    private static final ArrayDeque<String> events = new ArrayDeque<>();

    private Diagnostics() {}

    static synchronized void add(String event) {
        if (events.size() >= MAX_EVENTS) events.removeFirst();
        String time = new SimpleDateFormat("HH:mm:ss.SSS", Locale.ROOT).format(new Date());
        events.addLast(time + "  " + event);
    }

    static synchronized String report(Context context) {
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
