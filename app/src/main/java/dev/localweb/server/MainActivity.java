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
    /** Açılış bildirimine dokununca sunucuyu başlatır. */
    static final String EXTRA_START_SERVER = "startServer";
    private static final int IMPORT = 7, ALLOW_INSTALL = 8, BACKUP = 9, RESTORE = 10, FTP_EXPORT = 11, LOCAL_FOLDER = 12, ALL_FILES = 13, SETTINGS_EXPORT = 14, SETTINGS_IMPORT = 15;
    static final int LOG_EXPORT = 16;
    static final int SITES_FOLDER = 17, BACKUP_FOLDER = 18;
    private static final int SERVER_NOTIFICATION_PERMISSION = 19;
    private SitesScreen sites;
    private BackupScreen backupScreen;
    private MonitorScreen monitor;
    private DatabaseScreen databases;
    private static final ExecutorService WORK = Executors.newSingleThreadExecutor();
    private static volatile boolean busy;
    private static volatile Object pendingUpdate;
    private static volatile Updates.Offer updateOffer;
    private static volatile Updates.Download readyUpdate;
    private static volatile boolean updating, checkedOnce;
    private static volatile UpdateState updateState = new UpdateState("Henüz kontrol edilmedi.", 0, 0);
    private static final class UpdateState {
        final String stage;
        final long done, total;
        UpdateState(String stage, long done, long total) {
            this.stage = stage; this.done = done; this.total = total;
        }
    }
    private AlertDialog updateDialog;
    private TextView updateDetails, updateProgressText;
    private ProgressBar updateProgress;
    private Button downloadUpdate;
    private String installedVersionLabel = "—";
    private boolean resumed;
    private final Handler handler = new Handler(Looper.getMainLooper());
    private TextView status, localAddress, tunnelStatus, publicAddress;
    private Button tunnelToggle, tunnelConfig, tunnelCopy, tunnelOpen, tunnelTest;
    private LinearLayout[] pages;
    private Button[] tabs;
    private int selectedTab;
    private Button start, importSite, pullSite, update, openSite, check, backups, ftpSite, ftpLog;
    private Button exportSettings, importSettings, performanceProfile, notificationPermission;
    private static void updateText(TextView view, String text) {
        if (!text.contentEquals(view.getText())) {
            view.setText(text);
        }
    }

    private final Runnable refresh = new Runnable() {
        @Override public void run() {
            String serverStatus = WebService.status;
            updateText(status, serverStatus);
            if (!serverStatus.equals(status.getContentDescription())) {
                status.setContentDescription(serverStatus);
            }
            updateText(start, WebService.active ? "Durdur" : "Başlat");
            start.setEnabled(!busy);
            updateText(localAddress, WebService.ready ? "http://127.0.0.1:" + WebService.port : "Yerel sunucu kapalı");
            updateText(tunnelStatus, TunnelManager.status + " · Yeniden deneme: " + TunnelManager.retries);
            String url = TunnelManager.address(MainActivity.this);
            updateText(publicAddress, url.isEmpty() ? "Henüz HTTPS adresi tanımlanmadı" : url);
            updateText(tunnelToggle, TunnelManager.active ? "İnterneti kapat" : "İnterneti aç");
            tunnelToggle.setEnabled(!busy && (TunnelManager.active || WebService.ready));
            tunnelConfig.setEnabled(!TunnelManager.active && !busy);
            tunnelCopy.setEnabled(!url.isEmpty());
            tunnelOpen.setEnabled(TunnelManager.connected && !url.isEmpty());
            tunnelTest.setEnabled(WebService.ready && !TunnelManager.active && !busy);
            boolean managedGame = GameSync.selected(MainActivity.this);
            importSite.setEnabled(!busy && !WebService.active && !managedGame);
            pullSite.setEnabled(!busy && !WebService.active && !managedGame);
            refreshUpdatePanel();
            if (resumed && !busy) showPendingUpdate();
            check.setEnabled(!busy);
            backups.setEnabled(!busy && !WebService.active && !managedGame);
            exportSettings.setEnabled(settingsIdle());
            importSettings.setEnabled(settingsIdle());
            boolean ftpActive = FtpScreen.operationActive();
            updateText(ftpSite, ftpActive ? "FTP işlemini duraklat" : "FTP’den site al");
            ftpSite.setEnabled(ftpActive || (!busy && !WebService.active && !managedGame));
            ftpLog.setEnabled(FtpScreen.hasRecentLog());
            openSite.setEnabled(WebService.ready);
            PerformanceProfile selected = WebService.selectedProfile(MainActivity.this);
            PerformanceProfile running = WebService.activeProfile;
            updateText(performanceProfile, "Performans profili: " + selected.description()
                    + (running != null && running != selected ? " (yeniden başlatın)" : ""));
            performanceProfile.setEnabled(!busy);
            if (resumed) handler.postDelayed(this, 500);
        }
    };

    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        Diagnostics.init(this);
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        int inset = (int)(24 * getResources().getDisplayMetrics().density);
        layout.setPadding(inset, inset, inset, inset);
        TextView title = new TextView(this);
        title.setText(R.string.app_name);
        title.setTextSize(24);
        layout.addView(title);
        status = new TextView(this);
        status.setPadding(0, inset, 0, inset);
        layout.addView(status);
        LinearLayout navigation = new LinearLayout(this);
        navigation.setOrientation(LinearLayout.HORIZONTAL);
        String[] names = {"Sunucu", "İnternet", "Site", "Sürüm"};
        tabs = new Button[names.length];
        pages = new LinearLayout[names.length];
        for (int i = 0; i < names.length; i++) {
            final int page = i;
            Button tab = new Button(this);
            tab.setText(names[i]);
            tab.setTextSize(12);
            tab.setAllCaps(false);
            tab.setPadding(0, 0, 0, 0);
            tab.setMinWidth(0);
            tab.setMinimumWidth(0);
            tab.setOnClickListener(v -> selectTab(page));
            navigation.addView(tab, new LinearLayout.LayoutParams(0, -2, 1f));
            tabs[i] = tab;
            LinearLayout body = new LinearLayout(this);
            body.setOrientation(LinearLayout.VERTICAL);
            pages[i] = body;
        }
        layout.addView(navigation);
        ScrollView screen = new ScrollView(this);
        LinearLayout content = new LinearLayout(this);
        content.setOrientation(LinearLayout.VERTICAL);
        for (LinearLayout page : pages) content.addView(page);
        screen.addView(content);
        layout.addView(screen, new LinearLayout.LayoutParams(-1, 0, 1f));
        localAddress = info(pages[0], "Yerel sunucu kapalı");
        importSite = add(pages[2], "Site ZIP’i aktar", view -> {
            Intent picker = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("application/zip");
            startActivityForResult(picker, IMPORT);
        });
        pullSite = add(pages[2], "GitHub’dan siteyi çek", view -> showGitHubPull());
        add(pages[2], "ESL GitHub eşitleme", view -> GameSync.show(this, !busy));
        start = add(pages[0], "Başlat", view -> {
            if (busy) return;
            if (WebService.active) stopService(new Intent(this, WebService.class)); else startServer();
        });
        openSite = add(pages[0], "Tarayıcıda aç", view -> {
            if (!WebService.ready) return;
            String page = new File(RuntimeFiles.site(this), "portal.php").isFile() ? "/portal.php" : "/";
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("http://127.0.0.1:" + WebService.port + page)));
        });
        check = add(pages[0], "Bağlantıyı test et", view -> runTask("Bağlantı testi çalışıyor…", () -> {
            ConnectionCheck.run(this);
            WebService.status = "Bağlantı testi tamamlandı.";
            runOnUiThread(() -> {
                if (!isFinishing() && !isDestroyed()) showDiagnostics();
            });
        }));
        add(pages[0], "Tanılama", view -> showDiagnostics());
        add(pages[0], "İzleme", view -> { if (monitor == null) monitor = new MonitorScreen(this); monitor.open(); });
        add(pages[0], "Google botu", view -> MonitorScreen.showGoogleVisits(this));
        add(pages[0], "Veritabanı", view -> { if (databases == null) databases = new DatabaseScreen(this); databases.open(); });
        add(pages[0], "Siteler", view -> { if (sites == null) sites = new SitesScreen(this); sites.open(); });
        add(pages[0], "Yedekleme", view -> { if (backupScreen == null) backupScreen = new BackupScreen(this); backupScreen.open(); });
        add(pages[0], "Arka planda çalışma", view -> showBackground());
        notificationPermission = add(pages[0], "Sunucu bildirimi iznini aç", view -> {
            if (requestServerNotificationPermissionOnce()) return;
            if (Build.VERSION.SDK_INT >= 33 &&
                    checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) != android.content.pm.PackageManager.PERMISSION_GRANTED
                    && shouldShowRequestPermissionRationale(android.Manifest.permission.POST_NOTIFICATIONS)) {
                requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS}, SERVER_NOTIFICATION_PERMISSION);
            } else {
                startActivity(WebService.notificationSettings(this));
            }
        });
        notificationPermission.setVisibility(WebService.notificationEnabled(this) ? View.GONE : View.VISIBLE);
        CheckBox boot = new CheckBox(this);
        boot.setText("Telefon açılınca sunucuyu başlat");
        boot.setChecked(BootReceiver.enabled(this));
        boot.setOnCheckedChangeListener((view, on) -> {
            getSharedPreferences("server", MODE_PRIVATE).edit().putBoolean(BootReceiver.PREF, on).apply();
            if (on) Toast.makeText(this, "Yalnız yerel sunucu başlar; İnternet tüneli otomatik açılmaz.", Toast.LENGTH_LONG).show();
        });
        pages[0].addView(boot);
        CheckBox wake = new CheckBox(this);
        wake.setText("Sunucu açıkken işlemciyi uyanık tut");
        wake.setChecked(WebService.keepCpuAwake(this));
        wake.setOnCheckedChangeListener((view, on) -> {
            WebService.setKeepCpuAwake(this, on);
            if (on) Toast.makeText(this, "Ekran kapalıyken sunucu çalışmaya devam edebilir; pil tüketimi artabilir.", Toast.LENGTH_LONG).show();
        });
        pages[0].addView(wake);
        performanceProfile = add(pages[0], "Performans profili", view -> showPerformanceProfile());
        add(pages[2], "Site klasörünü seç", view -> showSiteLocation());
        ftpSite = add(pages[2], "FTP’den site al", view -> {
            if (FtpScreen.operationActive()) {
                try { FtpScreen.pauseActiveOperation(); }
                catch (java.io.IOException error) {
                    Toast.makeText(this, "Duraklatma isteği gönderilemedi.", Toast.LENGTH_LONG).show();
                }
            } else if (!busy && !WebService.active) new FtpScreen(this).open();
        });
        ftpLog = add(pages[2], "FTP işlem günlüğü", view -> FtpScreen.showRecentLog(this));
        ftpLog.setEnabled(FtpScreen.hasRecentLog());
        backups = add(pages[2], "Site yedeği", view -> showBackups());
        exportSettings = add(pages[2], "Ayarları dışa aktar", view -> chooseSettingsFile(true));
        importSettings = add(pages[2], "Ayarları içe aktar", view -> chooseSettingsFile(false));
        info(pages[2], "Site aktarımı ve geri yükleme için sunucuyu durdurun.");
        tunnelStatus = info(pages[1], TunnelManager.status);
        publicAddress = info(pages[1], "Henüz HTTPS adresi tanımlanmadı");
        tunnelToggle = add(pages[1], "İnterneti aç", view -> {
            if (TunnelManager.active) { TunnelManager.stop(); return; }
            if (!TunnelManager.configured(this)) { showTunnelConfig(); return; }
            new AlertDialog.Builder(this).setTitle("İnternet erişimini aç")
                .setMessage("Cloudflare ayarlarına göre site dışarıdan erişilebilir. Öğrenci verileri içeren sitelerde önce tüm yollar için Cloudflare Access kurun. Test için örnek veri kullanın.")
                .setPositiveButton("Bağlan", (dialog, which) -> TunnelManager.start(this))
                .setNegativeButton("İptal", null).show();
        });
        tunnelConfig = add(pages[1], "Tünel ayarları", view -> showTunnelConfig());
        tunnelCopy = add(pages[1], "HTTPS adresini kopyala", view -> {
            getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("HTTPS", TunnelManager.address(this)));
        });
        tunnelOpen = add(pages[1], "HTTPS adresini aç", view -> startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(TunnelManager.address(this)))));
        tunnelTest = add(pages[1], "Uyumluluğu test et", view -> runTask("Tünel istemcisi test ediliyor…", () -> {
            String result = TunnelCheck.run(this);
            WebService.status = result;
            Diagnostics.add(result);
        }));
        add(pages[1], "HTTPS erişimini test et", view -> runTask("HTTPS erişimi test ediliyor…", () -> {
            ConnectionCheck.publicCheck(this);
            runOnUiThread(() -> {
                if (!isFinishing() && !isDestroyed()) showDiagnostics();
            });
        }));
        add(pages[1], "Cloudflare paneli", view -> startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse("https://one.dash.cloudflare.com/"))));
        try {
            android.content.pm.PackageInfo version = getPackageManager().getPackageInfo(getPackageName(), 0);
            installedVersionLabel = version.versionName + " (" +
                    (Build.VERSION.SDK_INT >= 28 ? version.getLongVersionCode() : version.versionCode) + ")";
        } catch (android.content.pm.PackageManager.NameNotFoundException ignored) {}
        updateDetails = info(pages[3], "");
        update = add(pages[3], "Güncellemeleri kontrol et", view -> checkUpdates());
        downloadUpdate = add(pages[3], "Güncellemeyi indir", view -> chooseUpdateDownload());
        updateProgressText = info(pages[3], "");
        updateProgress = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        updateProgress.setMax(100);
        pages[3].addView(updateProgress, new LinearLayout.LayoutParams(-1, -2));
        refreshUpdatePanel();
        setContentView(layout);
        selectTab(saved == null ? 0 : saved.getInt("tab", 0));
        if (saved == null) startFromNotification(getIntent());
        if (saved == null && getIntent().getBooleanExtra(WebService.GOOGLE_EXTRA, false)) MonitorScreen.showGoogleVisits(this);
        if (WebService.active) requestServerNotificationPermissionOnce();
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        startFromNotification(intent);
        if (intent.getBooleanExtra(WebService.GOOGLE_EXTRA, false)) MonitorScreen.showGoogleVisits(this);
    }

    private void startFromNotification(Intent intent) {
        if (intent == null || !intent.getBooleanExtra(EXTRA_START_SERVER, false)) return;
        intent.removeExtra(EXTRA_START_SERVER);
        if (!busy && !WebService.active) startServer();
    }

    private void showPerformanceProfile() {
        PerformanceProfile[] profiles = PerformanceProfile.values();
        String[] names = new String[profiles.length];
        for (int i = 0; i < profiles.length; i++) names[i] = profiles[i].description();
        new AlertDialog.Builder(this)
                .setTitle("Performans profili")
                .setSingleChoiceItems(names, WebService.selectedProfile(this).ordinal(), (dialog, index) -> {
                    WebService.setPerformanceProfile(this, profiles[index]);
                    dialog.dismiss();
                    String message = WebService.active
                            ? "Değişiklik sonraki elle başlatmada uygulanacak. Sunucuyu kendiniz durdurup başlatın."
                            : "Profil sonraki başlatmada uygulanacak.";
                    if (profiles[index] == PerformanceProfile.PERFORMANCE)
                        message += " Daha yüksek pil tüketimi ve ısınma olabilir.";
                    Toast.makeText(this, message, Toast.LENGTH_LONG).show();
                })
                .setNegativeButton("İptal", null).show();
    }

    private void startServer() {
        try { RuntimeFiles.requireExternal(this); } catch (java.io.IOException e) { WebService.status = e.getMessage(); return; }
        if (!RuntimeFiles.site(this).isDirectory()) { WebService.status = "Önce site klasörünü seçin veya ZIP dosyasını aktarın."; return; }
        if (GameSync.selected(this) && !new File(RuntimeFiles.site(this), "index.html").isFile()) {
            WebService.status = "Önce ESL oyun sitesini eşitleyin."; return;
        }
        startForegroundService(new Intent(this, WebService.class));
        requestServerNotificationPermissionOnce();
    }

    private boolean requestServerNotificationPermissionOnce() {
        if (Build.VERSION.SDK_INT < 33 ||
                checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) == android.content.pm.PackageManager.PERMISSION_GRANTED)
            return false;
        android.content.SharedPreferences settings = getSharedPreferences("server", MODE_PRIVATE);
        if (settings.getBoolean("serverNotificationPermissionAsked", false)) return false;
        settings.edit().putBoolean("serverNotificationPermissionAsked", true).apply();
        requestPermissions(new String[]{android.Manifest.permission.POST_NOTIFICATIONS}, SERVER_NOTIFICATION_PERMISSION);
        return true;
    }

    @Override public void onRequestPermissionsResult(int request, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(request, permissions, results);
        if (request == SERVER_NOTIFICATION_PERMISSION)
            notificationPermission.setVisibility(WebService.notificationEnabled(this) ? View.GONE : View.VISIBLE);
    }

    private void selectTab(int index) {
        selectedTab = Math.max(0, Math.min(index, pages.length - 1));
        for (int i = 0; i < pages.length; i++) {
            pages[i].setVisibility(i == selectedTab ? View.VISIBLE : View.GONE);
            tabs[i].setEnabled(i != selectedTab);
        }
        if (selectedTab == 3 && !checkedOnce && !busy) checkUpdates();
    }

    @Override protected void onSaveInstanceState(Bundle out) {
        super.onSaveInstanceState(out);
        out.putInt("tab", selectedTab);
    }

    private TextView info(LinearLayout page, String text) {
        TextView view = new TextView(this);
        view.setText(text);
        view.setTextIsSelectable(true);
        view.setPadding(0, 16, 0, 16);
        page.addView(view);
        return view;
    }

    private void showBackground() {
        PowerManager power = getSystemService(PowerManager.class);
        boolean exempt = power.isIgnoringBatteryOptimizations(getPackageName());
        String state = exempt ? "Android pil optimizasyonu: muaf." : "Android pil optimizasyonu: uygulanıyor.";
        String guidance = "\n\nVivo / OriginOS: Ayarlar → Pil → Arka plan güç tüketimi yönetimi. Rust Web Server Advanced için arka planda çalışmaya izin ver. Bu üretici ayarı yukarıdaki Android durumunda görünmeyebilir. Pil tasarrufunu kapatın; son uygulamalar ekranında uygulamayı kilitleyin. İsteğe bağlı işlemciyi uyanık tutma ayarı pil tüketimini artırabilir ve üreticinin süreç sonlandırmasını engelleme garantisi vermez."
                + "\n\n\"Telefon açılınca sunucuyu başlat\" seçiliyse bazı üreticilerde ayrıca \"Otomatik başlatma\" izni gerekir. PHP takılırsa sunucu kendini kısa sürede yeniden başlatır; Durdur'a bastığınızda yeniden başlamaz.";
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

    private void showSiteLocation() {
        if (busy || WebService.active) {
            Toast.makeText(this, "Önce yerel sunucuyu durdurun.", Toast.LENGTH_LONG).show();
            return;
        }
        File root = new File(getFilesDir(), "site-folders");
        String[] folders = root.list((dir, name) -> new File(dir, name).isDirectory()
                && name.matches("[\\p{L}\\p{N}][\\p{L}\\p{N} _-]{0,59}"));
        java.util.ArrayList<String> names = new java.util.ArrayList<>();
        names.add("Varsayılan site klasörü");
        if (folders != null) {
            java.util.Arrays.sort(folders);
            java.util.Collections.addAll(names, folders);
        }
        String current = RuntimeFiles.siteName(this);
        String external = RuntimeFiles.externalPath(this);
        if (!external.isEmpty()) names.add("Yerel: " + external);
        int externalIndex = external.isEmpty() ? -1 : names.size() - 1;
        new AlertDialog.Builder(this).setTitle("Site klasörü")
                .setSingleChoiceItems(names.toArray(new String[0]), externalIndex >= 0 ? externalIndex : current.isEmpty() ? 0 : names.indexOf(current),
                        (dialog, index) -> {
                            if (index != externalIndex) selectSiteLocation(index == 0 ? "" : names.get(index));
                            dialog.dismiss();
                        })
                .setNeutralButton("Yerel depolama", (dialog, which) -> requestLocalFolder())
                .setPositiveButton("Yeni klasör", (dialog, which) -> {
                    EditText field = new EditText(this);
                    field.setSingleLine(true);
                    field.setHint("Klasör adı");
                    AlertDialog create = new AlertDialog.Builder(this).setTitle("Yeni site klasörü")
                            .setView(field).setNegativeButton("İptal", null).setPositiveButton("Oluştur", null).show();
                    create.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
                        String name = field.getText().toString().trim();
                        if (!name.matches("[\\p{L}\\p{N}][\\p{L}\\p{N} _-]{0,59}")) {
                            field.setError("Harf, rakam, boşluk, tire veya alt çizgi kullanın.");
                            return;
                        }
                        File folder = new File(root, name);
                        if (!folder.isDirectory() && !folder.mkdirs()) {
                            field.setError("Klasör oluşturulamadı.");
                            return;
                        }
                        selectSiteLocation(name);
                        create.dismiss();
                    });
                }).setNegativeButton("Kapat", null).show();
    }

    private void selectSiteLocation(String name) {
        if (busy || WebService.active) return;
        getSharedPreferences("site-location", MODE_PRIVATE).edit().putString("name", name).remove("external").apply();
        Toast.makeText(this, name.isEmpty() ? "Varsayılan site klasörü seçildi." : "Site klasörü: " + name,
                Toast.LENGTH_LONG).show();
    }

    private void requestLocalFolder() {
        if (busy || WebService.active) return;
        if (Build.VERSION.SDK_INT < 30) {
            Toast.makeText(this, "Doğrudan yerel klasör için Android 11 veya üzeri gereklidir.", Toast.LENGTH_LONG).show();
            return;
        }
        if (RuntimeFiles.externalAccess()) { openLocalFolderPicker(); return; }
        new AlertDialog.Builder(this).setTitle("Yerel site klasörü")
                .setMessage("PHP ve dosya eşitleme işlemleri seçilen klasörde doğrudan çalışır. Android’in tüm dosyalara erişim izni gereklidir. Yalnız Advanced sürümüne ayrılmış, diğer sunucu uygulamalarından farklı bir klasör seçin.")
                .setPositiveButton("İzin ver", (dialog, which) -> {
                    try {
                        startActivityForResult(new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                                Uri.parse("package:" + getPackageName())), ALL_FILES);
                    } catch (android.content.ActivityNotFoundException error) {
                        startActivityForResult(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION), ALL_FILES);
                    }
                }).setNegativeButton("İptal", null).show();
    }

    private void openLocalFolderPicker() {
        if (busy || WebService.active) return;
        try {
            startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE), LOCAL_FOLDER);
        } catch (android.content.ActivityNotFoundException error) {
            Toast.makeText(this, "Android klasör seçici bulunamadı.", Toast.LENGTH_LONG).show();
        }
    }

    private void selectLocalFolder(Uri uri) {
        if (busy || WebService.active) return;
        try {
            if (uri == null || !"com.android.externalstorage.documents".equals(uri.getAuthority()))
                throw new java.io.IOException("Telefon veya SD kart üzerinde bir klasör seçin.");
            String id = android.provider.DocumentsContract.getTreeDocumentId(uri);
            int separator = id.indexOf(':');
            if (separator <= 0 || separator == id.length() - 1) throw new java.io.IOException("Siteye ayrılmış bir alt klasör seçin.");
            String volumeId = id.substring(0, separator);
            String relative = id.substring(separator + 1);
            android.os.storage.StorageManager manager = getSystemService(android.os.storage.StorageManager.class);
            File root = null;
            for (android.os.storage.StorageVolume volume : manager.getStorageVolumes()) {
                if (("primary".equalsIgnoreCase(volumeId) && volume.isPrimary()) ||
                        volumeId.equalsIgnoreCase(volume.getUuid())) {
                    root = volume.getDirectory();
                    break;
                }
            }
            if (root == null) throw new java.io.IOException("Depolama birimi bulunamadı.");
            File folder = RuntimeFiles.validateExternal(this, new File(root.getCanonicalFile(), relative));
            if (!folder.getPath().startsWith(root.getCanonicalPath() + File.separator))
                throw new java.io.IOException("Klasör yolu geçersiz.");
            new AlertDialog.Builder(this).setTitle("Bu klasörü site olarak kullan?")
                    .setMessage(folder.getPath() + "\n\nDosyalar kopyalanmaz. PHP, FTP, GitHub ve geri yükleme işlemleri bu klasörü doğrudan değiştirebilir. Stable sürümle aynı klasörü seçmeyin; harici dosyalar uygulamalar arasında yalıtılmaz.")
                    .setPositiveButton("Kullan", (dialog, which) -> {
                        if (busy || WebService.active) return;
                        getSharedPreferences("site-location", MODE_PRIVATE).edit().putString("external", folder.getPath()).apply();
                        WebService.status = "Yerel site klasörü: " + folder.getPath();
                        Toast.makeText(this, WebService.status, Toast.LENGTH_LONG).show();
                    }).setNegativeButton("İptal", null).show();
        } catch (Exception error) {
            Toast.makeText(this, error.getMessage(), Toast.LENGTH_LONG).show();
        }
    }

    private void showGitHubPull() {
        if (busy || WebService.active) return;
        android.content.SharedPreferences saved = getSharedPreferences("github-site", MODE_PRIVATE);
        LinearLayout form = new LinearLayout(this);
        form.setOrientation(LinearLayout.VERTICAL);
        form.setPadding(24, 8, 24, 8);
        info(form, "Site dosyaları güncellenir, yerel kayıtlar korunur.");
        EditText source = new EditText(this);
        source.setSingleLine(true);
        source.setHint("GitHub deposu (kullanıcı/depo)");
        source.setText(saved.getString("repository", ""));
        form.addView(source);
        EditText branch = new EditText(this);
        branch.setSingleLine(true);
        branch.setHint("Dal veya etiket (boşsa varsayılan dal)");
        branch.setText(saved.getString("ref", ""));
        form.addView(branch);
        EditText secret = new EditText(this);
        secret.setSingleLine(true);
        secret.setInputType(android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD);
        secret.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        secret.setHint("Özel depo için okuma tokeni (kaydedilmez)");
        form.addView(secret);
        Spinner mode = new Spinner(this);
        mode.setAdapter(new ArrayAdapter<>(this, android.R.layout.simple_spinner_dropdown_item,
                new String[]{"Tüm siteyi çek", "Son değişiklikleri çek"}));
        form.addView(mode);
        AlertDialog dialog = new AlertDialog.Builder(this).setTitle("GitHub’dan siteyi çek").setView(form)
                .setPositiveButton("Siteyi çek", null).setNeutralButton("Karşıdan eşitle", null)
                .setNegativeButton("İptal", null).create();
        dialog.show();
        View.OnClickListener pull = view -> {
            if (busy || WebService.active) return;
            boolean sync = view == dialog.getButton(AlertDialog.BUTTON_NEUTRAL);
            String repository;
            try { repository = GitHubSite.repository(source.getText().toString()); }
            catch (IllegalArgumentException error) { source.setError(error.getMessage()); return; }
            String ref = branch.getText().toString().trim();
            String token = secret.getText().toString().trim();
            if (!token.isEmpty() && !token.matches("[A-Za-z0-9_]+")) {
                secret.setError("Geçerli bir GitHub tokeni girin.");
                return;
            }
            boolean changes = sync || mode.getSelectedItemPosition() == 1;
            String previous = repository.equals(saved.getString("repository", "")) &&
                    ref.equals(saved.getString("ref", "")) && RuntimeFiles.siteRelative(this).equals(saved.getString("directory", "")) ? saved.getString("commit", "") : "";
            secret.setText("");
            dialog.dismiss();
            String directory = RuntimeFiles.siteRelative(this);
            if (!changes) {
                applyGitHub(repository, ref, token, previous, directory, null, false);
                return;
            }
            runTransfer("GitHub dosyaları taranıyor…", () -> {
                org.json.JSONObject input = githubInput(repository, ref, token, previous, directory, true)
                        .put("scan", true).put("sync", sync);
                org.json.JSONObject result = new FtpScreen(this).execute(input, value -> WebService.status = value);
                WebService.status = "GitHub taraması tamamlandı.";
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) return;
                    AlertDialog.Builder review = new AlertDialog.Builder(this).setTitle("GitHub tarama sonucu")
                            .setMessage(result.optString("summary")).setNegativeButton("Kapat", null);
                    if (result.optInt("changed") > 0) review.setPositiveButton("Güncelle", (d, which) ->
                            applyGitHub(repository, ref, token, previous, directory, result.optString("review"), sync));
                    review.show();
                });
            });
        };
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(pull);
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(pull);
    }

    private org.json.JSONObject githubInput(String repository, String ref, String token,
            String previous, String directory, boolean changes) throws org.json.JSONException {
        return new org.json.JSONObject().put("mode", changes ? "github-changes" : "github-head")
                .put("repository", repository).put("ref", ref).put("token", token).put("previous", previous)
                .put("target", RuntimeFiles.transferTarget(this)).put("work", "/aws/github-work");
    }

    private void applyGitHub(String repository, String ref, String token,
            String previous, String directory, String review, boolean sync) {
        if (busy || WebService.active || GameSync.selected(this) || !directory.equals(RuntimeFiles.siteRelative(this))) {
            Toast.makeText(this, "Önce sunucuyu durdurup site klasörünü tekrar kontrol edin.", Toast.LENGTH_LONG).show();
            return;
        }
        runTransfer("Site GitHub’dan çekiliyor…", () -> {
            org.json.JSONObject input = githubInput(repository, ref, token, previous, directory, review != null);
            if (review != null) input.put("review", review).put("sync", sync);
            org.json.JSONObject reply = new FtpScreen(this).execute(input, value -> WebService.status = value);
            String revision = reply.getString("sha");
            if (review == null) {
                File archive = File.createTempFile("github-site-", ".zip", getCacheDir());
                try {
                    GitHubSite.download(repository, revision, token, archive);
                    SiteImport.replace(this, Uri.fromFile(archive), true);
                } finally {
                    if (!archive.delete()) Diagnostics.add("Geçici GitHub arşivi silinemedi");
                }
            }
            if (!sync) getSharedPreferences("github-site", MODE_PRIVATE).edit()
                    .putString("repository", repository).putString("ref", ref).putString("commit", revision)
                    .putString("directory", directory).apply();
            String message = review != null ? "Uygulanan dosya değişikliği: " + reply.getInt("changed")
                    : "Site GitHub’dan indirildi ve aktarıldı. Sunucuyu başlatabilirsiniz.";
            String summary = reply.has("totals") ? message + "\n\n" + reply.optString("totals") : message;
            WebService.status = message;
            runOnUiThread(() -> {
                if (isFinishing() || isDestroyed()) return;
                new AlertDialog.Builder(this).setTitle("Site güncellendi")
                        .setMessage(summary).setPositiveButton("Tamam", null).show();
            });
        });
    }

    private void showTunnelConfig() {
        LinearLayout form = new LinearLayout(this);
        form.setOrientation(LinearLayout.VERTICAL);
        form.setPadding(24, 8, 24, 8);
        info(form, "Cloudflare named tunnel public hostname hedefi: http://127.0.0.1:" + WebService.preferredPort(this) + " (Stable ile aynı; hangisi çalışıyorsa o yanıt verir).");
        EditText address = new EditText(this);
        address.setSingleLine(true);
        address.setInputType(android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_URI);
        address.setHint("https://site.example.com");
        address.setText(TunnelManager.address(this));
        form.addView(address);
        boolean hasSavedToken = !TunnelManager.settings(this).getString("token", "").isEmpty();
        if (hasSavedToken) info(form, "Token kayıtlı. Boş bırakırsanız kayıtlı token kullanılır.");
        EditText token = new EditText(this);
        token.setSingleLine(true);
        token.setInputType(android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD);
        token.setHint(hasSavedToken ? "Yeni tünel tokeni (isteğe bağlı)" : "Tünel tokeni");
        token.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        form.addView(token);
        add(form, "Panodan token yapıştır", view -> {
            ClipboardManager clipboard = getSystemService(ClipboardManager.class);
            ClipData clip = clipboard.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                token.setError("Pano boş. Cloudflare’de Token satırındaki kopyala simgesine basın.");
                return;
            }
            CharSequence value = clip.getItemAt(0).getText();
            try {
                token.setText(TunnelManager.parseToken(value == null ? "" : value.toString()));
                token.setError(null);
                Toast.makeText(this, "Token panodan alındı. Kaydet’e dokunun.", Toast.LENGTH_SHORT).show();
            } catch (IllegalArgumentException error) {
                token.setError(error.getMessage());
            }
        });
        CheckBox reconnect = new CheckBox(this);
        reconnect.setText("Otomatik yeniden bağlan");
        reconnect.setChecked(TunnelManager.settings(this).getBoolean("reconnect", true));
        form.addView(reconnect);
        AlertDialog dialog = new AlertDialog.Builder(this).setTitle("Tünel ayarları").setView(form)
                .setPositiveButton("Kaydet", null).setNegativeButton("İptal", null).create();
        dialog.getWindow();
        dialog.show();
        dialog.getWindow().addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            String error = TunnelManager.save(this, address.getText().toString().trim(),
                    token.getText().toString(), reconnect.isChecked());
            if (error == null) {
                dialog.dismiss();
                Toast.makeText(this, "Tünel ayarları ve token kaydedildi.", Toast.LENGTH_LONG).show();
            } else Toast.makeText(this, error, Toast.LENGTH_LONG).show();
        });
    }

    boolean beginFtpOperation() {
        if (busy || WebService.active) return false;
        busy = true;
        return true;
    }

    void endFtpOperation() { busy = false; }

    void exportFtpArchive() {
        if (!FtpScreen.archive(this).isFile()) return;
        Intent save = new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                .setType("application/zip").putExtra(Intent.EXTRA_TITLE, "ftp-yedek.zip");
        startActivityForResult(save, FTP_EXPORT);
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

    private boolean settingsIdle() {
        return !busy && !WebService.active && !TunnelManager.active && !TunnelManager.wanted
                && !FtpScreen.operationActive();
    }

    private boolean checkSettingsIdle() {
        if (settingsIdle()) return true;
        Toast.makeText(this, "Önce sunucuyu ve tüneli durdurun, işlemlerin bitmesini bekleyin.", Toast.LENGTH_LONG).show();
        return false;
    }

    private void chooseSettingsFile(boolean exporting) {
        if (!checkSettingsIdle()) return;
        Intent picker = new Intent(exporting ? Intent.ACTION_CREATE_DOCUMENT : Intent.ACTION_OPEN_DOCUMENT)
                .addCategory(Intent.CATEGORY_OPENABLE).setType(exporting ? "application/octet-stream" : "*/*");
        if (exporting) picker.putExtra(Intent.EXTRA_TITLE, "rust-web-server-settings.rwssettings");
        try { startActivityForResult(picker, exporting ? SETTINGS_EXPORT : SETTINGS_IMPORT); }
        catch (android.content.ActivityNotFoundException error) {
            Toast.makeText(this, "Dosya seçici bulunamadı.", Toast.LENGTH_LONG).show();
        }
    }

    private EditText backupPassword(LinearLayout form, String hint) {
        EditText field = new EditText(this);
        field.setSingleLine(true);
        field.setInputType(android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD);
        field.setImeOptions(android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        field.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        field.setSaveEnabled(false);
        field.setFilters(new android.text.InputFilter[]{new android.text.InputFilter.LengthFilter(SettingsCipher.MAX_PASSWORD + 1)});
        field.setHint(hint);
        form.addView(field);
        return field;
    }

    private static char[] passwordChars(EditText field) {
        char[] chars = new char[field.length()];
        field.getText().getChars(0, chars.length, chars, 0);
        return chars;
    }

    private void secureShow(AlertDialog dialog) {
        if (dialog.getWindow() != null)
            dialog.getWindow().addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE);
        dialog.show();
        dialog.getWindow().addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE);
    }

    private void settingsPassword(Uri uri, boolean exporting) {
        if (!checkSettingsIdle()) return;
        LinearLayout form = new LinearLayout(this);
        form.setOrientation(LinearLayout.VERTICAL);
        form.setPadding(24, 8, 24, 8);
        info(form, exporting
                ? "FTP parolası ve Cloudflare tokeni de dahil kayıtlı ayarlar şifrelenir. En az 12 karakterli güçlü bir parola kullanın. Bu parola kaydedilmez; kaybolursa yedek açılamaz. Site dosyaları ayrı ZIP yedeğindedir."
                : "Şifreli yedeğin parolasını girin. Ayarlar doğrulanır ve onayınız alınmadan kaydedilmez.");
        EditText password = backupPassword(form, "Yedek parolası");
        EditText confirm = exporting ? backupPassword(form, "Parolayı tekrar girin") : null;
        AlertDialog dialog = new AlertDialog.Builder(this)
                .setTitle(exporting ? "Ayarları dışa aktar" : "Ayarları içe aktar")
                .setView(form).setNegativeButton("İptal", null).setPositiveButton(exporting ? "Şifrele" : "Doğrula", null)
                .create();
        dialog.setOnDismissListener(d -> {
            password.getText().clear();
            if (confirm != null) confirm.getText().clear();
        });
        secureShow(dialog);
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            if (!checkSettingsIdle()) return;
            char[] secret = passwordChars(password);
            if (!SettingsCipher.validPassword(secret)) {
                java.util.Arrays.fill(secret, '\0');
                password.setError("12-1024 karakter kullanın; parola yalnız boşluk içeremez."); return;
            }
            if (confirm != null) {
                char[] repeated = passwordChars(confirm);
                boolean matches = java.util.Arrays.equals(secret, repeated);
                java.util.Arrays.fill(repeated, '\0');
                if (!matches) {
                    java.util.Arrays.fill(secret, '\0');
                    confirm.setError("Parolalar aynı değil."); return;
                }
            }
            dialog.dismiss();
            busy = true;
            WebService.status = exporting ? "Ayarlar şifreleniyor…" : "Şifreli ayarlar doğrulanıyor…";
            WORK.execute(() -> {
                org.json.JSONObject document = null;
                boolean success = false;
                try {
                    if (exporting) PortableSettings.write(this, uri, secret);
                    else document = PortableSettings.read(this, uri, secret);
                    success = true;
                    WebService.status = exporting ? "Şifreli ayar yedeği kaydedildi." : "Şifreli ayarlar doğrulandı.";
                } catch (Exception error) {
                    // Exceptions and decrypted values may contain credentials; never display or log them.
                    WebService.status = exporting ? "Ayar yedeği oluşturulamadı." :
                            "Yedek doğrulanamadı. Parolayı ve dosyayı kontrol edin.";
                } finally {
                    java.util.Arrays.fill(secret, '\0');
                    busy = false;
                }
                final org.json.JSONObject verified = document;
                final boolean ok = success;
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) return;
                    if (!exporting && ok && checkSettingsIdle()) settingsPreview(verified);
                    else Toast.makeText(this, WebService.status, Toast.LENGTH_LONG).show();
                });
            });
        });
    }

    private void settingsPreview(org.json.JSONObject document) {
        try {
            org.json.JSONObject groups = document.getJSONObject("settings");
            org.json.JSONObject ftp = groups.optJSONObject("ftp"), git = groups.getJSONObject("github"),
                    tunnel = groups.getJSONObject("tunnel"), location = groups.getJSONObject("siteLocation");
            String name = location.getString("name"), external = location.getString("external");
            boolean externalAvailable = PortableSettings.externalLocationAvailable(this, external);
            boolean internalAvailable = PortableSettings.internalLocationAvailable(this, name);
            String summary = (ftp == null ? "FTP: kayıt yok (mevcut kayıt silinir)." :
                    "FTP: " + ftp.getString("host") + ":" + ftp.getInt("port") + " · " +
                    (ftp.getBoolean("tls") ? "FTPS" : "şifresiz FTP") + " · parola dahil") +
                    "\nGitHub: " + (git.getString("repository").isEmpty() ? "kayıt yok" : git.getString("repository")) +
                    "\nCloudflare: " + (tunnel.getString("address").isEmpty() ? "kayıt yok" : tunnel.getString("address")) +
                    (tunnel.getString("token").isEmpty() ? "" : " · token dahil") +
                    "\nOtomatik yeniden bağlanma: " + (tunnel.getBoolean("reconnect") ? "açık" : "kapalı") +
                    "\n\n" + (external.isEmpty() ? "Site klasörü: " + (name.isEmpty() ? "varsayılan" : name) +
                            (internalAvailable ? "" : " (bu uygulamada yok; mevcut klasör korunacak)") :
                            "Yedekteki yerel klasör: " + external +
                            (externalAvailable ? " (isteğe bağlı)" : " (erişilemiyor; mevcut klasör korunacak)")) +
                    "\n\nMevcut kayıtlı ayarlar değiştirilecek; eski FTP/GitHub eşitleme bilgileri ve yarım kalan aktarım hazırlıkları temizlenecek. Site dosyaları değişmez. Sunucu ve tünel otomatik başlatılmaz. " +
                    "Stable ve Advanced sürümlerinde aynı Cloudflare tünelini eşzamanlı çalıştırmayın; farklı yerel portlar (8080/8090) nedeniyle trafik yanlış sunucuya gidebilir.";
            LinearLayout form = new LinearLayout(this);
            form.setOrientation(LinearLayout.VERTICAL);
            form.setPadding(24, 8, 24, 8);
            TextView message = info(form, summary);
            message.setTextIsSelectable(false);
            CheckBox externalOptIn = new CheckBox(this);
            if (externalAvailable) {
                externalOptIn.setText("Bu yerel klasörü kullan (diğer sürümle paylaşmadığımı onaylıyorum)");
                form.addView(externalOptIn);
            }
            ScrollView scroll = new ScrollView(this);
            scroll.addView(form);
            AlertDialog review = new AlertDialog.Builder(this).setTitle("Ayarları geri yükle?")
                    .setView(scroll).setNegativeButton("İptal", null)
                    .setPositiveButton("Geri yükle", (d, w) -> applySettings(document, externalOptIn.isChecked())).create();
            secureShow(review);
        } catch (Exception error) {
            Toast.makeText(this, "Ayarlar doğrulanamadı.", Toast.LENGTH_LONG).show();
        }
    }

    private void applySettings(org.json.JSONObject document, boolean useExternal) {
        if (!checkSettingsIdle()) return;
        busy = true;
        WebService.status = "Ayarlar geri yükleniyor…";
        WORK.execute(() -> {
            try {
                if (WebService.active || TunnelManager.active || TunnelManager.wanted || FtpScreen.operationActive())
                    throw new java.io.IOException("İşlem sürüyor.");
                PortableSettings.apply(this, document, useExternal);
                WebService.status = "Ayarlar geri yüklendi. Sunucu kapalı.";
            } catch (Exception error) {
                WebService.status = "Ayarlar geri yüklenemedi.";
            } finally { busy = false; }
            runOnUiThread(() -> {
                if (!isFinishing() && !isDestroyed())
                    Toast.makeText(this, WebService.status, Toast.LENGTH_LONG).show();
            });
        });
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
            clipboard.setPrimaryClip(ClipData.newPlainText("Rust Web Server Advanced Tanılama", report));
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
        if (request == SITES_FOLDER) {
            if (result == RESULT_OK && data != null && sites != null) sites.folderPicked(data.getData());
            return;
        }
        if (request == BACKUP_FOLDER) {
            if (result == RESULT_OK && data != null && backupScreen != null) backupScreen.folderPicked(data.getData());
            return;
        }
        if (request == LOG_EXPORT) {
            if (result == RESULT_OK && data != null && data.getData() != null && monitor != null) monitor.export(data.getData());
            return;
        }
        if (request == SETTINGS_EXPORT || request == SETTINGS_IMPORT) {
            if (result == RESULT_OK && data != null && data.getData() != null)
                settingsPassword(data.getData(), request == SETTINGS_EXPORT);
            return;
        }
        if (request == ALL_FILES) {
            if (RuntimeFiles.externalAccess()) openLocalFolderPicker();
            else Toast.makeText(this, "Dosya erişim izni verilmedi.", Toast.LENGTH_LONG).show();
            return;
        }
        if (request == LOCAL_FOLDER) {
            if (result == RESULT_OK && data != null) selectLocalFolder(data.getData());
            return;
        }
        if (request == FTP_EXPORT && result == RESULT_OK && data != null && data.getData() != null) {
            runTask("FTP ZIP yedeği kaydediliyor…", () -> {
                try (java.io.InputStream input = new java.io.FileInputStream(FtpScreen.archive(this));
                     java.io.OutputStream output = getContentResolver().openOutputStream(data.getData(), "wt")) {
                    if (output == null) throw new java.io.IOException("ZIP hedefi açılamadı.");
                    RuntimeFiles.copy(input, output);
                }
                WebService.status = "FTP ZIP yedeği kaydedildi.";
                runOnUiThread(() -> {
                    if (!isFinishing() && !isDestroyed())
                        Toast.makeText(this, WebService.status, Toast.LENGTH_LONG).show();
                });
            });
            return;
        }
        if ((request == IMPORT || request == RESTORE) && GameSync.selected(this)) return;
        if (request == IMPORT && result == RESULT_OK && data != null && !WebService.active) {
            Uri uri = data.getData();
            runTask("Site aktarılıyor…", () -> {
                SiteImport.replace(this, uri, true);
                WebService.status = "Site hazır. Başlat’a dokunun.";
            });
        } else if (request == BACKUP && result == RESULT_OK && data != null && !WebService.active) {
            Uri uri = data.getData();
            runTask("Site yedekleniyor…", () -> {
                RuntimeFiles.requireExternal(this);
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

    private void refreshUpdatePanel() {
        Updates.Offer offer = updateOffer;
        StringBuilder details = new StringBuilder("Yüklü sürüm: ").append(installedVersionLabel)
                .append("\nSon sürüm: ");
        if (offer == null) {
            details.append("—");
        } else {
            details.append(offer.latestName()).append(" (").append(offer.latestCode()).append(")");
            details.append(offer.available() ? "\nYeni sürüm mevcut." : "\nUygulama güncel.");
            if (offer.available()) {
                details.append("\nTam APK: ").append(Updates.mb(offer.fullSize()));
                if (offer.partial()) {
                    long saved = offer.fullSize() - offer.partialSize();
                    details.append("\nParça güncelleme: ").append(Updates.mb(offer.partialSize()))
                            .append("\nİndirme tasarrufu: ").append(Updates.mb(saved))
                            .append(" (%").append(String.format(java.util.Locale.ROOT, "%.1f",
                                    100.0 * saved / offer.fullSize())).append(")");
                } else {
                    details.append("\nBu sürüm için uygun parça paketi bulunamadı.");
                }
            }
        }
        updateText(updateDetails, details.toString());
        update.setEnabled(!busy);
        boolean available = offer != null && offer.available();
        downloadUpdate.setVisibility(available ? View.VISIBLE : View.GONE);
        downloadUpdate.setEnabled(!busy && available);
        Updates.Download ready = readyUpdate;
        if (available) updateText(downloadUpdate, ready != null && ready.apk.isFile()
                ? "Kuruluma hazır — Kur" : offer.partial()
                ? "Parça güncellemeyi indir (" + Updates.mb(offer.partialSize()) + ")"
                : "Tam APK indir (" + Updates.mb(offer.fullSize()) + ")");
        UpdateState state = updateState;
        String progressText = state.stage;
        boolean known = state.total > 0;
        int percent = known ? (int)Math.min(100, Math.max(0, state.done * 100 / state.total)) : 0;
        if (known) progressText += "\n" + Updates.mb(state.done) + " / " + Updates.mb(state.total) + " · %" + percent;
        updateText(updateProgressText, progressText);
        updateProgress.setVisibility(updating || known ? View.VISIBLE : View.GONE);
        updateProgress.setIndeterminate(updating && !known);
        if (known) updateProgress.setProgress(percent);
    }

    private static void reportUpdateProgress(String stage, long done, long total) {
        updateState = new UpdateState(stage, done, total);
    }

    // Update status belongs to the version page, not the server's unrelated mutable status line.
    private void runUpdateTask(String message, Task task) {
        if (busy) return;
        busy = true;
        updating = true;
        reportUpdateProgress(message, 0, 0);
        refreshUpdatePanel();
        WORK.execute(() -> {
            try { task.run(); }
            catch (Exception error) {
                reportUpdateProgress("Hata: " + error.getMessage(), 0, 0);
                Diagnostics.add("Güncelleme hatası: " + error.getClass().getSimpleName());
            } finally { updating = false; busy = false; }
        });
    }

    private void checkUpdates() {
        if (busy) return;
        checkedOnce = true;
        updateOffer = null;
        readyUpdate = null;
        runUpdateTask("Güncellemeler kontrol ediliyor…", () -> {
            Updates.Offer offer = Updates.check(getApplicationContext(), MainActivity::reportUpdateProgress);
            updateOffer = offer;
            reportUpdateProgress(offer.available() ? "İndirmeye hazır; henüz paket indirilmedi." :
                    "Uygulama güncel.", 0, 0);
        });
    }

    private void chooseUpdateDownload() {
        Updates.Offer offer = updateOffer;
        if (offer == null || !offer.available() || busy) return;
        Updates.Download ready = readyUpdate;
        if (ready != null && ready.apk.isFile()) {
            requestInstall(ready.apk);
            return;
        }
        readyUpdate = null;
        if (offer.partial()) downloadPartial(offer);
        else {
            pendingUpdate = new Updates.FullRequired(offer, "Kurulu APK için uygun parça güncelleme yok.");
            showPendingUpdate();
        }
    }

    private void downloadPartial(Updates.Offer offer) {
        runUpdateTask("Parça güncelleme hazırlanıyor…", () -> {
            try {
                recordUpdate(Updates.download(getApplicationContext(), offer, MainActivity::reportUpdateProgress));
            } catch (Updates.FullRequired consent) {
                reportUpdateProgress(consent.getMessage(), 0, 0);
                pendingUpdate = consent;
            }
        });
    }

    private void recordUpdate(Updates.Download result) {
        if (result == null) {
            reportUpdateProgress("Uygulama güncel. Bilgileri yenileyin.", 0, 0);
            updateOffer = null;
            readyUpdate = null;
            return;
        }
        reportUpdateProgress("Güncelleme doğrulandı.", result.transferred, result.transferred);
        readyUpdate = result;
        pendingUpdate = result;
    }

    private void clearUpdate() {
        pendingUpdate = null;
        updateDialog = null;
    }

    // Results survive a fold/unfold configuration change while the worker is active.
    // The new activity presents the same pending dialog rather than losing consent or download state.
    private void showPendingUpdate() {
        Object pending = pendingUpdate;
        if (pending == null || updateDialog != null || isFinishing() || isDestroyed()) return;
        AlertDialog.Builder dialog = new AlertDialog.Builder(this);
        if (pending instanceof Updates.FullRequired) {
            Updates.FullRequired consent = (Updates.FullRequired) pending;
            dialog.setTitle("Parça güncelleme kullanılamıyor")
                    .setMessage(consent.getMessage() + "\n" + consent.tag() + " tam APK: " +
                            Updates.mb(consent.size()) + ". Tam APK yalnızca onayınızla indirilecek.")
                    .setPositiveButton("Tam APK indir", (d, which) -> {
                        clearUpdate();
                        runUpdateTask("Tam APK indiriliyor…", () -> recordUpdate(Updates.downloadFull(
                                getApplicationContext(), consent.offer, MainActivity::reportUpdateProgress)));
                    })
                    .setNeutralButton("Yeniden dene", (d, which) -> { clearUpdate(); checkUpdates(); })
                    .setNegativeButton("Sonra", (d, which) -> clearUpdate());
        } else if (pending instanceof Updates.Download) {
            Updates.Download result = (Updates.Download) pending;
            String detail = result.partial
                    ? "Parça güncelleme: " + Updates.mb(result.transferred) +
                            "\nKurulum APK’sı: " + Updates.mb(result.apk.length())
                    : "Tam APK: " + Updates.mb(result.transferred);
            dialog.setTitle("İndirme başarılı")
                    .setMessage(detail + "\nAPK doğrulandı. Yüklemek için Kur’a dokunun.")
                    .setPositiveButton("Kur", (d, which) -> { clearUpdate(); requestInstall(result.apk); })
                    .setNegativeButton("Sonra", (d, which) -> clearUpdate());
        } else { clearUpdate(); return; }
        updateDialog = dialog.setOnCancelListener(d -> clearUpdate()).create();
        updateDialog.show();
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
        reportUpdateProgress("APK Android yükleyicisine gönderildi.", 0, 0);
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

    /** Ağ aktarımı: uygulama arka plana alınsa da ön plan hizmetiyle sürer. */
    private void runTransfer(String message, Task task) {
        if (busy) return;
        TransferService.Hold hold = TransferService.begin(this, message, () -> WebService.status, null, null);
        runTask(message, () -> {
            try { task.run(); }
            finally { hold.close(); }
        });
    }

    @Override protected void onResume() {
        super.onResume();
        if (!busy) GameSync.shortenFolder(this);
        GameSync.activity(this, true);
        notificationPermission.setVisibility(WebService.notificationEnabled(this) ? View.GONE : View.VISIBLE);
        resumed = true;
        if (monitor != null) monitor.onActivityResumed();
        handler.removeCallbacks(refresh);
        handler.post(refresh);
    }

    @Override protected void onPause() {
        GameSync.activity(this, false);
        resumed = false;
        if (monitor != null) monitor.onActivityPaused();
        handler.removeCallbacks(refresh);
        super.onPause();
    }

    @Override protected void onDestroy() {
        handler.removeCallbacks(refresh);
        if (updateDialog != null) updateDialog.dismiss();
        updateDialog = null;
        super.onDestroy();
    }
}
