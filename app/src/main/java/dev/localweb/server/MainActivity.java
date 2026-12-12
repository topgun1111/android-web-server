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
    private static final int IMPORT = 7, ALLOW_INSTALL = 8;
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    private static volatile boolean busy;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private TextView status;
    private Button start, importSite, update, openSite, check;
    private final Runnable refresh = new Runnable() {
        @Override public void run() {
            status.setText(WebService.status);
            status.setContentDescription(WebService.status);
            start.setText(WebService.active ? "Durdur" : "Başlat");
            start.setEnabled(!busy);
            importSite.setEnabled(!busy && !WebService.active);
            update.setEnabled(!busy);
            check.setEnabled(!busy);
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
        setContentView(layout);
        handler.post(refresh);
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
                SiteImport.replace(this, uri);
                WebService.status = "Site hazır. Başlat’a dokunun.";
            });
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
