package dev.localweb.server;

import android.app.AlertDialog;
import android.os.Handler;
import android.os.Looper;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * P4.3 Veritabanı ekranı: SQLite dosyalarının listesi, yedek alma ve son yedeği geri yükleme.
 * Tüm işi çalıştırıcının test edilmiş `--db` komutu yapar (ağ portu yok); bu sınıf yalnızca gösterir.
 * Klasör uygulamaya özeldir ve site klasörünün dışındadır; PHP sayfaları yolu getenv('RWS_DB_DIR') ile bulur.
 */
final class DatabaseScreen {
    private static final int MAX_OUTPUT = 64 * 1024;

    private final MainActivity activity;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private TextView summary;

    DatabaseScreen(MainActivity activity) { this.activity = activity; }

    private static File dir(MainActivity activity) { return WebService.databaseDir(activity); }

    /** Yedeklerin durduğu klasör (uygulamaya özel dış depolama; yoksa iç depolama). */
    private File backups() {
        File base = activity.getExternalFilesDir(null);
        return new File(base != null ? base : activity.getFilesDir(), "db-backups");
    }

    /** Çalıştırıcıyı `--db <klasör> ...` ile çalıştırır; çıktıyı döndürür, hata varsa mesajıyla IOException. */
    private static String run(MainActivity activity, String... args) throws IOException, InterruptedException {
        List<String> command = new ArrayList<>();
        command.add(activity.getApplicationInfo().nativeLibraryDir + "/libwebserver_runner.so");
        command.add("--db");
        command.add(dir(activity).getPath());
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

    void open() {
        summary = new TextView(activity);
        summary.setTypeface(android.graphics.Typeface.MONOSPACE);
        summary.setTextIsSelectable(true);
        summary.setPadding(24, 16, 24, 16);
        summary.setText("Yükleniyor…");
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(summary);
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle("Veritabanı")
                .setView(scroll)
                .setNeutralButton("Yedekle", null)
                .setPositiveButton("Son yedeği geri yükle", null)
                .setNegativeButton("Kapat", null)
                .create();
        dialog.show();
        // Düğmeler pencereyi kapatmasın.
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(view -> backup());
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> confirmRestore());
        refresh();
    }

    private void refresh() {
        worker.execute(() -> {
            String text;
            try {
                StringBuilder out = new StringBuilder();
                String list = run(activity, "list");
                if (list.trim().isEmpty()) out.append("Henüz veritabanı yok.\n");
                for (String line : list.split("\n")) {
                    String[] c = line.split("\t");
                    if (c.length < 4) continue;
                    out.append(c[0]).append("  ").append(kb(c[1]));
                    if (!"0".equals(c[2])) out.append(" (+WAL ").append(kb(c[2])).append(')');
                    if (!"ok".equals(c[3])) out.append("  ⚠ SQLite dosyası değil");
                    out.append('\n');
                }
                out.append("\nSayfalarınız dosyayı getenv('RWS_DB_DIR') klasöründe açar (PDO SQLite).\n")
                        .append("Klasör site dışındadır; internetten indirilemez.\n")
                        .append("Yedek klasörü:\n").append(backups().getPath());
                text = out.toString();
            } catch (Exception error) {
                text = "Veritabanı bilgisi okunamadı.";
            }
            final String shown = text;
            handler.post(() -> { if (summary != null) summary.setText(shown); });
        });
    }

    private static String kb(String bytes) {
        try {
            long n = Long.parseLong(bytes);
            return n >= 1024 ? String.format(Locale.US, "%.1f KB", n / 1024.0) : n + " B";
        } catch (NumberFormatException error) { return bytes + " B"; }
    }

    private void backup() {
        String name = "yedek-" + new SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(new Date());
        File target = new File(backups(), name);
        worker.execute(() -> {
            String message;
            try {
                String count = run(activity, "backup", target.getPath()).trim();
                message = count + " veritabanı yedeklendi.";
            } catch (Exception error) {
                message = "Yedek alınamadı: " + shortMessage(error);
            }
            final String shown = message;
            handler.post(() -> { Toast.makeText(activity, shown, Toast.LENGTH_LONG).show(); refresh(); });
        });
    }

    private File latestBackup() {
        File[] all = backups().listFiles(File::isDirectory);
        if (all == null) return null;
        File best = null;
        for (File f : all) {
            if (new File(f, "MANIFEST.tsv").isFile() && (best == null || f.getName().compareTo(best.getName()) > 0)) best = f;
        }
        return best;
    }

    private void confirmRestore() {
        File latest = latestBackup();
        if (latest == null) {
            Toast.makeText(activity, "Geri yüklenecek yedek yok.", Toast.LENGTH_LONG).show();
            return;
        }
        new AlertDialog.Builder(activity)
                .setTitle("Geri yükle")
                .setMessage(latest.getName() + " yedeği geri yüklenecek. Şimdiki veritabanları "
                        + "'.before-restore' adıyla saklanır. Önce sunucuyu durdurmanız önerilir.")
                .setPositiveButton("Geri yükle", (d, w) -> restore(latest))
                .setNegativeButton("Vazgeç", null)
                .show();
    }

    private void restore(File backup) {
        worker.execute(() -> {
            String message;
            try {
                String count = run(activity, "restore", backup.getPath()).trim();
                message = count + " veritabanı geri yüklendi.";
            } catch (Exception error) {
                message = "Geri yüklenemedi (sunucu çalışıyorsa durdurup yeniden deneyin): " + shortMessage(error);
            }
            final String shown = message;
            handler.post(() -> { Toast.makeText(activity, shown, Toast.LENGTH_LONG).show(); refresh(); });
        });
    }

    private static String shortMessage(Exception error) {
        String m = error.getMessage();
        return m == null || m.isEmpty() ? "bilinmeyen hata" : m.substring(0, Math.min(m.length(), 160));
    }
}
