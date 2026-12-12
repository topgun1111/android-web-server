package dev.localweb.server;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.net.Uri;
import android.os.*;
import android.provider.Settings;
import android.view.View;
import android.widget.*;
import androidx.core.content.FileProvider;
import java.io.File;
import java.util.concurrent.Executors;
import java.util.concurrent.ExecutorService;

public final class MainActivity extends Activity {
    private static final int IMPORT = 7, ALLOW_INSTALL = 8, BACKUP = 9, RESTORE = 10;
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    private static volatile boolean busy;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private TextView status;
    private Button start, importSite, update, openSite, check, backups;
    private final Runnable refresh = new Runnable() {
        @Override public void run() {
            status.setText(WebService.status);
            status.setContentDescription(WebService.status);
            start.setText(WebService.active ? "Durdur" : "Başlat");
            start.setEnabled(!busy);
            importSite.setEnabled(!busy && !WebService.active);
            update.setEnabled(!busy);
            check.setEnabled(!busy);
            backups.setEnabled(!busy && !WebService.active);
            openSite.setEnabled(WebService.ready);
            handler.postDelayed(this, 500);
        }
    };

    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        int inset = (int)(24 * getResources().getDisplayMetrics().density);
        layout.setPadding(inset, inset, inset, inset);
        TextView title = new TextView(this);
        title.setText("Android Web Server");
        title.setTextSize(24);
        layout.addView(title);
        status = new TextView(this);
        status.setPadding(0, inset, 0, inset);
        layout.addView(status);
        importSite = add(layout, "Site ZIP’i aktar", view -> {
            Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/zip");
            startActivityForResult(picker, IMPORT);
        });
        start = add(layout, "Başlat", view -> {
            Intent service = new Intent(this, WebService.class);
            if (WebService.active) stopService(service); else {
                if (!RuntimeFiles.site(this).isDirectory()) { WebService.status = "Önce site ZIP dosyasını aktarın."; return; }
                startForegroundService(service);
            }
        });
        openSite = add(layout, "Tarayıcıda aç", view -> {
            if (!WebService.ready) return;
            String page = new File(RuntimeFiles.site(this), "portal.php").isFile() ? "/portal.php" : "/";
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("http://127.0.0.1:" + WebService.port + page)));
        });
        update = add(layout, "Güncelle", view -> runTask("Güncellemeler kontrol ediliyor…", () -> {
            File apk = Updates.download(this);
            if (apk == null) WebService.status = "Uygulama güncel.";
            else runOnUiThread(() -> requestInstall(apk));
        }));
        check = add(layout, "Bağlantıyı test et", view -> runTask("Bağlantı testi çalışıyor…", () -> {
            ConnectionCheck.run(this);
            WebService.status = "Bağlantı testi tamamlandı.";
            runOnUiThread(() -> {
                if (!isFinishing() && !isDestroyed()) showDiagnostics();
            });
        }));
        add(layout, "Tanılama", view -> showDiagnostics());
        add(layout, "Arka planda çalışma", view -> showBackground());
        backups = add(layout, "Site yedeği", view -> showBackups());
        add(layout, "HTTPS tüneli", view -> showTunnel());
        ScrollView screen = new ScrollView(this);
        screen.setFillViewport(true);
        screen.addView(layout);
        setContentView(screen);
        handler.post(refresh);
    }

    private void showBackground() {
        PowerManager power = getSystemService(PowerManager.class);
        boolean exempt = power.isIgnoringBatteryOptimizations(getPackageName());
        String state = exempt ? "Android pil optimizasyonu: muaf." : "Android pil optimizasyonu: uygulanıyor.";
        String guidance = "\n\nVivo / OriginOS: Ayarlar → Pil → Arka plan güç tüketimi yönetimi. Android Web Server için arka planda çalışmaya izin ver. Bu üretici ayarı yukarıdaki Android durumunda görünmeyebilir.";
        new AlertDialog.Builder(this).setTitle("Arka planda çalışma").setMessage(state + guidance)
                .setNeutralButton("Uygulama ayarları", (dialog, which) -> startActivity(
                        new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName()))))
                .setPositiveButton("Pil ayarları", (dialog, which) -> {
                    Intent settings = new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS);
                    try { startActivity(settings); }
                    catch (android.content.ActivityNotFoundException error) { startActivity(new Intent(Settings.ACTION_SETTINGS)); }
                })
                .setNegativeButton("Kapat", null).show();
    }

    private void showTunnel() {
        String origin = WebService.ready ? "http://127.0.0.1:" + WebService.port : "";
        String message = origin.isEmpty()
                ? "Yerel hedefi görmek için sunucuyu başlat."
                : "Aynı telefonda çalışan tünel için yerel hedef:\n" + origin;
        AlertDialog.Builder dialog = new AlertDialog.Builder(this).setTitle("HTTPS tüneli")
                .setMessage(message + "\n\nBu sürüm tünel açmaz; yalnızca istemcinin cihazda çalışmasını test eder. Gölkent'in tüm sayfaları için kimlik doğrulaması gereklidir.")
                .setNeutralButton("Uyumluluğu test et", (window, which) -> runTask("Tünel istemcisi test ediliyor…", () -> {
                    String result = TunnelCheck.run(this);
                    WebService.status = result;
                    Diagnostics.add(result);
                }))
                .setNegativeButton("Kapat", null);
        if (!origin.isEmpty()) dialog.setPositiveButton("Adresi kopyala", (window, which) -> {
            ClipboardManager clipboard = getSystemService(ClipboardManager.class);
            clipboard.setPrimaryClip(ClipData.newPlainText("Yerel tünel hedefi", origin));
        });
        dialog.show();
    }

    private void showBackups() {
        new AlertDialog.Builder(this).setTitle("Site yedeği")
                .setMessage("ZIP yedeği siteyi ve kayıtları içerir. Parola özeti ve öğrenci kayıtları varsa dosyayı özel tut.")
                .setPositiveButton("ZIP yedeği al", (dialog, which) -> {
                    if (!RuntimeFiles.site(this).isDirectory()) {
                        WebService.status = "Yedeklenecek site yok.";
                        return;
                    }
                    Intent save = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                            .addCategory(Intent.CATEGORY_OPENABLE).setType("application/zip")
                            .putExtra(Intent.EXTRA_TITLE, "site-backup.zip");
                    startActivityForResult(save, BACKUP);
                })
                .setNeutralButton("Geri yükle", (dialog, which) -> {
                    Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                            .addCategory(Intent.CATEGORY_OPENABLE).setType("application/zip");
                    startActivityForResult(pick, RESTORE);
                })
                .setNegativeButton("Kapat", null).show();
    }

    private void showDiagnostics() {
        TextView details = new TextView(this);
        details.setTextIsSelectable(true);
        details.setTypeface(android.graphics.Typeface.MONOSPACE);
        details.setPadding(24, 16, 24, 16);
        details.setText(Diagnostics.report(this));
        ScrollView scroll = new ScrollView(this);
        scroll.addView(details);
        AlertDialog dialog = new AlertDialog.Builder(this)
                .setTitle("Tanılama")
                .setView(scroll)
                .setNeutralButton("Yenile", null)
                .setPositiveButton("Kopyala", null)
                .setNegativeButton("Kapat", null)
                .create();
        dialog.show();
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(view -> details.setText(Diagnostics.report(this)));
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            String report = Diagnostics.report(this);
            ClipboardManager clipboard = getSystemService(ClipboardManager.class);
            clipboard.setPrimaryClip(ClipData.newPlainText("Android Web Server Tanılama", report));
            details.setText(report);
            Toast.makeText(this, "Tanılama kopyalandı.", Toast.LENGTH_SHORT).show();
        });
    }

    private Button add(LinearLayout layout, String label, View.OnClickListener click) {
        Button button = new Button(this);
        button.setText(label);
        button.setAllCaps(false);
        button.setOnClickListener(click);
        layout.addView(button);
        return button;
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == IMPORT && result == RESULT_OK && data != null && !WebService.active) {
            Uri uri = data.getData();
            runTask("Site aktarılıyor…", () -> {
                SiteImport.replace(this, uri, true);
                WebService.status = "Site hazır. Başlat’a dokunun.";
            });
        } else if (request == BACKUP && result == RESULT_OK && data != null && !WebService.active) {
            Uri uri = data.getData();
            runTask("Site yedekleniyor…", () -> {
                try (java.io.OutputStream out = getContentResolver().openOutputStream(uri, "wt")) {
                    if (out == null) throw new java.io.IOException("ZIP dosyası açılamadı.");
                    SiteBackup.write(RuntimeFiles.site(this), out);
                }
                WebService.status = "Site yedeği kaydedildi.";
            });
        } else if (request == RESTORE && result == RESULT_OK && data != null && !WebService.active) {
            Uri uri = data.getData();
            new AlertDialog.Builder(this).setTitle("Site yedeğini geri yükle")
                    .setMessage("ZIP içindeki site ve kayıtlar mevcut sitenin yerini alacak.")
                    .setPositiveButton("Geri yükle", (dialog, which) -> runTask("Site yedeği geri yükleniyor…", () -> {
                        SiteImport.replace(this, uri, false);
                        WebService.status = "Site yedeği geri yüklendi.";
                    }))
                    .setNegativeButton("İptal", null).show();
        } else if (request == ALLOW_INSTALL && getPackageManager().canRequestPackageInstalls()) {
            File apk = new File(getCacheDir(), "updates/update.apk");
            if (apk.isFile()) requestInstall(apk);
        }
    }

    private void requestInstall(File apk) {
        if (!getPackageManager().canRequestPackageInstalls()) {
            startActivityForResult(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:" + getPackageName())), ALLOW_INSTALL);
            return;
        }
        Uri content = FileProvider.getUriForFile(this, getPackageName() + ".updates", apk);
        Intent installer = new Intent(Intent.ACTION_VIEW).setDataAndType(content, "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        startActivity(installer);
        WebService.status = "APK Android yükleyicisine gönderildi.";
    }

    private interface Task { void run() throws Exception; }
    private void runTask(String message, Task task) {
        if (busy) return;
        busy = true;
        WebService.status = message;
        Diagnostics.add(message);
        WORK.execute(() -> {
            try { task.run(); }
            catch (Exception error) {
                WebService.status = "Hata: " + error.getMessage();
                Diagnostics.add("İşlem hatası: " + error.getClass().getSimpleName());
            }
            finally { busy = false; }
        });
    }

    @Override protected void onDestroy() {
        handler.removeCallbacks(refresh);
        super.onDestroy();
    }
}
