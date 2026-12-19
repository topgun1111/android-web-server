package dev.localweb.server;

import android.app.AlertDialog;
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
import android.widget.TextView;
import android.widget.Toast;

import java.io.File;
import java.io.IOException;
import java.text.Normalizer;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * P5.3/P5.4 Siteler ekranı: ana site ve ek sitelerin listesi; ekle, düzenle, aç/kapat, kaldır.
 * Tüm kayıt işini çalıştırıcının `--sites` komutu yapar; ek sitelerin süreçlerini ExtraSites yönetir.
 * Ek siteler yalnız 127.0.0.1 üzerinde dinler (yerel ağa açılmaz). Kaldırma web sitesi klasörünü silmez.
 */
final class SitesScreen {
    private static final long POLL_MS = 2000;

    private final MainActivity activity;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private final ExecutorService worker = Executors.newSingleThreadExecutor();
    private List<ExtraSites.Site> sites = new ArrayList<>();
    private String loadError;
    private LinearLayout list;
    private boolean showing;
    // Açık ekle/düzenle formu (klasör seçici sonucu için).
    private EditText formFolder;
    private TextView formError;

    SitesScreen(MainActivity activity) { this.activity = activity; }

    private final Runnable poll = new Runnable() {
        @Override public void run() {
            if (!showing) return;
            render();
            handler.postDelayed(this, POLL_MS);
        }
    };

    void open() {
        list = new LinearLayout(activity);
        list.setOrientation(LinearLayout.VERTICAL);
        list.setPadding(24, 16, 24, 16);
        ScrollView scroll = new ScrollView(activity);
        scroll.addView(list);
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle("Siteler")
                .setView(scroll)
                .setNeutralButton("Site ekle", null)
                .setNegativeButton("Kapat", null)
                .create();
        dialog.setOnDismissListener(d -> { showing = false; handler.removeCallbacks(poll); });
        dialog.show();
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(view -> showForm(null));
        showing = true;
        text(list, "Yükleniyor…", false);
        reload(true);
    }

    /** Listeyi çalıştırıcıdan okur (ilk açılışta `init`); sonra ekranı çizer ve durum yoklamasını başlatır. */
    private void reload(boolean init) {
        worker.execute(() -> {
            try {
                sites = init ? ExtraSites.init(activity) : ExtraSites.list(activity);
                loadError = null;
            } catch (Exception error) {
                loadError = "Site listesi okunamadı: " + message(error);
            }
            handler.post(() -> {
                if (!showing) return;
                render();
                handler.removeCallbacks(poll);
                handler.postDelayed(poll, POLL_MS);
            });
        });
    }

    private void render() {
        if (list == null) return;
        list.removeAllViews();
        if (loadError != null) { text(list, loadError, false); return; }
        for (ExtraSites.Site site : sites) row(site);
        if (sites.size() <= 1) {
            text(list, "Ek site yok. \"Site ekle\" ile ikinci bir siteyi ayrı bir portta yayınlayın.", false);
        }
        text(list, "Her site kendi portunda ve kendi PHP işlemiyle çalışır; biri durunca diğerleri etkilenmez. "
                + "Ek siteler yalnız bu telefondan (127.0.0.1) erişilir. Ek siteler ana sunucu çalışırken başlar.", false);
    }

    private void row(ExtraSites.Site site) {
        TextView title = text(list, site.name + (site.isMain() ? "  (ana site)" : ""), true);
        title.setPadding(0, 20, 0, 0);
        StringBuilder details = new StringBuilder();
        if (site.isMain()) {
            details.append(WebService.ready ? "http://127.0.0.1:" + WebService.port : "Ana sunucu kapalı")
                    .append("\nDurum: ").append(WebService.ready ? "çalışıyor" : "durdu");
            details.append("\nAna ekrandan yönetilir.");
        } else {
            details.append(site.url());
            if (!site.host.isEmpty()) details.append("\nAlan adı: ").append(site.host);
            details.append("\nKlasör: ").append(site.root);
            details.append("\nDurum: ").append(statusText(site));
        }
        TextView body = text(list, details.toString(), false);
        body.setTextIsSelectable(true);
        if (site.isMain()) return;
        LinearLayout buttons = new LinearLayout(activity);
        buttons.setOrientation(LinearLayout.HORIZONTAL);
        Button toggle = new Button(activity);
        toggle.setText(site.enabled ? "Kapat" : "Aç");
        toggle.setOnClickListener(view -> setEnabled(site, !site.enabled));
        Button edit = new Button(activity);
        edit.setText("Düzenle");
        edit.setOnClickListener(view -> showForm(site));
        Button remove = new Button(activity);
        remove.setText("Kaldır");
        remove.setOnClickListener(view -> confirmRemove(site));
        buttons.addView(toggle);
        buttons.addView(edit);
        buttons.addView(remove);
        list.addView(buttons);
    }

    private static String statusText(ExtraSites.Site site) {
        if (!site.enabled) return "kapalı (devre dışı)";
        switch (ExtraSites.state(site.id)) {
            case RUNNING: return "çalışıyor";
            case STARTING: return "başlıyor…";
            case ERROR: return "hata: " + ExtraSites.message(site.id);
            default: return WebService.active ? "durdu" : "beklemede (ana sunucu kapalı)";
        }
    }

    private TextView text(LinearLayout parent, String value, boolean bold) {
        TextView view = new TextView(activity);
        view.setText(value);
        if (bold) view.setTypeface(android.graphics.Typeface.DEFAULT_BOLD);
        parent.addView(view);
        return view;
    }

    // ---- Aç / kapat / kaldır ----

    private void setEnabled(ExtraSites.Site site, boolean enable) {
        worker.execute(() -> {
            String result = null;
            try {
                ExtraSites.cli(activity, enable ? "enable" : "disable", site.id);
                ExtraSites.stop(activity, site.id);
                // Ana sunucu çalışmıyorsa yalnız ayar kaydedilir; çalışıyorsa yalnız bu site başlar/durur.
                if (enable && WebService.ready) {
                    for (ExtraSites.Site fresh : ExtraSites.list(activity))
                        if (fresh.id.equals(site.id)) ExtraSites.start(activity, fresh);
                }
            } catch (Exception error) {
                result = "İşlem yapılamadı: " + message(error);
            }
            final String shown = result;
            handler.post(() -> { if (shown != null) toast(shown); reload(false); });
        });
    }

    private void confirmRemove(ExtraSites.Site site) {
        new AlertDialog.Builder(activity)
                .setTitle("Siteyi kaldır")
                .setMessage("\"" + site.name + "\" listeden kaldırılacak ve çalışıyorsa durdurulacak. "
                        + "Sitenin veritabanı, oturum ve izleme verileri silinir.\n\n"
                        + "Web sitesi klasörü SİLİNMEZ:\n" + site.root)
                .setPositiveButton("Kaldır", (d, w) -> worker.execute(() -> {
                    String result = null;
                    try {
                        ExtraSites.stop(activity, site.id);
                        ExtraSites.cli(activity, "remove", site.id, ExtraSites.dataDir(activity).getPath());
                    } catch (Exception error) {
                        result = "Kaldırılamadı: " + message(error);
                    }
                    final String shown = result;
                    handler.post(() -> { if (shown != null) toast(shown); reload(false); });
                }))
                .setNegativeButton("Vazgeç", null)
                .show();
    }

    // ---- Ekle / düzenle ----

    private void showForm(ExtraSites.Site editing) {
        LinearLayout form = new LinearLayout(activity);
        form.setOrientation(LinearLayout.VERTICAL);
        form.setPadding(24, 8, 24, 8);
        EditText name = field(form, "Site adı", editing == null ? "" : editing.name, InputType.TYPE_CLASS_TEXT);
        EditText id = null;
        if (editing == null) {
            id = field(form, "Kimlik (boşsa addan üretilir; küçük harf, rakam, tire)", "", InputType.TYPE_CLASS_TEXT);
        }
        final EditText folder = field(form, "Site klasörü (yol)", editing == null ? "" : editing.root, InputType.TYPE_CLASS_TEXT);
        Button pick = new Button(activity);
        pick.setText("Klasör seç");
        form.addView(pick);
        EditText host = field(form, "Alan adı (isteğe bağlı, ör. okul.example.com)",
                editing == null ? "" : editing.host, InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        EditText port = field(form, "Port (boşsa otomatik; 1024 üstü)",
                editing == null ? "" : String.valueOf(editing.port), InputType.TYPE_CLASS_NUMBER);
        TextView error = text(form, "", false);
        error.setTextColor(0xFFB00020);
        text(form, "Site yalnız 127.0.0.1 üzerinde yayınlanır. 8080 ve 8090–8099 portları ana site için ayrılmıştır.", false);
        formFolder = folder;
        formError = error;
        final EditText idField = id;
        AlertDialog dialog = new AlertDialog.Builder(activity)
                .setTitle(editing == null ? "Site ekle" : "Siteyi düzenle")
                .setView(scrollable(form))
                .setPositiveButton("Kaydet", null)
                .setNegativeButton("Vazgeç", null)
                .create();
        dialog.setOnDismissListener(d -> { if (formFolder == folder) { formFolder = null; formError = null; } });
        dialog.show();
        pick.setOnClickListener(view -> pickFolder());
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            final String nameText = name.getText().toString().trim();
            final String idText = idField == null ? editing.id : idField.getText().toString().trim();
            final String folderText = folder.getText().toString().trim();
            final String hostText = host.getText().toString().trim().toLowerCase(Locale.ROOT);
            final String portText = port.getText().toString().trim();
            error.setText("");
            view.setEnabled(false);
            worker.execute(() -> {
                String problem;
                try {
                    problem = save(editing, nameText, idText, folderText, hostText, portText);
                } catch (Exception failure) {
                    problem = "Kaydedilemedi: " + message(failure);
                }
                final String shown = problem;
                handler.post(() -> {
                    view.setEnabled(true);
                    if (shown != null) { error.setText(shown); return; }
                    dialog.dismiss();
                    reload(false);
                });
            });
        });
    }

    /** Doğrular ve kaydeder; sorun varsa kullanıcıya gösterilecek mesajı, başarıda null döndürür. */
    private String save(ExtraSites.Site editing, String name, String idText, String folderText,
                        String host, String portText) throws Exception {
        if (!name.matches("[\\p{L}\\p{N}][\\p{L}\\p{N} _.-]{0,59}"))
            return "Site adı 1-60 karakter olmalı (harf, rakam, boşluk, - _ .).";
        String id = idText.isEmpty() ? deriveId(name) : idText;
        if (editing == null) {
            if (!id.matches("[a-z0-9-]{1,32}")) return "Kimlik yalnız küçük harf, rakam ve tire içerebilir (en çok 32).";
            if (id.equals("main")) return "\"main\" kimliği ana site için ayrılmıştır; başka bir kimlik yazın.";
            for (ExtraSites.Site other : sites)
                if (other.id.equals(id)) return "\"" + id + "\" kimliği zaten var; başka bir kimlik yazın.";
        }
        if (folderText.isEmpty()) return "Site klasörünü seçin.";
        File root;
        try {
            root = RuntimeFiles.validateExternal(activity, new File(folderText));
        } catch (IOException problem) {
            return problem.getMessage() + " (Önce Ana ekranda \"Yerel klasör seç\" ile dosya erişim izni verin; klasör telefon ya da SD kartta, siteye ayrılmış bir alt klasör olmalı.)";
        }
        if (!new File(root, "index.php").isFile() && !new File(root, "index.html").isFile()
                && !new File(root, "portal.php").isFile())
            return "Klasörde index.php, index.html veya portal.php bulunamadı.";
        File mainRoot = RuntimeFiles.site(activity);
        if (mainRoot.getCanonicalFile().equals(root)) return "Bu klasör ana sitenin klasörü; farklı bir klasör seçin.";
        for (ExtraSites.Site other : sites)
            if (!other.isMain() && (editing == null || !other.id.equals(editing.id)) && new File(other.root).getCanonicalFile().equals(root))
                return "Bu klasör \"" + other.name + "\" sitesinde kullanılıyor; farklı bir klasör seçin.";
        if (!host.isEmpty() && !host.matches("[a-z0-9]([a-z0-9.-]{0,251}[a-z0-9])?"))
            return "Alan adı geçersiz. Yalnız küçük harf, rakam, nokta ve tire (ör. okul.example.com), port yazmayın.";
        int port;
        if (portText.isEmpty()) {
            port = nextFreePort(8100, editing);
        } else {
            try { port = Integer.parseInt(portText); } catch (NumberFormatException bad) { return "Port bir sayı olmalı."; }
            String portProblem = checkPort(port, editing);
            if (portProblem != null) return portProblem;
        }
        String hostArg = host.isEmpty() ? "-" : host;
        if (editing == null) {
            File data = ExtraSites.dataDir(activity);
            if (!data.isDirectory()) data.mkdirs();
            ExtraSites.cli(activity, "add", id, name, root.getPath(), hostArg, String.valueOf(port), data.getPath());
        } else {
            ExtraSites.stop(activity, editing.id);
            ExtraSites.cli(activity, "edit", editing.id, name, root.getPath(), hostArg, String.valueOf(port));
        }
        // Ana sunucu çalışıyorsa ve site etkinse yeni ayarlarla başlatılır; değilse yalnız kayıt tutulur.
        if (WebService.ready) {
            for (ExtraSites.Site fresh : ExtraSites.list(activity))
                if (fresh.id.equals(editing == null ? id : editing.id) && fresh.enabled) ExtraSites.start(activity, fresh);
        }
        return null;
    }

    /** Port kuralları: <1024 yasak, ana site portları ayrılmış, başka sitede kullanılmamalı, boş olmalı. */
    private String checkPort(int port, ExtraSites.Site editing) {
        if (port < 1024 || port > 65535) return "Port 1024-65535 arasında olmalı (1024 altı portlar kullanılamaz).";
        String reserved = reservedProblem(port);
        if (reserved != null) return reserved;
        for (ExtraSites.Site other : sites)
            if (!other.isMain() && other.port == port && (editing == null || !other.id.equals(editing.id)))
                return "Port " + port + " \"" + other.name + "\" sitesinde kullanılıyor. Önerilen boş port: " + nextFreePort(port + 1, editing) + ".";
        boolean own = editing != null && editing.port == port;
        if (!own && !ExtraSites.portFree(port))
            return "Port " + port + " dolu. Önerilen boş port: " + nextFreePort(port + 1, editing) + ".";
        return null;
    }

    private static String reservedProblem(int port) {
        if (port == 8080 || (port >= WebService.FIRST_PORT && port < WebService.FIRST_PORT + 10))
            return "Port " + port + " ana site için ayrılmış (8080 ve 8090–8099). Başka bir port yazın.";
        return null;
    }

    private int nextFreePort(int from, ExtraSites.Site editing) {
        for (int candidate = Math.max(from, 1024); candidate <= 65535; candidate++) {
            if (reservedProblem(candidate) != null) continue;
            boolean taken = false;
            for (ExtraSites.Site other : sites)
                if (other.port == candidate && (editing == null || !other.id.equals(editing.id))) taken = true;
            if (!taken && ExtraSites.portFree(candidate)) return candidate;
        }
        return 8100;
    }

    /** "Okul Sitesi" -> "okul-sitesi" (Türkçe harfler sadeleştirilir, en çok 32 karakter). */
    static String deriveId(String name) {
        String ascii = Normalizer.normalize(name.replace('ı', 'i').replace('İ', 'I'), Normalizer.Form.NFD)
                .replaceAll("\\p{M}+", "").toLowerCase(Locale.ROOT).replaceAll("[^a-z0-9]+", "-");
        ascii = ascii.replaceAll("^-+", "");
        if (ascii.length() > 32) ascii = ascii.substring(0, 32);
        ascii = ascii.replaceAll("-+$", "");
        if (ascii.isEmpty()) ascii = "site";
        return ascii;
    }

    // ---- Klasör seçici ----

    private void pickFolder() {
        if (!RuntimeFiles.externalAccess()) {
            if (formError != null)
                formError.setText("Önce tüm dosyalara erişim izni gerekli: Ana ekranda \"Yerel klasör seç\" ile izin verin; sonra buradan seçin.");
            return;
        }
        try {
            activity.startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), MainActivity.SITES_FOLDER);
        } catch (android.content.ActivityNotFoundException error) {
            if (formError != null) formError.setText("Android klasör seçici bulunamadı; yolu elle yazın.");
        }
    }

    /** MainActivity seçici sonucunu buraya iletir; yolu forma yazar. */
    void folderPicked(Uri uri) {
        if (formFolder == null) return;
        try {
            if (uri == null || !"com.android.externalstorage.documents".equals(uri.getAuthority()))
                throw new IOException("Telefon veya SD kart üzerinde bir klasör seçin.");
            String docId = android.provider.DocumentsContract.getTreeDocumentId(uri);
            int separator = docId.indexOf(':');
            if (separator <= 0 || separator == docId.length() - 1) throw new IOException("Siteye ayrılmış bir alt klasör seçin.");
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
            formFolder.setText(folder.getPath());
            if (formError != null) formError.setText("");
        } catch (Exception error) {
            if (formError != null) formError.setText(message(error));
        }
    }

    // ---- Yardımcılar ----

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

    private static String message(Exception error) {
        String m = error.getMessage();
        return m == null || m.isEmpty() ? "bilinmeyen hata" : m.substring(0, Math.min(m.length(), 200));
    }
}
