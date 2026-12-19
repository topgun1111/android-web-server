package dev.localweb.server;

import android.app.AlertDialog;
import android.app.TimePickerDialog;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Date;
import java.util.List;
import java.util.Locale;
import java.util.TimeZone;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.ExecutorService;

/**
 * P7 Yedekleme ekranı: zamanlanmış yedek ayarları, durum, şimdi yedekle, yedek listesi, doğrulama ve deneme geri yükleme.
 * Asıl işi çalıştırıcının `--backup` komutu yapar. Otomatik yedek yalnız sunucu uygulaması çalışırken kontrol edilir
 * (WebService hazır olunca startTicker, durunca stopTicker). Wake lock, AlarmManager ve yeni izin yoktur.
 */
final class BackupScreen {
    private final MainActivity activity;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private boolean showing;
    private Switch enabledSwitch;
    private Button timeButton, runButton;
    private EditText keepField, destField;
    private TextView status, formError;
    private int hour = 3, minute = 0;

    BackupScreen(MainActivity activity) { this.activity = activity; }

    // ---- Çalıştırıcı komutu (WebService de kullanır) ----

    static File configDir(Context context) { return new File(context.getFilesDir(), "backup-config"); }

    /** `--backup <cfgDir> <komut> ...`; çıktıyı döndürür, hata varsa mesajıyla IOException. */
    static String cli(Context context, String... args) throws IOException, InterruptedException {
        File cfg = configDir(context);
        if (!cfg.isDirectory()) cfg.mkdirs();
        List<String> command = new ArrayList<>();
        command.add(context.getApplicationInfo().nativeLibraryDir + "/libwebserver_runner.so");
        command.add("--backup");
        command.add(cfg.getPath());
        command.addAll(Arrays.asList(args));
        Process process = new ProcessBuilder(command).redirectErrorStream(true).start();
        process.getOutputStream().close();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        try (InputStream in = process.getInputStream()) {
            byte[] buffer = new byte[4096];
            int n;
            while ((n = in.read(buffer)) > 0) if (out.size() < 64 * 1024) out.write(buffer, 0, Math.min(n, 64 * 1024 - out.size()));
        }
        String text = out.toString("UTF-8");
        if (process.waitFor() != 0) throw new IOException(text.trim());
        return text;
    }

    private static String offset() {
        return String.valueOf(TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 60000);
    }

    // ---- Otomatik kontrol (15 dakikada bir `tick`) ----

    private static ScheduledExecutorService ticker;
    private static long lastLoggedError;

    /** Ana sunucu hazır olunca çağrılır; tekrar çağrılması zararsız. Hata ana siteyi etkilemez. */
    static synchronized void startTicker(Context context) {
        try {
            if (ticker != null) return;
            final Context app = context.getApplicationContext();
            ticker = Executors.newSingleThreadScheduledExecutor(task -> {
                Thread thread = new Thread(task, "backup-tick");
                thread.setDaemon(true);
                return thread;
            });
            ticker.scheduleWithFixedDelay(() -> tickOnce(app), 5, 15 * 60, TimeUnit.SECONDS);
        } catch (Throwable ignored) { }
    }

    static synchronized void stopTicker() {
        try {
            if (ticker != null) ticker.shutdownNow();
        } catch (Throwable ignored) { }
        ticker = null;
    }

    private static void tickOnce(Context context) {
        try {
            if (!new File(configDir(context), "backup.tsv").isFile()) return; // hiç ayarlanmamış: bedava
            String out = cli(context, "tick", offset());
            String[] c = out.trim().split("\t", -1);
            if (c.length >= 3 && "last".equals(c[0]) && "error".equals(c[1])) {
                long when = parseLong(c[2]);
                if (when != lastLoggedError) {
                    lastLoggedError = when;
                    Diagnostics.add("Otomatik yedek başarısız: " + (c.length > 5 ? cut(c[5], 150) : "neden bildirilmedi"));
                }
            }
        } catch (Throwable ignored) { }
    }

    // ---- Ekran ----

    void open() {
        LinearLayout root = new LinearLayout(activity);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(24, 16, 24, 16);
        text(root, "Yedek; sitenin dosyalarını, veritabanlarını ve site listesini içerir. Geçici, oturum ve günlük dosyaları alınmaz. "
                + "Yedek, klasör başka yere taşınmadıkça bu telefondadır; telefon kaybolursa yedek de gider. "
                + "Otomatik yedek yalnız sunucu uygulaması çalışırken, saatten sonra ilk kontrolde (en çok 15 dk gecikmeyle) yapılır; "
                + "telefon kapalıysa açılıp sunucu başlayınca kaçan yedek tamamlanır.", false);
        enabledSwitch = new Switch(activity);
        enabledSwitch.setText("Otomatik yedekleme");
        root.addView(enabledSwitch);
        timeButton = new Button(activity);
        timeButton.setOnClickListener(view -> new TimePickerDialog(activity, (picker, h, m) -> {
            hour = h; minute = m; showTime();
        }, hour, minute, true).show());
        root.addView(timeButton);
        showTime();
        keepField = field(root, "Saklanacak yedek sayısı (1-60)", "7", InputType.TYPE_CLASS_NUMBER);
        destField = field(root, "Yedek klasörü (yol)", defaultDest(), InputType.TYPE_CLASS_TEXT);
        Button pick = new Button(activity);
        pick.setText("Klasör seç");
        pick.setOnClickListener(view -> pickFolder());
        root.addView(pick);
        text(root, "Yedek klasörü site klasörlerinin içinde olamaz.", false);
        Button save = new Button(activity);
        save.setText("Ayarları kaydet");
        save.setOnClickListener(view -> save());
        root.addView(save);
        formError = text(root, "", false);
        formError.setTextColor(0xFFB00020);
        status = text(root, "Yükleniyor…", false);
        runButton = new Button(activity);
        runButton.setText("Şimdi yedekle");
        runButton.setOnClickListener(view -> runNow());
        root.addView(runButton);
        Button backups = new Button(activity);
        backups.setText("Yedekleri göster");
        backups.setOnClickListener(view -> showBackups());
        root.addView(backups);
        Button history = new Button(activity);
        history.setText("Geçmiş");
        history.setOnClickListener(view -> showHistory());
        root.addView(history);
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(root);
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle("Yedekleme")
                .setView(scroll)
                .setNegativeButton("Kapat", null)
                .create();
        dialog.setOnDismissListener(d -> { showing = false; destField = null; formError = null; });
        dialog.show();
        showing = true;
        refresh();
    }

    private String defaultDest() {
        File base = activity.getExternalFilesDir(null);
        return new File(base != null ? base : activity.getFilesDir(), "backups").getPath();
    }

    private void showTime() {
        timeButton.setText(String.format(Locale.ROOT, "Yedekleme saati: %02d:%02d", hour, minute));
    }

    /** `show` çıktısını okur; form alanlarını ve durum bloğunu doldurur. */
    private void refresh() {
        worker.execute(() -> {
            String out;
            String problem = null;
            try {
                out = cli(activity, "show", offset());
            } catch (Exception error) {
                out = "";
                problem = message(error);
            }
            final String shown = out;
            final String failure = problem;
            handler.post(() -> { if (showing) apply(shown, failure); });
        });
    }

    private void apply(String out, String failure) {
        String next = "-";
        String[] last = null;
        for (String line : out.split("\n")) {
            String[] c = line.split("\t", -1);
            if (c.length >= 3 && "config".equals(c[0])) {
                if ("enabled".equals(c[1])) enabledSwitch.setChecked("1".equals(c[2].trim()));
                else if ("keep".equals(c[1])) keepField.setText(c[2].trim());
                else if ("dest".equals(c[1]) && !c[2].trim().isEmpty()) destField.setText(c[2].trim());
                else if ("time".equals(c[1])) {
                    String[] t = c[2].trim().split(":");
                    try { hour = Integer.parseInt(t[0]); minute = Integer.parseInt(t[1]); showTime(); } catch (Exception ignored) { }
                }
            } else if (c.length >= 2 && "next".equals(c[0])) {
                next = c[1].trim();
            } else if (c.length >= 2 && "last".equals(c[0])) {
                last = c;
            }
        }
        StringBuilder text = new StringBuilder();
        if (failure != null) text.append("Durum okunamadı: ").append(failure);
        else {
            text.append("Sonraki yedek: ").append(when(next));
            text.append(WebService.ready ? "" : "\n(Sunucu kapalı; otomatik yedek sunucu çalışınca yapılır.)");
            text.append("\nSon yedek: ");
            if (last == null || last.length < 2 || "none".equals(last[1])) text.append("henüz yok");
            else if ("ok".equals(last[1])) {
                text.append("başarılı, ").append(when(at(last, 2))).append(", ")
                        .append(size(at(last, 4))).append(" (").append(at(last, 3)).append(")");
            } else {
                text.append("başarısız, ").append(when(at(last, 2)));
            }
        }
        status.setText(text.toString());
        if (failure == null && last != null && last.length > 1 && "error".equals(last[1])) {
            status.append("\nSon hata: " + at(last, 5));
            android.text.Spannable span = (android.text.Spannable) android.text.Spannable.Factory.getInstance()
                    .newSpannable(status.getText());
            int from = span.toString().indexOf("\nSon hata: ");
            span.setSpan(new android.text.style.ForegroundColorSpan(0xFFB00020), from, span.length(), 0);
            status.setText(span);
        }
    }

    private void save() {
        final boolean enabled = enabledSwitch.isChecked();
        final String time = String.format(Locale.ROOT, "%02d:%02d", hour, minute);
        final String keepText = keepField.getText().toString().trim();
        final String dest = destField.getText().toString().trim();
        formError.setText("");
        int keep;
        try { keep = Integer.parseInt(keepText); } catch (NumberFormatException bad) { keep = 0; }
        if (keep < 1 || keep > 60) { formError.setText("Saklanacak yedek sayısı 1-60 arasında olmalı."); return; }
        if (dest.isEmpty()) { formError.setText("Yedek klasörünü yazın veya seçin."); return; }
        final int keepValue = keep;
        worker.execute(() -> {
            String problem = null;
            try {
                File data = ExtraSites.dataDir(activity);
                if (!data.isDirectory()) data.mkdirs();
                ExtraSites.init(activity); // sites.tsv yoksa oluşturur
                cli(activity, "set", enabled ? "1" : "0", time, String.valueOf(keepValue), dest,
                        ExtraSites.configDir(activity).getPath(), data.getPath(), WebService.databaseDir(activity).getPath());
            } catch (Exception error) {
                problem = message(error);
            }
            final String failure = problem;
            handler.post(() -> {
                if (!showing) return;
                if (failure != null) formError.setText("Kaydedilemedi: " + failure);
                else toast("Yedekleme ayarları kaydedildi.");
                refresh();
            });
        });
    }

    private void runNow() {
        runButton.setEnabled(false);
        status.setText("Yedek alınıyor… (birkaç dakika sürebilir)");
        worker.execute(() -> {
            String problem = null;
            try {
                cli(activity, "run", offset());
            } catch (Exception error) {
                problem = message(error);
            }
            final String failure = problem;
            handler.post(() -> {
                if (!showing) return;
                runButton.setEnabled(true);
                if (failure != null) toast("Yedek alınamadı: " + failure);
                refresh();
            });
        });
    }

    // ---- Yedek listesi, doğrulama, deneme geri yükleme ----

    private void showBackups() {
        final LinearLayout box = new LinearLayout(activity);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(24, 16, 24, 16);
        text(box, "Yükleniyor…", false);
        new AlertDialog.Builder(activity).setTitle("Yedekler").setView(scrollable(box))
                .setNegativeButton("Kapat", null).show();
        worker.execute(() -> {
            String out;
            String problem = null;
            try {
                out = cli(activity, "list");
            } catch (Exception error) {
                out = "";
                problem = message(error);
            }
            final String shown = out;
            final String failure = problem;
            handler.post(() -> {
                box.removeAllViews();
                if (failure != null) { text(box, "Liste okunamadı: " + failure, false); return; }
                int count = 0;
                for (String line : shown.split("\n")) {
                    String[] c = line.split("\t", -1);
                    if (c.length < 4 || !"backup".equals(c[0])) continue;
                    count++;
                    backupRow(box, c[1], size(c[2]) + " · " + when(c[3]));
                }
                if (count == 0) text(box, "Henüz yedek yok.", false);
                else text(box, "Eski yedekleri \"saklanacak yedek sayısı\" ayarı kendiliğinden siler; elle silme düğmesi yoktur.", false);
            });
        });
    }

    private void backupRow(LinearLayout box, String name, String details) {
        TextView title = text(box, name, true);
        title.setPadding(0, 20, 0, 0);
        text(box, details, false);
        LinearLayout buttons = new LinearLayout(activity);
        buttons.setOrientation(LinearLayout.HORIZONTAL);
        Button verify = new Button(activity);
        verify.setText("Doğrula");
        verify.setOnClickListener(view -> verify(name));
        Button restore = new Button(activity);
        restore.setText("Deneme geri yükleme");
        restore.setOnClickListener(view -> restoreTest(name));
        buttons.addView(verify);
        buttons.addView(restore);
        box.addView(buttons);
    }

    private void verify(String name) {
        toast("Doğrulanıyor…");
        worker.execute(() -> {
            String result;
            try {
                cli(activity, "verify", name);
                result = "Yedek sağlam: " + name;
            } catch (Exception error) {
                result = "Doğrulama başarısız: " + message(error);
            }
            final String shown = result;
            handler.post(() -> toast(shown));
        });
    }

    private void restoreTest(String name) {
        if (name.contains("/") || name.contains("\\") || name.startsWith(".")) { toast("Geçersiz yedek adı."); return; }
        toast("Deneme geri yükleme başladı…");
        worker.execute(() -> {
            String result;
            try {
                File target = new File(new File(activity.getFilesDir(), "restore-test"), name);
                if (target.exists()) RuntimeFiles.delete(target); // yalnız kendi deneme klasörümüz
                target.getParentFile().mkdirs();
                String out = cli(activity, "restore-to", name, target.getPath()).trim();
                result = "Deneme geri yükleme tamam (" + out + ").\nKlasör: " + target.getPath()
                        + "\nCANLI SİTEYE DOKUNULMADI.";
            } catch (Exception error) {
                result = "Deneme geri yükleme başarısız: " + message(error) + "\nCanlı siteye dokunulmadı.";
            }
            final String shown = result;
            handler.post(() -> new AlertDialog.Builder(activity).setTitle("Deneme geri yükleme")
                    .setMessage(shown).setPositiveButton("Tamam", null).show());
        });
    }

    private void showHistory() {
        worker.execute(() -> {
            String out;
            try {
                out = cli(activity, "history");
            } catch (Exception error) {
                out = "Geçmiş okunamadı: " + message(error);
            }
            final StringBuilder text = new StringBuilder();
            for (String line : out.split("\n")) {
                String[] c = line.split("\t", -1);
                if (c.length >= 3 && !line.startsWith("Geçmiş"))
                    text.append(when(c[0])).append("  ").append("ok".equals(c[1]) ? "başarılı" : "HATA").append("  ").append(c[2]).append('\n');
                else if (!line.trim().isEmpty()) text.append(line).append('\n');
            }
            if (text.length() == 0) text.append("Henüz kayıt yok.");
            handler.post(() -> {
                TextView view = new TextView(activity);
                view.setPadding(24, 16, 24, 16);
                view.setText(text.toString());
                view.setTextIsSelectable(true);
                new AlertDialog.Builder(activity).setTitle("Yedekleme geçmişi").setView(scrollable(view))
                        .setNegativeButton("Kapat", null).show();
            });
        });
    }

    // ---- Klasör seçici (SitesScreen ile aynı mantık) ----

    private void pickFolder() {
        if (!RuntimeFiles.externalAccess()) {
            formError.setText("Önce tüm dosyalara erişim izni gerekli: Ana ekranda \"Yerel klasör seç\" ile izin verin; ya da yolu elle yazın.");
            return;
        }
        try {
            activity.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), MainActivity.BACKUP_FOLDER);
        } catch (android.content.ActivityNotFoundException error) {
            formError.setText("Android klasör seçici bulunamadı; yolu elle yazın.");
        }
    }

    /** MainActivity seçici sonucunu buraya iletir; yolu forma yazar. */
    void folderPicked(Uri uri) {
        if (destField == null) return;
        try {
            if (uri == null || !"com.android.externalstorage.documents".equals(uri.getAuthority()))
                throw new IOException("Telefon veya SD kart üzerinde bir klasör seçin.");
            String docId = android.provider.DocumentsContract.getTreeDocumentId(uri);
            int separator = docId.indexOf(':');
            if (separator <= 0 || separator == docId.length() - 1) throw new IOException("Yedeklere ayrılmış bir alt klasör seçin.");
            String volumeId = docId.substring(0, separator);
            String relative = docId.substring(separator + 1);
            android.os.storage.StorageManager manager = activity.getSystemService(android.os.storage.StorageManager.class);
            File root = null;
            for (android.os.storage.StorageVolume volume : manager.getStorageVolumes()) {
                if (("primary".equalsIgnoreCase(volumeId) && volume.isPrimary()) || volumeId.equalsIgnoreCase(volume.getUuid())) {
                    root = volume.getDirectory();
                    break;
                }
            }
            if (root == null) throw new IOException("Depolama birimi bulunamadı.");
            File folder = new File(root.getCanonicalFile(), relative).getCanonicalFile();
            if (!folder.getPath().startsWith(root.getCanonicalPath() + File.separator)) throw new IOException("Klasör yolu geçersiz.");
            destField.setText(folder.getPath());
            if (formError != null) formError.setText("");
        } catch (Exception error) {
            if (formError != null) formError.setText(message(error));
        }
    }

    // ---- Yardımcılar ----

    private TextView text(LinearLayout parent, String value, boolean bold) {
        TextView view = new TextView(activity);
        view.setText(value);
        if (bold) view.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        parent.addView(view);
        return view;
    }

    private EditText field(LinearLayout parent, String hint, String value, int type) {
        EditText edit = new EditText(activity);
        edit.setSingleLine(true);
        edit.setInputType(type);
        edit.setHint(hint);
        edit.setText(value);
        parent.addView(edit);
        return edit;
    }

    private ScrollView scrollable(View content) {
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(content);
        return scroll;
    }

    private void toast(String text) { Toast.makeText(activity, text, Toast.LENGTH_LONG).show(); }

    private static String at(String[] c, int index) { return index < c.length ? c[index] : ""; }

    private static long parseLong(String value) {
        try { return Long.parseLong(value.trim()); } catch (NumberFormatException bad) { return 0; }
    }

    private static String cut(String value, int max) { return value.substring(0, Math.min(value.length(), max)); }

    /** Unix saniyesi (UTC) -> yerel tarih/saat; "-" ya da boşsa "yok". */
    private static String when(String seconds) {
        long value = parseLong(seconds);
        if (value <= 0) return "yok";
        return new SimpleDateFormat("dd.MM.yyyy HH:mm", Locale.ROOT).format(new Date(value * 1000));
    }

    private static String size(String bytes) {
        long value = parseLong(bytes);
        if (value >= 1024L * 1024) return String.format(Locale.ROOT, "%.1f MB", value / 1048576.0);
        return Math.max(1, value / 1024) + " KB";
    }

    private static String message(Exception error) {
        String m = error.getMessage();
        return m == null || m.isEmpty() ? "bilinmeyen hata" : m.substring(0, Math.min(m.length(), 200));
    }
}
