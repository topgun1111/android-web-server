package dev.localweb.server;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.os.Build;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.*;
import java.net.URL;
import java.net.HttpURLConnection;
import java.security.MessageDigest;
import java.util.Arrays;
import java.util.HashSet;
import java.util.Locale;
import java.util.zip.GZIPInputStream;

final class Updates {
    private static final String REPOSITORY = "topgun1111/android-web-server";
    private static final String RELEASES = "https://api.github.com/repos/" + REPOSITORY + "/releases";
    // Stable and Advanced share the repository's chronological release feed.
    // Search up to 1,000 releases; a short page means the feed is exhausted.
    private static final int RELEASE_PAGE_SIZE = 100, MAX_RELEASE_PAGES = 10;
    private static final String APK = AdvancedReleaseChannel.APK;
    private static final long MAX_APK = 250_000_000L;

    interface Progress {
        void report(String stage, long done, long total);
        default void report(String stage) { report(stage, 0, 0); }
    }

    /** Immutable snapshot of the checked release; checking never downloads an APK or a delta. */
    static final class Offer {
        private final Plan plan;
        private final Patch patch;
        final String installedName, installedHash;
        final long installedCode;
        Offer(Plan plan, Patch patch, String installedName, long installedCode, String installedHash) {
            this.plan = plan; this.patch = patch; this.installedName = installedName;
            this.installedCode = installedCode; this.installedHash = installedHash;
        }
        String latestName() { return AdvancedReleaseChannel.versionLabel(plan.tag); }
        long latestCode() { return plan.version; }
        boolean available() { return plan.version > installedCode; }
        boolean partial() { return available() && patch != null; }
        long partialSize() { return partial() ? patch.size : 0; }
        long fullSize() { return plan.size; }
    }

    static final class Download {
        final File apk;
        final long transferred;
        final boolean partial;
        Download(File apk, long transferred, boolean partial) {
            this.apk = apk; this.transferred = transferred; this.partial = partial;
        }
    }

    /** Holds the exact release the user may explicitly consent to downloading in full. */
    static final class FullRequired extends IOException {
        final Offer offer;
        FullRequired(Offer offer, String reason) { super(reason); this.offer = offer; }
        long size() { return offer.fullSize(); }
        String tag() { return offer.latestName(); }
    }

    private static final class Plan {
        final String tag, hash, assets;
        final long size, version;
        final JSONArray releaseAssets;
        final JSONObject manifest;
        Plan(JSONObject release, JSONObject manifest) throws Exception {
            tag = release.getString("tag_name");
            if (!AdvancedReleaseChannel.accepts(tag)) throw new IOException("Advanced sürüm etiketi geçersiz.");
            assets = "https://github.com/" + REPOSITORY + "/releases/download/" + tag + "/";
            hash = manifest.getString("sha256");
            size = manifest.getLong("size");
            version = manifest.getLong("versionCode");
            this.manifest = manifest;
            releaseAssets = release.getJSONArray("assets");
            JSONObject apk = asset(APK);
            if (!validHash(hash) || size < 1 || size > MAX_APK || version < 1 ||
                    apk == null || apk.optLong("size") != size || !hash.equals(assetDigest(apk)))
                throw new IOException("Güncelleme bilgileri geçersiz.");
        }
        JSONObject asset(String name) throws Exception {
            for (int i = 0; i < releaseAssets.length(); i++) {
                JSONObject item = releaseAssets.getJSONObject(i);
                if (name.equals(item.optString("name"))) return item;
            }
            return null;
        }
    }

    private static final class Patch {
        final String name, hash;
        final long size;
        Patch(String name, String hash, long size) {
            this.name = name; this.hash = hash; this.size = size;
        }
    }

    private static boolean validHash(String hash) {
        return hash != null && hash.matches("[0-9a-f]{64}");
    }

    private static String assetDigest(JSONObject asset) {
        String digest = asset.optString("digest", "");
        return digest.startsWith("sha256:") && validHash(digest.substring(7)) ? digest.substring(7) : "";
    }

    private static Patch choosePatch(Plan plan, String baseHash) throws Exception {
        Patch selected = null;
        JSONArray patches = plan.manifest.optJSONArray("patches");
        if (patches != null) for (int i = 0; i < patches.length(); i++) {
            JSONObject item = patches.optJSONObject(i);
            if (item == null || !baseHash.equals(item.optString("baseSha256"))) continue;
            String name = item.optString("name"), hash = item.optString("sha256");
            long size = item.optLong("size");
            if (!name.equals("update-" + baseHash + "-" + plan.hash + ".delta.gz") || !validHash(hash) ||
                    size <= 0 || size >= plan.size) continue;
            JSONObject asset = plan.asset(name);
            if (asset == null || asset.optLong("size") != size || !hash.equals(assetDigest(asset))) continue;
            if (selected == null || size < selected.size) selected = new Patch(name, hash, size);
        }
        // Existing releases used a single update.delta.gz without a patch hash/size in update.json.
        // The GitHub asset size/digest and final APK SHA-256 still protect reconstruction.
        JSONObject legacy = plan.manifest.optJSONObject("patch");
        if (legacy != null && baseHash.equals(legacy.optString("baseSha256"))) {
            JSONObject asset = plan.asset("update.delta.gz");
            if (asset != null) {
                long size = asset.optLong("size");
                if (size > 0 && size < plan.size && (selected == null || size < selected.size))
                    selected = new Patch("update.delta.gz", assetDigest(asset), size);
            }
        }
        return selected;
    }

    static Offer check(Context context, Progress progress) throws Exception {
        progress.report("GitHub sürümleri kontrol ediliyor…");
        if (!AdvancedReleaseChannel.PACKAGE_ID.equals(context.getPackageName()))
            throw new IOException("Advanced uygulama kimliği geçersiz.");
        JSONObject release = findAdvancedRelease();
        if (release == null) throw new IOException("Yayınlanmış Advanced sürümü bulunamadı.");
        PackageInfo current = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
        String tag = release.getString("tag_name");
        String assets = "https://github.com/" + REPOSITORY + "/releases/download/" + tag + "/";
        JSONObject manifestAsset = null;
        JSONArray releaseAssets = release.getJSONArray("assets");
        for (int i = 0; i < releaseAssets.length(); i++) {
            JSONObject item = releaseAssets.getJSONObject(i);
            if ("update.json".equals(item.optString("name"))) manifestAsset = item;
        }
        if (manifestAsset == null) throw new IOException("Güncelleme bildirimi yok.");
        progress.report("Güncelleme bilgileri doğrulanıyor…");
        byte[] bytes = readBytes(assets + "update.json", 256 * 1024);
        if (bytes.length != manifestAsset.optLong("size") || !hex(MessageDigest.getInstance("SHA-256")
                .digest(bytes)).equals(assetDigest(manifestAsset))) throw new IOException("Güncelleme bildirimi doğrulanamadı.");
        Plan plan = new Plan(release, new JSONObject(new String(bytes, "UTF-8")));
        String baseHash = "";
        Patch patch = null;
        if (plan.version > version(current)) {
            progress.report("Kurulu APK inceleniyor…");
            baseHash = hash(new File(context.getApplicationInfo().sourceDir));
            patch = choosePatch(plan, baseHash);
        }
        return new Offer(plan, patch, current.versionName, version(current), baseHash);
    }

    static Download download(Context context, Offer offer, Progress progress) throws Exception {
        Plan plan = offer.plan;
        long current = installedVersion(context);
        if (plan.version <= current) return null;
        if (offer.installedCode != current) throw new IOException("Kurulu sürüm değişti. Tekrar kontrol edin.");
        if (!offer.partial()) throw new FullRequired(offer, "Kurulu APK için uygun parça güncelleme yok.");

        File dir = updateDir(context);
        File output = new File(dir, "update.apk");
        File rebuilt = new File(dir, "update-rebuild.apk");
        output.delete(); rebuilt.delete();
        File installed = new File(context.getApplicationInfo().sourceDir);
        try {
            progress.report("Kurulu APK doğrulanıyor…");
            if (!hash(installed).equals(offer.installedHash))
                throw new FullRequired(offer, "Kurulu APK değişti. Tekrar kontrol edin.");
            Patch patch = offer.patch;
            File payload = fetch(plan.assets + patch.name, patch.size, patch.hash, dir, "Parça güncelleme", progress);
            try {
                progress.report("APK yeniden oluşturuluyor…");
                try (InputStream in = new FileInputStream(payload)) {
                    apply(installed, in, rebuilt, plan.size, progress);
                }
                progress.report("APK doğrulanıyor…");
                verify(context, rebuilt, plan);
                if (!rebuilt.renameTo(output)) throw new IOException("Güncelleme kaydedilemedi.");
                return new Download(output, patch.size, true);
            } finally { payload.delete(); }
        } catch (FullRequired error) { throw error; }
        catch (Exception error) {
            throw new FullRequired(offer, "Parça güncelleme doğrulanamadı veya indirilemedi.");
        } finally { rebuilt.delete(); }
    }

    static Download downloadFull(Context context, Offer consent, Progress progress) throws Exception {
        Plan plan = consent.plan;
        if (plan.version <= installedVersion(context)) return null;
        File dir = updateDir(context);
        File output = new File(dir, "update.apk");
        File rebuilt = new File(dir, "update-rebuild.apk");
        output.delete(); rebuilt.delete();
        File payload = fetch(plan.assets + APK, plan.size, plan.hash, dir, "Tam APK", progress);
        try {
            progress.report("APK doğrulanıyor…");
            if (!payload.renameTo(rebuilt)) throw new IOException("Güncelleme kaydedilemedi.");
            verify(context, rebuilt, plan);
            if (!rebuilt.renameTo(output)) throw new IOException("Güncelleme kaydedilemedi.");
            return new Download(output, plan.size, false);
        } finally { payload.delete(); rebuilt.delete(); }
    }

    private static File updateDir(Context context) throws IOException {
        File dir = new File(context.getCacheDir(), "updates");
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("Güncelleme klasörü oluşturulamadı.");
        File[] old = dir.listFiles();
        if (old != null) for (File file : old) {
            if (file.getName().endsWith(".part") &&
                    System.currentTimeMillis() - file.lastModified() > 7L * 24 * 60 * 60 * 1000) file.delete();
        }
        return dir;
    }

    static String mb(long bytes) {
        if (bytes < 1024) return bytes + " B";
        if (bytes < 1024 * 1024) return String.format(Locale.ROOT, "%.1f KB", bytes / 1024.0);
        return String.format(Locale.ROOT, "%.2f MB", bytes / 1048576.0);
    }

    private static File fetch(String url, long size, String digest, File dir, String label, Progress progress) throws Exception {
        if (size < 1 || size > MAX_APK) throw new IOException("Geçersiz indirme boyutu.");
        // Immutable release URL, expected size, and hash identify resumable partials.
        File part = new File(dir, "update-" + hex(MessageDigest.getInstance("SHA-256")
                .digest((url + "\n" + size + "\n" + digest).getBytes("UTF-8"))) + ".part");
        if (part.length() > size) part.delete();
        long got = part.length();
        progress.report(label + " indiriliyor…", got, size);
        if (got < size) {
            HttpURLConnection connection = connect(url);
            connection.setRequestProperty("Accept-Encoding", "identity");
            if (got > 0) connection.setRequestProperty("Range", "bytes=" + got + "-");
            try {
                int code = connection.getResponseCode();
                if (code == 206 && got > 0) {
                    String expected = "bytes " + got + "-" + (size - 1) + "/" + size;
                    if (!expected.equals(connection.getHeaderField("Content-Range"))) {
                        part.delete(); throw new IOException("Geçersiz indirme aralığı.");
                    }
                } else if (code == 200) {
                    got = 0;
                } else {
                    if (code == 416) part.delete();
                    throw new IOException("HTTP " + code);
                }
                progress.report(label + " indiriliyor…", got, size);
                long last = 0;
                try (InputStream in = connection.getInputStream();
                     OutputStream out = new BufferedOutputStream(new FileOutputStream(part, got > 0))) {
                    byte[] buffer = new byte[65536];
                    for (int count; (count = in.read(buffer)) != -1;) {
                        if (count > size - got) {
                            part.delete(); throw new IOException("İndirme beklenen boyutu aştı.");
                        }
                        out.write(buffer, 0, count); got += count;
                        long now = System.currentTimeMillis();
                        if (now - last > 250) {
                            progress.report(label + " indiriliyor…", got, size); last = now;
                        }
                    }
                }
            } finally { connection.disconnect(); }
            if (got != size) throw new IOException("Eksik indirme: " + mb(got) + " / " + mb(size));
        }
        progress.report(label + " doğrulanıyor…", size, size);
        if (!digest.isEmpty() && !hash(part).equals(digest)) {
            part.delete(); throw new IOException("İndirme SHA-256 doğrulamasından geçmedi.");
        }
        progress.report(label + " indirildi", size, size);
        return part;
    }

    @SuppressWarnings("deprecation")
    private static long version(PackageInfo info) {
        return Build.VERSION.SDK_INT >= 28 ? info.getLongVersionCode() : info.versionCode;
    }

    private static long installedVersion(Context context) throws Exception {
        return version(context.getPackageManager().getPackageInfo(context.getPackageName(), 0));
    }

    @SuppressWarnings("deprecation")
    private static void verify(Context context, File apk, Plan plan) throws Exception {
        if (apk.length() != plan.size || !hash(apk).equals(plan.hash))
            throw new IOException("Güncelleme SHA-256 doğrulamasından geçmedi.");
        PackageManager pm = context.getPackageManager();
        PackageInfo installed = pm.getPackageInfo(context.getPackageName(), PackageManager.GET_SIGNATURES);
        PackageInfo candidate = pm.getPackageArchiveInfo(apk.getPath(), PackageManager.GET_SIGNATURES);
        if (candidate == null || !AdvancedReleaseChannel.PACKAGE_ID.equals(context.getPackageName()) ||
                !AdvancedReleaseChannel.PACKAGE_ID.equals(candidate.packageName) ||
                version(candidate) != plan.version || version(candidate) <= version(installed) ||
                !sameSignatures(installed.signatures, candidate.signatures))
            throw new IOException("APK kimliği, sürümü veya imzası uyuşmuyor.");
    }

    private static boolean sameSignatures(Signature[] a, Signature[] b) {
        return a != null && b != null && a.length > 0 && b.length > 0 &&
                new HashSet<>(Arrays.asList(a)).equals(new HashSet<>(Arrays.asList(b)));
    }

    private static JSONObject findAdvancedRelease() throws Exception {
        JSONObject best = null;
        String bestTag = null;
        for (int page = 1; page <= MAX_RELEASE_PAGES; page++) {
            String url = RELEASES + "?per_page=" + RELEASE_PAGE_SIZE + "&page=" + page;
            JSONArray releases = new JSONArray(new String(readBytes(url, 8 * 1024 * 1024), "UTF-8"));
            for (int i = 0; i < releases.length(); i++) {
                JSONObject release = releases.getJSONObject(i);
                String tag = release.optString("tag_name");
                if (release.optBoolean("draft") || release.optBoolean("prerelease")
                        || !AdvancedReleaseChannel.accepts(tag)) continue;
                JSONArray assets = release.getJSONArray("assets");
                boolean hasApk = false, hasManifest = false;
                for (int j = 0; j < assets.length(); j++) {
                    String name = assets.getJSONObject(j).optString("name");
                    hasApk |= name.equals(APK);
                    hasManifest |= name.equals("update.json");
                }
                if (hasApk && hasManifest && (bestTag == null || compareTags(tag, bestTag) > 0)) {
                    best = release;
                    bestTag = tag;
                }
            }
            if (releases.length() < RELEASE_PAGE_SIZE) break;
        }
        return best;
    }

    static int compareTags(String left, String right) {
        return AdvancedReleaseChannel.compareTags(left, right);
    }

    private static HttpURLConnection connect(String url) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) new URL(url).openConnection();
        connection.setConnectTimeout(15000);
        connection.setReadTimeout(30000);
        connection.setRequestProperty("User-Agent", "Rust-Web-Server-Advanced");
        return connection;
    }

    private static byte[] readBytes(String url, int max) throws IOException {
        HttpURLConnection connection = connect(url);
        try (InputStream in = connection.getInputStream(); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[8192];
            for (int count; (count = in.read(buffer)) != -1;) {
                if (count > max - out.size()) throw new IOException("Güncelleme bilgisi çok büyük.");
                out.write(buffer, 0, count);
            }
            return out.toByteArray();
        } finally { connection.disconnect(); }
    }

    private static String hex(byte[] digest) {
        StringBuilder hex = new StringBuilder();
        for (byte b : digest) hex.append(String.format(Locale.ROOT, "%02x", b & 255));
        return hex.toString();
    }

    private static String hash(File file) throws Exception {
        MessageDigest hash = MessageDigest.getInstance("SHA-256");
        try (InputStream in = new FileInputStream(file)) {
            byte[] buffer = new byte[65536];
            int count;
            while ((count = in.read(buffer)) != -1) hash.update(buffer, 0, count);
        }
        return hex(hash.digest());
    }

    static void apply(File installed, InputStream patch, File output, long size) throws IOException {
        apply(installed, patch, output, size, (stage, done, total) -> {});
    }

    private static void apply(File installed, InputStream patch, File output, long size, Progress progress) throws IOException {
        try (DataInputStream in = new DataInputStream(new GZIPInputStream(patch));
             RandomAccessFile old = new RandomAccessFile(installed, "r");
             OutputStream out = new BufferedOutputStream(new FileOutputStream(output))) {
            if (in.readInt() != 0x41575331 || in.readLong() != size || size < 1 || size > MAX_APK)
                throw new IOException("Geçersiz güncelleme dosyası.");
            byte[] buffer = new byte[65536];
            long remaining = size, written = 0, lastReport = 0;
            progress.report("APK yeniden oluşturuluyor…", 0, size);
            while (remaining > 0) {
                int opcode = in.readUnsignedByte();
                int count = in.readInt();
                if (count <= 0 || count > remaining || opcode > 1) throw new IOException("Geçersiz güncelleme parçası.");
                if (opcode == 1) {
                    long offset = in.readLong();
                    if (offset < 0 || offset > old.length() - count) throw new IOException("Geçersiz kaynak konumu.");
                    old.seek(offset);
                }
                remaining -= count;
                while (count > 0) {
                    int n = Math.min(count, buffer.length);
                    if (opcode == 1) old.readFully(buffer, 0, n); else in.readFully(buffer, 0, n);
                    out.write(buffer, 0, n);
                    count -= n;
                    written += n;
                    long now = System.currentTimeMillis();
                    if (now - lastReport > 250) {
                        progress.report("APK yeniden oluşturuluyor…", written, size);
                        lastReport = now;
                    }
                }
            }
            if (in.read() != -1) throw new IOException("Güncelleme dosyasında fazladan veri var.");
            progress.report("APK yeniden oluşturuldu", size, size);
        } catch (IOException error) {
            output.delete();
            throw error;
        }
    }
}
