package dev.localweb.server;

import android.app.AlertDialog;
import android.content.Context;
import android.content.SharedPreferences;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.text.InputType;
import android.util.Base64;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.*;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.KeyStore;
import java.security.MessageDigest;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.AtomicBoolean;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Opt-in, one-direction release sync for the separate, stateless ESL site only. */
final class GameSync {
    private static final String API = "https://api.github.com/repos/topgun1111/Ai-Games";
    // Depo herkese açık: anahtar yoksa dosyalar API sınırına takılmayan bu adresten iner.
    private static final String DOWNLOADS = "https://github.com/topgun1111/Ai-Games/releases/download/";
    // Anahtarsız API sınırı IP başına saatte 60 istek; telefon ve PC aynı ağı paylaşabilir.
    private static final long ANONYMOUS_INTERVAL = 5 * 60 * 1000L;
    private static volatile long lastAnonymous;
    private static final String ALIAS = "advanced-esl-github-sync-v1";
    private static final long MAX_FILE = 512L * 1024 * 1024, MAX_TOTAL = 4L * 1024 * 1024 * 1024;
    // MAX_ASSETS: bir GitHub sürümündeki dosya; MAX_FILES: paketlerin (şema 2) içindeki oyun dosyası.
    private static final int MAX_ASSETS = 805, MAX_FILES = 20000, MAX_MANIFEST = 8 * 1024 * 1024;
    private static final Set<String> EXTENSIONS = new HashSet<>(Arrays.asList(
        "html","htm","js","mjs","css","json","wasm","png","jpg","jpeg","gif","webp","avif","svg","ico",
        "mp3","wav","ogg","oga","opus","m4a","aac","mp4","webm","glb","gltf","bin","ktx","ktx2","basis",
        "woff","woff2","ttf","otf","txt","php"));
    private static final ScheduledExecutorService WORK = Executors.newSingleThreadScheduledExecutor();
    private static final AtomicBoolean RUNNING = new AtomicBoolean();
    private static volatile long generation;
    private static volatile boolean foreground;
    private static volatile int activities;
    private static ScheduledFuture<?> periodic;
    private static volatile String status = "Henüz eşitlenmedi.";
    // Yalnız RUNNING sahibi değiştirir: süren indirme, uygulama arka plandayken de tamamlanır.
    private static volatile TransferService.Hold hold;

    private GameSync() {}
    private static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences("esl-github-sync", Context.MODE_PRIVATE);
    }
    static boolean selected(Context c) {
        String name = prefs(c).getString("folder", "");
        return !name.isEmpty() && name.equals(RuntimeFiles.siteName(c)) && RuntimeFiles.externalPath(c).isEmpty();
    }
    private static boolean active() { return foreground || activities > 0; }
    static synchronized void activity(Context c, boolean started) {
        activities = Math.max(0, activities + (started ? 1 : -1));
        schedule(c.getApplicationContext());
    }
    static synchronized void foreground(Context c, boolean started) {
        foreground = started;
        schedule(c.getApplicationContext());
    }
    private static void schedule(Context c) {
        if (active()) {
            if (periodic == null || periodic.isCancelled())
                periodic = WORK.scheduleWithFixedDelay(() -> {
                    if (prefs(c).getBoolean("auto", false)) run(c, true);
                }, 0, 60, TimeUnit.SECONDS);
        } else if (periodic != null) {
            // Yalnız yeni kontroller durur; başlamış eşitleme arka planda tamamlanır.
            periodic.cancel(false);
            periodic = null;
        }
    }
    private static synchronized void configure(Context c, boolean auto) {
        generation++;
        prefs(c).edit().putBoolean("auto", auto).apply();
        schedule(c.getApplicationContext());
    }
    static boolean busy() { return RUNNING.get(); }
    private static TransferService.Hold hold(Context c) {
        return TransferService.begin(c, "ESL oyunları eşitleniyor", () -> status, "Durdur", GameSync::cancel);
    }
    /** Süren eşitlemeyi durdurur; doğrulanmış dosyalar sonraki deneme için saklanır. */
    private static synchronized void cancel() {
        if (!busy()) return;
        generation++;
        status = "Eşitleme durduruluyor…";
    }
    private static void request(Context context) {
        Context c = context.getApplicationContext();
        if (!active() || !RUNNING.compareAndSet(false, true)) return;
        long epoch = generation;
        hold = hold(c);
        WORK.execute(() -> perform(c, false, epoch));
    }
    private static void run(Context c, boolean auto) {
        if (auto && !prefs(c).contains("ciphertext") && lastAnonymous != 0
                && android.os.SystemClock.elapsedRealtime() - lastAnonymous < ANONYMOUS_INTERVAL) return;
        if (!RUNNING.compareAndSet(false, true)) return;
        perform(c, auto, generation);
    }
    private static void check(Context c, boolean auto, long epoch) throws SyncError {
        if (epoch != generation || (auto && !prefs(c).getBoolean("auto", false)))
            throw new SyncError("Eşitleme durduruldu. İnen dosyalar korundu.");
    }
    private static void perform(Context c, boolean auto, long epoch) {
        try {
            check(c, auto, epoch);
            String token = loadToken(c);
            if (token.isEmpty()) lastAnonymous = android.os.SystemClock.elapsedRealtime();
            synchronize(c, token, auto, epoch);
        } catch (SyncError e) {
            status = e.getMessage();
        } catch (Exception e) {
            // No exception detail: download redirects may include signed URLs.
            status = "Eşitleme tamamlanamadı (" + e.getClass().getSimpleName() + "). Önceki sürüm korundu.";
        } finally {
            TransferService.Hold current = hold;
            hold = null;
            if (current != null) current.close();
            RUNNING.set(false);
        }
    }

    static void show(MainActivity owner, boolean maySelect) {
        SharedPreferences p = prefs(owner);
        LinearLayout form = new LinearLayout(owner);
        form.setOrientation(LinearLayout.VERTICAL);
        int pad = (int)(16 * owner.getResources().getDisplayMetrics().density);
        form.setPadding(pad, 0, pad, pad);
        TextView desc = new TextView(owner);
        desc.setText("Ai-Games deposunun yayımlanmış oyun sürümleri. Yalnız bu özelliğe ayrılan siteye yazılır; mevcut siteler korunur. Depo herkese açık olduğu için anahtar gerekmez; boş bırakabilirsiniz.");
        form.addView(desc);
        TextView current = new TextView(owner);
        current.setText(status + "\nSürüm: " + p.getString("release", "—") + "\nSeçili site: " + (selected(owner) ? "ESL oyun sitesi" : "Diğer site"));
        form.addView(current);
        EditText token = new EditText(owner);
        token.setSingleLine(true);
        token.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        token.setHint(p.contains("ciphertext") ? "Anahtar kayıtlı; değiştirmek için girin" : "GitHub anahtarı (isteğe bağlı)");
        form.addView(token);
        CheckBox auto = new CheckBox(owner);
        auto.setText("Otomatik eşitle (5 dakikada bir; anahtarla 60 saniyede bir)");
        auto.setChecked(p.getBoolean("auto", false));
        form.addView(auto);
        android.widget.Button forget = new android.widget.Button(owner);
        forget.setText("GitHub anahtarını kaldır");
        forget.setOnClickListener(v -> {
            synchronized(GameSync.class) {
                generation++;
                p.edit().remove("ciphertext").remove("iv").putBoolean("auto",false).apply();
            }
            auto.setChecked(false);
            token.setText("");
            token.setHint("GitHub anahtarı (isteğe bağlı)");
            status = "GitHub anahtarı kaldırıldı; oyun dosyaları korundu.";
        });
        form.addView(forget);
        AlertDialog dialog = new AlertDialog.Builder(owner).setTitle("ESL GitHub eşitleme").setView(form)
                .setPositiveButton("Kaydet ve eşitle", null)
                .setNeutralButton("Oyun sitesini seç", null)
                .setNegativeButton("Kapat", null).show();
        android.os.Handler refresh = new android.os.Handler(android.os.Looper.getMainLooper());
        Runnable update = new Runnable() {
            @Override public void run() {
                if (!dialog.isShowing()) return;
                current.setText(status + "\nSürüm: " + p.getString("release", "—") + "\nSeçili site: " + (selected(owner) ? "ESL oyun sitesi" : "Diğer site"));
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(!busy());
                dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setEnabled(maySelect && !busy() && !WebService.active && !WebService.ready && !p.getString("release", "").isEmpty());
                refresh.postDelayed(this, 500);
            }
        };
        // Disable auto immediately if the checkbox is cleared, even during a transfer.
        auto.setOnCheckedChangeListener((view, checked) -> { if (!checked) configure(owner, false); });
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(view -> {
            try {
                String entered = token.getText().toString().trim();
                if (!entered.isEmpty()) {
                    if (entered.length() > 512 || !entered.matches("[A-Za-z0-9_]+"))
                        throw new SyncError("GitHub anahtarı biçimi geçersiz.");
                    storeToken(owner, entered);
                    token.setText("");
                    token.setHint("Anahtar kayıtlı");
                }
                configure(owner, auto.isChecked());
                request(owner);
            } catch (SyncError e) { token.setError(e.getMessage()); }
            catch (Exception e) { token.setError("Anahtar güvenli biçimde kaydedilemedi."); }
        });
        dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(view -> {
            if (!maySelect || busy() || WebService.active || FtpScreen.operationActive()) return;
            try {
                String name = p.getString("folder", "");
                File root = root(owner, false);
                String release = p.getString("release", "");
                if (!release.matches("[0-9a-f]{40}") || !new File(root, "index.html").isFile())
                    throw new SyncError("Önce başarılı bir eşitleme yapın.");
                new AlertDialog.Builder(owner).setTitle("ESL oyun sitesi")
                    .setMessage("Yalnız ayrı, eşitlenen oyun sitesi seçilecek. Diğer site klasörleri değiştirilmeyecek. Sunucuyu kendiniz başlatın.")
                    .setNegativeButton("İptal", null).setPositiveButton("Seç", (d,w) -> {
                        if (busy() || WebService.active || FtpScreen.operationActive()) return;
                        owner.getSharedPreferences("site-location", Context.MODE_PRIVATE).edit()
                            .putString("name", name).remove("external").apply();
                        Toast.makeText(owner, "ESL oyun sitesi seçildi.", Toast.LENGTH_LONG).show();
                    }).show();
            } catch (Exception e) { Toast.makeText(owner, "Önce başarılı bir eşitleme yapın.", Toast.LENGTH_LONG).show(); }
        });
        dialog.setOnDismissListener(d -> refresh.removeCallbacks(update));
        refresh.post(update);
    }

    private static SecretKey key(boolean create) throws Exception {
        KeyStore ks = KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        if (ks.containsAlias(ALIAS)) return (SecretKey)ks.getKey(ALIAS, null);
        if (!create) throw new SyncError("GitHub anahtarı yeniden girilmeli.");
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        generator.init(new KeyGenParameterSpec.Builder(ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
        return generator.generateKey();
    }
    private static synchronized void storeToken(Context c, String token) throws Exception {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key(true));
        if (!prefs(c).edit().putString("ciphertext", Base64.encodeToString(cipher.doFinal(token.getBytes(StandardCharsets.UTF_8)), Base64.NO_WRAP))
                .putString("iv", Base64.encodeToString(cipher.getIV(), Base64.NO_WRAP)).commit())
            throw new SyncError("Anahtar kaydedilemedi.");
        generation++;
    }
    private static String loadToken(Context c) throws Exception {
        SharedPreferences p = prefs(c);
        if (!p.contains("ciphertext")) return "";
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, key(false), new GCMParameterSpec(128, Base64.decode(p.getString("iv",""), Base64.DEFAULT)));
        return new String(cipher.doFinal(Base64.decode(p.getString("ciphertext",""), Base64.DEFAULT)), StandardCharsets.UTF_8);
    }
    private static class SyncError extends IOException {
        SyncError(String message) { super(message); }
    }
    private static final class NotFound extends SyncError {
        NotFound() { super("GitHub HTTP 404. Önceki sürüm korundu."); }
    }
    private static final String NAME = "ESL-Oyunlar", OLD_NAME = "ESL-GitHub-[0-9a-f-]{36}";
    private static String freeName(File parent) throws SyncError {
        for (int i = 1; i < 10; i++) {
            String name = i == 1 ? NAME : NAME + "-" + i;
            if (!new File(parent, name).exists()) return name;
        }
        throw new SyncError("Oyun klasörü adı kullanımda.");
    }
    /**
     * Eski uzun klasör adını (ESL-GitHub-...) kısaltır; dosyalar ve site seçimi korunur.
     * Ana iş parçacığında, sunucu kapalıyken çağrılır. Olmazsa eski ad çalışmaya devam eder.
     */
    static void shortenFolder(Context c) {
        if (WebService.active || WebService.ready || FtpScreen.operationActive() || !RUNNING.compareAndSet(false, true)) return;
        try {
            SharedPreferences p = prefs(c);
            String old = p.getString("folder", "");
            if (!old.matches(OLD_NAME)) return;
            File parent = new File(c.getFilesDir().getCanonicalFile(), "site-folders");
            File from = new File(parent, old);
            String name = null;
            if (from.isDirectory()) {
                name = freeName(parent);
                if (!from.renameTo(new File(parent, name))) return;
            } else {
                // Önceki denemede klasör taşınmış ama ayar yazılamamış olabilir.
                for (int i = 1; i < 10 && name == null; i++) {
                    String candidate = i == 1 ? NAME : NAME + "-" + i;
                    String[] marks = new File(parent, candidate).list((d, n) -> n.matches("verified-[0-9a-f]{40}"));
                    if (marks != null && marks.length > 0) name = candidate;
                }
                if (name == null) return;
            }
            SharedPreferences location = c.getSharedPreferences("site-location", Context.MODE_PRIVATE);
            boolean chosen = old.equals(location.getString("name", ""));
            if ((chosen && !location.edit().putString("name", name).commit())
                    || !p.edit().putString("folder", name).commit()) {
                if (new File(parent, name).renameTo(from)) {
                    if (chosen) location.edit().putString("name", old).commit();
                    p.edit().putString("folder", old).commit();
                }
            }
        } catch (Exception ignored) {
            // Kısaltma yalnızca görünüm içindir; eski ad geçerli kalır.
        } finally { RUNNING.set(false); }
    }
    private static File root(Context c, boolean create) throws IOException {
        SharedPreferences p = prefs(c);
        File privateFiles = c.getFilesDir().getCanonicalFile();
        String name = p.getString("folder", "");
        if (name.isEmpty() && create) {
            name = freeName(new File(privateFiles, "site-folders"));
            if (!p.edit().putString("folder", name).commit()) throw new SyncError("Site ayarı kaydedilemedi.");
        }
        if (!name.matches(OLD_NAME + "|" + NAME + "(-[2-9])?")) throw new SyncError("Yönetilen klasör ayarı geçersiz.");
        File folder = new File(privateFiles, "site-folders/" + name + "/site");
        if (!folder.getCanonicalFile().equals(folder.getAbsoluteFile())) throw new SyncError("Yönetilen klasör geçersiz.");
        if (create) mkdir(folder);
        else if (!folder.isDirectory()) throw new SyncError("Yönetilen klasör bulunamadı.");
        return folder;
    }
    private static void mkdir(File folder) throws IOException {
        if (!folder.isDirectory() && !folder.mkdirs()) throw new SyncError("Klasör oluşturulamadı.");
        if (!folder.getCanonicalFile().equals(folder.getAbsoluteFile())) throw new SyncError("Bağlantılı klasör reddedildi.");
    }

    private static HttpURLConnection connect(String address, String token, boolean asset) throws Exception {
        return connect(address, token, asset, null);
    }
    /** range: yalnız paketin bu aralığı istenir; sunucu yine de bütün dosyayı (200) gönderebilir. */
    private static HttpURLConnection connect(String address, String token, boolean asset, GamePack.Run range) throws Exception {
        URL url = new URL(address);
        for (int i = 0; i < 6; i++) {
            if (!url.getProtocol().equals("https") || url.getUserInfo() != null || url.getPort() != -1)
                throw new SyncError("Güvensiz indirme adresi reddedildi.");
            String host = url.getHost().toLowerCase(Locale.ROOT);
            boolean api = host.equals("api.github.com");
            boolean publicFile = asset && token.isEmpty() && address.startsWith(DOWNLOADS)
                    && url.toString().startsWith(DOWNLOADS);
            if (!api && !publicFile && !(asset && (host.equals("release-assets.githubusercontent.com")
                    || host.equals("objects.githubusercontent.com") || host.equals("github-releases.githubusercontent.com"))))
                throw new SyncError("Beklenmeyen indirme sunucusu reddedildi.");
            HttpURLConnection conn = (HttpURLConnection)url.openConnection();
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(15000);
            conn.setReadTimeout(20000);
            conn.setRequestProperty("User-Agent","Rust-Web-Server-Advanced");
            conn.setRequestProperty("Accept", asset ? "application/octet-stream" : "application/vnd.github+json");
            if (asset) conn.setRequestProperty("Accept-Encoding", "identity");
            if (range != null) conn.setRequestProperty("Range", "bytes=" + range.from + "-" + (range.to - 1));
            if (api) {
                if (!token.isEmpty()) conn.setRequestProperty("Authorization", "Bearer " + token);
                conn.setRequestProperty("X-GitHub-Api-Version","2022-11-28");
            }
            try {
                int code = conn.getResponseCode();
                if (code == HttpURLConnection.HTTP_OK) return conn;
                if (range != null && code == HttpURLConnection.HTTP_PARTIAL) {
                    if (GamePack.matches(conn.getHeaderField("Content-Range"), range)) return conn;
                    throw new SyncError("Beklenmeyen paket aralığı.");
                }
                if (asset && (code == 301 || code == 302 || code == 303 || code == 307 || code == 308)) {
                    String location = conn.getHeaderField("Location");
                    if (location == null) throw new SyncError("İndirme yönlendirmesi eksik.");
                    url = new URL(url,location);
                } else if (token.isEmpty() && (code == 403 || code == 429))
                    throw new SyncError("GitHub istek sınırı doldu. Bir saat içinde tekrar denenir; önceki sürüm korundu.");
                else if (code == 404) throw new NotFound();
                else throw new SyncError("GitHub HTTP " + code + ". Önceki sürüm korundu.");
            } catch (Exception e) { conn.disconnect(); throw e; }
            conn.disconnect();
        }
        throw new SyncError("Çok fazla indirme yönlendirmesi.");
    }
    private static byte[] fetchBytes(String address, String token, boolean asset, int limit) throws Exception {
        HttpURLConnection conn = connect(address, token, asset);
        try (InputStream in = conn.getInputStream(); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[32768];
            int n;
            while ((n = in.read(buffer)) != -1) {
                if (n > limit - out.size()) throw new SyncError("GitHub yanıtı fazla büyük.");
                out.write(buffer, 0, n);
            }
            return out.toByteArray();
        } finally { conn.disconnect(); }
    }
    private static final class Asset {
        final long id, size;
        final String digest, publicUrl;
        Asset(JSONObject o, String tag) throws Exception {
            String name = o.getString("name");
            publicUrl = name.matches("game-manifest\\.json|(file|pack)-[0-9a-f]{64}") ? DOWNLOADS + tag + "/" + name : "";
            id = whole(o, "id"); size = whole(o, "size");
            digest = o.isNull("digest") ? "" : o.optString("digest","");
            if (id <= 0 || size < 0 || (!digest.isEmpty() && !digest.matches("sha256:[0-9a-f]{64}")))
                throw new SyncError("Geçersiz GitHub sürüm varlığı.");
        }
        String url(String token) throws SyncError {
            if (!token.isEmpty()) return API + "/releases/assets/" + id;
            if (publicUrl.isEmpty()) throw new SyncError("Beklenmeyen sürüm dosyası adı.");
            return publicUrl;
        }
    }
    private static long whole(JSONObject o,String field) throws Exception {
        Object n = o.get(field);
        if (!(n instanceof Integer) && !(n instanceof Long)) throw new SyncError("Geçersiz sayısal manifest alanı.");
        return ((Number)n).longValue();
    }
    private static String hash(byte[] data) throws Exception { return hex(MessageDigest.getInstance("SHA-256").digest(data)); }
    private static String hex(byte[] bytes) {
        StringBuilder s = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) s.append(String.format(Locale.ROOT,"%02x",b & 255));
        return s.toString();
    }
    private static boolean verify(File file,long size,String digest) throws Exception {
        if (!file.isFile() || file.length() != size || !file.getCanonicalFile().equals(file.getAbsoluteFile())) return false;
        MessageDigest md = MessageDigest.getInstance("SHA-256");
        try (InputStream in = new FileInputStream(file)) {
            byte[] buffer = new byte[65536]; int n;
            while ((n = in.read(buffer)) != -1) md.update(buffer,0,n);
        }
        return hex(md.digest()).equals(digest);
    }
    private static final class Entry {
        final String path, hash;
        final long size, offset;
        final Asset asset;
        Entry(String path,long size,String hash,Asset asset,long offset) { this.path=path; this.size=size; this.hash=hash; this.asset=asset; this.offset=offset; }
    }
    static boolean safePath(String path) {
        if (path.isEmpty() || path.length() > 240 || path.endsWith("/")) return false;
        for (String part : path.split("/",-1)) {
            if (part.length() > 100 || !part.matches("[A-Za-z0-9][A-Za-z0-9._-]*") || part.endsWith(".")) return false;
            if (Arrays.asList("data","sessions","node_modules","backups","private","logs","secrets").contains(part.toLowerCase(Locale.ROOT))) return false;
            String stem = part.split("\\.",2)[0].toUpperCase(Locale.ROOT);
            if (stem.matches("CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9]")) return false;
        }
        int dot = path.lastIndexOf('.');
        return dot > path.lastIndexOf('/') && EXTENSIONS.contains(path.substring(dot+1).toLowerCase(Locale.ROOT));
    }
    private static boolean deployment(JSONObject r) {
        return !r.optBoolean("draft",true) && !r.optBoolean("prerelease",true)
                && r.optString("tag_name").matches("game-deploy-[0-9a-f]{40}")
                && r.optString("published_at","").matches("[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9:]{8}Z");
    }
    /**
     * Ai-Games her yayını "latest" işaretler. Yayın listesi yalnız yedektir: GitHub aynı gün oluşan yayınları
     * saatine göre sıralamaz, bu yüzden en yenisi ilk sayfada olmayabilir.
     */
    private static JSONObject latest(Context c,String token,boolean auto,long epoch) throws Exception {
        check(c,auto,epoch);
        try {
            JSONObject marked = new JSONObject(new String(fetchBytes(API+"/releases/latest",token,false,16*1024*1024),StandardCharsets.UTF_8));
            if (deployment(marked)) return marked;
        } catch (NotFound e) { /* İşaretli yayın yok; listeye bakılır. */ }
        JSONObject best = null;
        String newest = "";
        for (int page=1;page<=3;page++) {
            check(c,auto,epoch);
            JSONArray arr = new JSONArray(new String(fetchBytes(API+"/releases?per_page=5&page="+page, token,false,16*1024*1024),StandardCharsets.UTF_8));
            for (int i=0;i<arr.length();i++) {
                JSONObject r = arr.getJSONObject(i);
                String time = r.optString("published_at","");
                if (deployment(r) && time.compareTo(newest)>0) { best = r; newest = time; }
            }
            if (arr.length()<5) break;
        }
        if (best==null) throw new SyncError("Yayımlanmış oyun paketi bulunamadı.");
        return best;
    }
    private static void synchronize(Context c,String token,boolean auto,long epoch) throws Exception {
        status = "GitHub oyun sürümü kontrol ediliyor…";
        JSONObject release = latest(c,token,auto,epoch);
        String id = release.getString("tag_name").substring("game-deploy-".length());
        SharedPreferences p = prefs(c);
        File web = root(c,true);
        File home = web.getParentFile();
        File activeIndex = new File(web,"index.html");
        File versions = new File(web,"game/releases");
        File destination = new File(versions,id);
        mkdir(versions);
        String selector = "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0;url=game/releases/"+id+"/index.html\"><title>ESL Games</title></head><body><a href=\"game/releases/"+id+"/index.html\">ESL Games</a></body></html>\n";
        // The private marker is written only after all files have been verified.
        File verified = new File(home,"verified-"+id);
        if (id.equals(p.getString("release","")) && verified.isFile() && new File(destination,"index.html").isFile()
                && activeIndex.isFile() && activeIndex.length()==selector.getBytes(StandardCharsets.UTF_8).length
                && selector.equals(new String(Files.readAllBytes(activeIndex.toPath()),StandardCharsets.UTF_8))) {
            clean(home,versions,id,null);
            status = "Güncel · " + id.substring(0,12);
            return;
        }
        // Otomatik kontrol bildirim göstermez; yeni sürüm inecekse arka plan koruması burada başlar.
        if (hold == null) hold = hold(c);
        long releaseId = whole(release, "id");
        if (releaseId <= 0) throw new SyncError("Geçersiz sürüm numarası.");
        Map<String,Asset> assets = new HashMap<>();
        for (int page = 1; page <= 9; page++) {
            check(c,auto,epoch);
            JSONArray metadata = new JSONArray(new String(fetchBytes(API+"/releases/"+releaseId+
                    "/assets?per_page=100&page="+page,token,false,4*1024*1024), StandardCharsets.UTF_8));
            for(int i=0;i<metadata.length();i++){
                JSONObject a=metadata.getJSONObject(i);
                if(assets.size()>=MAX_ASSETS || assets.put(a.getString("name"),new Asset(a,"game-deploy-"+id))!=null)
                    throw new SyncError("Tekrarlanan veya fazla GitHub sürüm varlığı.");
            }
            if(metadata.length()<100) break;
        }
        Asset ma=assets.get("game-manifest.json");
        if(ma==null || ma.size>MAX_MANIFEST) throw new SyncError("Oyun manifesti bulunamadı veya çok büyük.");
        byte[] bytes=fetchBytes(ma.url(token),token,true,MAX_MANIFEST);
        if(bytes.length!=ma.size || (!ma.digest.isEmpty() && !ma.digest.equals("sha256:"+hash(bytes))))
            throw new SyncError("Oyun manifesti doğrulanamadı.");
        JSONObject manifest=new JSONObject(new String(bytes,StandardCharsets.UTF_8));
        // Şema 1: her oyun dosyası ayrı sürüm varlığıdır. Şema 2: dosyalar pack-* paketlerinin içindedir (Ai-Games docs/GAME_DEPLOYMENT.md).
        long schema=whole(manifest,"schema");
        if((schema!=1 && schema!=2) || !id.equals(manifest.getString("releaseId"))) throw new SyncError("Oyun manifesti sürümü uyuşmuyor.");
        JSONArray files=manifest.getJSONArray("files");
        if(files.length()<1 || files.length()>MAX_FILES) throw new SyncError("Oyun dosyası sayısı geçersiz.");
        Set<String> names=new HashSet<>(), dirs=new HashSet<>();
        Map<String,String> casing=new HashMap<>();
        List<Entry> entries=new ArrayList<>();
        long total=0; boolean index=false;
        for(int i=0;i<files.length();i++){
            JSONObject f=files.getJSONObject(i);
            String path=f.getString("path"), digest=f.getString("sha256");
            long size=whole(f,"size");
            if(!safePath(path)||!digest.matches("[0-9a-f]{64}")||size<0||size>MAX_FILE||size>MAX_TOTAL-total)
                throw new SyncError("Güvensiz ya da fazla büyük oyun dosyası.");
            String lower=path.toLowerCase(Locale.ROOT);
            if(dirs.contains(lower)||!names.add(lower)) throw new SyncError("Çakışan dosya yolları.");
            String[] parts=path.split("/");
            String prefix="";
            for(int k=0;k<parts.length-1;k++){
                prefix+=(prefix.isEmpty()?"":"/")+parts[k];
                String key=prefix.toLowerCase(Locale.ROOT);
                if(names.contains(key)) throw new SyncError("Dosya ve klasör yolları çakışıyor.");
                String prior=casing.putIfAbsent(key,prefix);
                if(prior!=null&&!prior.equals(prefix)) throw new SyncError("Klasör harfleri çakışıyor.");
                dirs.add(key);
            }
            String assetName=f.getString("asset");
            Asset a=assets.get(assetName);
            long offset=schema==2?whole(f,"offset"):0;
            String content=schema==2?assetName.replaceFirst("^pack-",""):digest;
            if(!assetName.equals((schema==2?"pack-":"file-")+content) || !content.matches("[0-9a-f]{64}") || a==null
                    || (schema==1 ? a.size!=size : offset<0||offset>a.size||size>a.size-offset)
                    || (!a.digest.isEmpty()&&!a.digest.equals("sha256:"+content))) throw new SyncError("Manifest varlığı uyuşmuyor.");
            total+=size;
            entries.add(new Entry(path,size,digest,a,offset));
            if(path.equals("index.html")) index=true;
        }
        if(!index) throw new SyncError("Oyun index.html içermiyor.");
        File stage=new File(home,"staging"), cache=new File(home,"blobs");
        mkdir(cache);
        if(!destination.exists()){
            if(stage.exists()) RuntimeFiles.delete(stage);
            mkdir(stage);
            // Reuse individually verified blobs. A completed blob survives interruption.
            int needed=fetchMissing(c,token,auto,epoch,entries,cache);
            int copied=0;
            for(Entry entry:entries){
                check(c,auto,epoch);
                if(++copied%50==0) status="Hazırlanıyor: "+copied+"/"+entries.size();
                File out=new File(stage,entry.path);
                mkdir(out.getParentFile());
                Files.copy(new File(cache,entry.hash).toPath(),out.toPath());
                if(!verify(out,entry.size,entry.hash)) throw new SyncError("Hazırlanan dosya doğrulanamadı.");
            }
            check(c,auto,epoch);
            Files.move(stage.toPath(),destination.toPath(),StandardCopyOption.ATOMIC_MOVE);
            status="İndirilen: "+needed+" · yeniden kullanılan: "+(entries.size()-needed);
        }else{
            for(Entry entry:entries) {
                check(c,auto,epoch);
                if(!verify(new File(destination,entry.path),entry.size,entry.hash))
                    throw new SyncError("Mevcut değişmez sürüm bozuk. Önceki etkin sürüm korundu.");
            }
            try(java.util.stream.Stream<java.nio.file.Path> paths=Files.walk(destination.toPath())){
                java.util.Iterator<java.nio.file.Path> it=paths.iterator();
                Set<String> actual=new HashSet<>();
                while(it.hasNext()){
                    java.nio.file.Path item=it.next();
                    if(Files.isSymbolicLink(item)) throw new SyncError("Beklenmeyen bağlantı.");
                    if(Files.isRegularFile(item)) actual.add(destination.toPath().relativize(item).toString().replace(File.separatorChar,'/').toLowerCase(Locale.ROOT));
                }
                if(!actual.equals(names)) throw new SyncError("Sürüm içinde beklenmeyen dosya.");
            }
        }
        File pending=new File(home,"index.pending");
        try(FileOutputStream out=new FileOutputStream(pending)){out.write(selector.getBytes(StandardCharsets.UTF_8));out.getFD().sync();}
        // Do not switch the landing page if disabled or cancelled.
        synchronized(GameSync.class){
            check(c,auto,epoch);
            try(FileOutputStream out=new FileOutputStream(verified)){out.write(hash(bytes).getBytes(StandardCharsets.US_ASCII));out.getFD().sync();}
            Files.move(pending.toPath(),activeIndex.toPath(),StandardCopyOption.ATOMIC_MOVE,StandardCopyOption.REPLACE_EXISTING);
            p.edit().putString("release",id).apply();
        }
        Set<String> used=new HashSet<>();
        for(Entry entry:entries) used.add(entry.hash);
        long freed=clean(home,versions,id,used);
        status="Eşitlendi · "+id.substring(0,12)+" · "+entries.size()+" dosya"+(freed<1024*1024?"":" · "+freed/(1024*1024)+" MB eski dosya silindi");
    }
    /** Temizlik başarısız olsa da eşitleme geçerlidir; sonraki kontrolde yeniden denenir. */
    private static long clean(File home,File versions,String id,Set<String> used) {
        try { return GameCleanup.run(home,versions,id,used); }
        catch(Exception e) { return 0; }
    }
    /** Depoda olmayan dosyaları indirir; aynı paketteki komşu dosyalar tek istekle gelir. İndirilen dosya sayısını döndürür. */
    private static int fetchMissing(Context c,String token,boolean auto,long epoch,List<Entry> entries,File cache) throws Exception {
        Map<Asset,Map<String,GamePack.Part>> missing=new LinkedHashMap<>();
        Set<String> seen=new HashSet<>();
        int count=0;
        for(Entry e:entries){
            check(c,auto,epoch);
            if(!seen.add(e.hash)) continue;
            File blob=new File(cache,e.hash);
            if(verify(blob,e.size,e.hash)) continue;
            if(e.size==0){
                new FileOutputStream(blob).close();
                if(!verify(blob,0,e.hash)) throw new SyncError("Boş dosya doğrulanamadı.");
                continue;
            }
            missing.computeIfAbsent(e.asset,k->new LinkedHashMap<>()).put(e.hash,new GamePack.Part(e.hash,e.offset,e.size));
            count++;
        }
        int all=count;
        int[] done={0};
        for(Map.Entry<Asset,Map<String,GamePack.Part>> pack:missing.entrySet())
            for(GamePack.Run run:GamePack.runs(pack.getValue().values())){
                check(c,auto,epoch);
                status="İndiriliyor: "+(done[0]+1)+"/"+all;
                boolean whole=run.from==0 && run.to==pack.getKey().size;
                HttpURLConnection conn=connect(pack.getKey().url(token),token,true,whole?null:run);
                try(InputStream in=conn.getInputStream()){
                    long start=conn.getResponseCode()==HttpURLConnection.HTTP_PARTIAL?run.from:0;
                    GamePack.split(in,start,run,cache,()->check(c,auto,epoch),()->status="İndiriliyor: "+(++done[0])+"/"+all);
                } finally { conn.disconnect(); }
            }
        return all;
    }
}
