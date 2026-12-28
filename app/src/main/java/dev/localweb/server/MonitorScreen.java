package dev.localweb.server;

import android.app.AlertDialog;
import android.content.Context;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * P3.3 İzleme ekranı. Sayılar çalıştırıcının yazdığı telemetry.json dosyasından gelir (ağ uç noktası yok);
 * günlükler ve dışa aktarma çalıştırıcının test edilmiş `--logs` komutuyla yapılır (maskeleme orada).
 * Ekran kapalıyken (uygulama arka planda ya da pencere kapalı) yoklama durur.
 */
final class MonitorScreen {
    /** Dosya bu süreden eskiyse sunucu yanıt vermiyor sayılır. */
    private static final long STALE_SECONDS = 15;
    private static final long POLL_MS = 2000;
    private static final int PAGE = 100;
    private static final int MAX_OUTPUT = 512 * 1024;

    private final MainActivity activity;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private TextView summary;
    private boolean showing;
    private boolean paused;

    MonitorScreen(MainActivity activity) { this.activity = activity; }

    /** Çalıştırıcıya verilen uygulama-özel durum klasörü (site klasörünün dışında). */
    static File stateDir(Context context) { return new File(context.getFilesDir(), "monitor"); }

    private final Runnable poll = new Runnable() {
        @Override public void run() {
            if (!showing || paused) return;
            refresh();
            handler.postDelayed(this, POLL_MS);
        }
    };

    void onActivityPaused() { paused = true; handler.removeCallbacks(poll); }

    void onActivityResumed() {
        paused = false;
        if (showing) { handler.removeCallbacks(poll); handler.post(poll); }
    }

    void open() {
        summary = new TextView(activity);
        summary.setTypeface(android.graphics.Typeface.MONOSPACE);
        summary.setTextIsSelectable(true);
        summary.setPadding(24, 16, 24, 16);
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(summary);
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle("İzleme")
                .setView(scroll)
                .setNeutralButton("Günlükler", null)
                .setPositiveButton("Dışa aktar", null)
                .setNegativeButton("Kapat", null)
                .create();
        dialog.setOnDismissListener(d -> { showing = false; handler.removeCallbacks(poll); });
        showing = true;
        paused = false;
        dialog.show();
        // Düğmeler pencereyi kapatmasın.
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(view -> showLogs());
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> chooseExport());
        handler.removeCallbacks(poll);
        handler.post(poll);
    }

    /** Google botu penceresi: son ziyaret ve bakılan sayfalar. */
    static void showGoogleVisits(MainActivity activity) {
        new Thread(() -> {
            String text = GoogleVisit.describe(GoogleVisit.read(WebService.googleVisitFile(activity)), System.currentTimeMillis());
            activity.runOnUiThread(() -> {
                if (activity.isFinishing() || activity.isDestroyed()) return;
                new AlertDialog.Builder(activity).setTitle("Google botu").setMessage(text).setPositiveButton("Kapat", null).show();
            });
        }, "google-visits").start();
    }

    private void refresh() {
        final File file = new File(stateDir(activity), "telemetry.json");
        worker.execute(() -> {
            String text;
            try { text = describe(readSmall(file)); }
            catch (IOException error) { text = "Veri yok: sunucu henüz başlatılmadı ya da izleme kapalı."; }
            catch (Exception error) { text = "Veri okunamadı."; }
            final String shown = text;
            handler.post(() -> { if (showing && summary != null) summary.setText(shown); });
        });
    }

    private static String readSmall(File file) throws IOException {
        try (InputStream in = new FileInputStream(file)) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buffer = new byte[4096];
            int n;
            while ((n = in.read(buffer)) > 0 && out.size() < 64 * 1024) out.write(buffer, 0, n);
            return out.toString("UTF-8");
        }
    }

    /** `null` (JSON) = veri yok; sıfır ile karıştırılmaz. */
    private static String ms(JSONObject stats, String key) {
        return stats.isNull(key) ? "veri yok" : stats.optLong(key) + " ms";
    }

    static String describe(String json) throws Exception {
        JSONObject root = new JSONObject(json);
        JSONObject stats = root.getJSONObject("stats");
        long age = System.currentTimeMillis() / 1000 - root.optLong("written_unix");
        boolean running = root.optBoolean("running");
        StringBuilder out = new StringBuilder();
        if (!running) out.append("Sunucu durdu; son değerler gösteriliyor.\n\n");
        else if (age > STALE_SECONDS) out.append("Veri eski (").append(age).append(" sn): sunucu yanıt vermiyor olabilir.\n\n");
        String reason = root.optString("state_reason");
        out.append("Durum: ").append(root.optString("state", "?"));
        if (!reason.isEmpty()) out.append(" (").append(reason).append(')');
        out.append('\n');
        out.append("Çalışma süresi: ").append(duration(stats.optLong("uptime_secs"))).append('\n');
        out.append(String.format(Locale.US, "Aktif istek: %d · Toplam: %d%n",
                stats.optLong("active_requests"), stats.optLong("requests_finished")));
        JSONObject status = stats.getJSONObject("status");
        out.append(String.format(Locale.US, "Yanıt: 2xx %d · 3xx %d · 4xx %d · 5xx %d%n",
                status.optLong("2xx"), status.optLong("3xx"), status.optLong("4xx"), status.optLong("5xx")));
        JSONObject kind = stats.getJSONObject("kind");
        out.append(String.format(Locale.US, "Tür: statik %d · php %d · portal %d · diğer %d%n",
                kind.optLong("static"), kind.optLong("php"), kind.optLong("portal"), kind.optLong("other")));
        out.append(String.format(Locale.US, "İptal edilen: %d · Yavaş (≥1 sn): %d%n",
                stats.optLong("aborted"), stats.optLong("slow")));
        out.append(String.format(Locale.US, "Gecikme (son %d sn, %d istek): p50 %s · p95 %s%n",
                stats.optLong("window_secs"), stats.optLong("window_requests"), ms(stats, "p50_ms"), ms(stats, "p95_ms")));
        out.append("Gövde (sıkıştırma sonrası, motorun teslim ettiği): ")
                .append(bytes(stats.optLong("body_bytes_handed"))).append('\n');
        if (stats.optLong("dropped_samples") > 0)
            out.append("Atlanan ölçüm: ").append(stats.optLong("dropped_samples")).append('\n');
        if (root.isNull("logs")) {
            out.append("Günlük: kapalı\n");
        } else {
            JSONObject logs = root.getJSONObject("logs");
            if (logs.optBoolean("degraded"))
                out.append("Günlük: YAZILAMIYOR (disk dolu ya da klasör erişilemiyor), hata sayısı ")
                        .append(logs.optLong("write_errors")).append('\n');
            else out.append("Günlük: çalışıyor");
            if (!logs.optBoolean("degraded") && logs.optLong("dropped") > 0)
                out.append(" · atlanan satır ").append(logs.optLong("dropped"));
            if (!logs.optBoolean("degraded")) out.append('\n');
        }
        out.append("\nİstek sayıları gerçek yol, çerez ya da IP içermez. Ekran kapanınca yenileme durur.");
        return out.toString();
    }

    private static String duration(long secs) {
        if (secs >= 3600) return String.format(Locale.US, "%d sa %02d dk", secs / 3600, secs % 3600 / 60);
        if (secs >= 60) return String.format(Locale.US, "%d dk %02d sn", secs / 60, secs % 60);
        return secs + " sn";
    }

    private static String bytes(long n) {
        if (n >= 1 << 30) return String.format(Locale.US, "%.1f GB", n / (double) (1 << 30));
        if (n >= 1 << 20) return String.format(Locale.US, "%.1f MB", n / (double) (1 << 20));
        if (n >= 1 << 10) return String.format(Locale.US, "%.1f KB", n / (double) (1 << 10));
        return n + " B";
    }

    // ---- Günlükler (çalıştırıcının --logs komutu) ----

    /** Çalıştırıcıyı `--logs` ile çalıştırır; çıktıyı en çok MAX_OUTPUT bayt okur. */
    private static byte[] runLogs(Context context, String... args) throws IOException, InterruptedException {
        List<String> command = new ArrayList<>();
        command.add(context.getApplicationInfo().nativeLibraryDir + "/libwebserver_runner.so");
        command.add("--logs");
        command.add(stateDir(context).getPath());
        for (String arg : args) command.add(arg);
        Process process = new ProcessBuilder(command).redirectErrorStream(false).start();
        process.getOutputStream().close();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        try (InputStream in = process.getInputStream()) {
            byte[] buffer = new byte[8192];
            int n;
            while ((n = in.read(buffer)) > 0) {
                if (out.size() < MAX_OUTPUT) out.write(buffer, 0, Math.min(n, MAX_OUTPUT - out.size()));
            }
        }
        if (process.waitFor() != 0) throw new IOException("Günlük komutu başarısız.");
        return out.toByteArray();
    }

    private String filterCategory = "access";
    private String filterStatus = "0";
    private int skip;

    private void showLogs() {
        TextView view = new TextView(activity);
        view.setTypeface(android.graphics.Typeface.MONOSPACE);
        view.setTextSize(11);
        view.setTextIsSelectable(true);
        view.setPadding(16, 8, 16, 8);
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(view);
        LinearLayout box = new LinearLayout(activity);
        box.setOrientation(LinearLayout.VERTICAL);
        LinearLayout row = new LinearLayout(activity);
        String[][] filters = {{"Tümü", "access", "0"}, {"Hatalar", "access", "400"}, {"5xx", "access", "500"}, {"Servis", "service", "0"}};
        Runnable[] reload = new Runnable[1];
        for (String[] f : filters) {
            Button button = new Button(activity);
            button.setText(f[0]);
            button.setAllCaps(false);
            button.setOnClickListener(v -> { filterCategory = f[1]; filterStatus = f[2]; skip = 0; reload[0].run(); });
            row.addView(button, new LinearLayout.LayoutParams(0, -2, 1f));
        }
        box.addView(row);
        box.addView(scroll, new LinearLayout.LayoutParams(-1, 0, 1f));
        reload[0] = () -> {
            view.setText("Yükleniyor…");
            final String category = filterCategory, status = filterStatus;
            final int offset = skip;
            worker.execute(() -> {
                String text;
                try {
                    byte[] data = runLogs(activity, "tail", category, "--skip", String.valueOf(offset),
                            "--limit", String.valueOf(PAGE), "--min-status", status);
                    text = data.length == 0 ? "Kayıt yok." : new String(data, StandardCharsets.UTF_8);
                    if (category.equals("access"))
                        text = "UTC zaman\tkimlik\työntem\ttür\tdurum\tbayt\tms\tsonuç\n" + text;
                } catch (Exception error) { text = "Günlükler okunamadı."; }
                final String shown = text;
                handler.post(() -> view.setText(shown));
            });
        };
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle("Günlükler (en yeni " + PAGE + ")")
                .setView(box)
                .setNeutralButton("Daha eski", null)
                .setPositiveButton("Sil", null)
                .setNegativeButton("Kapat", null)
                .create();
        dialog.show();
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(v -> { skip += PAGE; reload[0].run(); });
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> confirmClear(reload[0]));
        reload[0].run();
    }

    private void confirmClear(Runnable after) {
        new AlertDialog.Builder(activity).setTitle("Günlükleri sil")
                .setMessage("Tüm istek ve servis günlükleri silinir. Bu geri alınamaz. FTP işlem günlüğü etkilenmez.")
                .setNegativeButton("İptal", null)
                .setPositiveButton("Sil", (d, w) -> worker.execute(() -> {
                    String result;
                    try { runLogs(activity, "clear"); result = "Günlükler silindi."; }
                    catch (Exception error) { result = "Günlükler silinemedi."; }
                    final String shown = result;
                    handler.post(() -> {
                        Toast.makeText(activity, shown, Toast.LENGTH_SHORT).show();
                        skip = 0;
                        after.run();
                    });
                })).show();
    }

    // ---- Dışa aktarma ----

    private void chooseExport() {
        android.content.Intent picker = new android.content.Intent(android.content.Intent.ACTION_CREATE_DOCUMENT)
                .addCategory(android.content.Intent.CATEGORY_OPENABLE).setType("text/plain")
                .putExtra(android.content.Intent.EXTRA_TITLE, "rust-web-server-gunlukler.txt");
        try { activity.startActivityForResult(picker, MainActivity.LOG_EXPORT); }
        catch (android.content.ActivityNotFoundException error) {
            Toast.makeText(activity, "Dosya seçici bulunamadı.", Toast.LENGTH_LONG).show();
        }
    }

    /** Seçilen dosyaya maskelenmiş günlükleri yazar (maskeleme çalıştırıcıda). */
    void export(Uri target) {
        worker.execute(() -> {
            String result;
            try {
                // Dışa aktarma büyük olabilir: okuma sınırı yok, doğrudan hedefe akıt.
                List<String> command = new ArrayList<>();
                command.add(activity.getApplicationInfo().nativeLibraryDir + "/libwebserver_runner.so");
                command.add("--logs");
                command.add(stateDir(activity).getPath());
                command.add("export");
                command.add("both");
                Process process = new ProcessBuilder(command).start();
                process.getOutputStream().close();
                try (InputStream in = process.getInputStream();
                     OutputStream out = activity.getContentResolver().openOutputStream(target, "wt")) {
                    if (out == null) throw new IOException("Hedef açılamadı.");
                    byte[] buffer = new byte[16 * 1024];
                    int n;
                    while ((n = in.read(buffer)) > 0) out.write(buffer, 0, n);
                }
                if (process.waitFor() != 0) throw new IOException("Dışa aktarma başarısız.");
                result = "Günlükler kaydedildi (gizli değerler maskelendi).";
            } catch (Exception error) { result = "Günlükler dışa aktarılamadı."; }
            final String shown = result;
            handler.post(() -> Toast.makeText(activity, shown, Toast.LENGTH_LONG).show());
        });
    }
}
