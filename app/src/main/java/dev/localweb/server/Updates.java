package dev.localweb.server;

import android.content.Context;
import org.json.JSONArray;
import org.json.JSONObject;
import java.io.*;
import java.net.URL;
import java.net.HttpURLConnection;
import java.security.MessageDigest;
import java.util.zip.GZIPInputStream;

final class Updates {
    private static final String REPOSITORY = "topgun1111/android-web-server";
    private static final String RELEASES = "https://api.github.com/repos/" + REPOSITORY + "/releases?per_page=30";

    static File download(Context context) throws Exception {
        String tag = findRustRelease();
        if (tag == null) return null;
        String assets = "https://github.com/" + REPOSITORY + "/releases/download/" + tag + "/";
        JSONObject manifest;
        try (InputStream in = open(assets + "update.json"); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            RuntimeFiles.copy(in, out);
            manifest = new JSONObject(out.toString("UTF-8"));
        }
        long current = context.getPackageManager().getPackageInfo(context.getPackageName(), 0).versionCode;
        if (manifest.getLong("versionCode") <= current) return null;
        File dir = new File(context.getCacheDir(), "updates");
        dir.mkdirs();
        File output = new File(dir, "update.apk");
        File installed = new File(context.getApplicationInfo().sourceDir);
        String targetHash = manifest.getString("sha256");
        JSONObject patch = manifest.optJSONObject("patch");
        if (patch != null && patch.getString("baseSha256").equals(hash(installed))) {
            try (InputStream in = open(assets + "update.delta.gz")) {
                apply(installed, in, output, manifest.getLong("size"));
                if (hash(output).equals(targetHash)) return verifyPackage(context, output);
            } catch (IOException ignored) {
                // A full APK remains available if the matching delta cannot be applied.
            }
        }
        try (InputStream in = open(assets + "rust-web-server.apk");
             OutputStream out = new FileOutputStream(output)) {
            RuntimeFiles.copy(in, out);
        }
        if (!hash(output).equals(targetHash)) {
            output.delete();
            throw new IOException("Güncelleme doğrulanamadı.");
        }
        return verifyPackage(context, output);
    }

    private static File verifyPackage(Context context, File apk) throws IOException {
        android.content.pm.PackageInfo info =
                context.getPackageManager().getPackageArchiveInfo(apk.getPath(), 0);
        if (info == null || !context.getPackageName().equals(info.packageName)) {
            apk.delete();
            throw new IOException("APK bu Rust sürümüyle eşleşmiyor.");
        }
        return apk;
    }

    private static String findRustRelease() throws Exception {
        try (InputStream in = open(RELEASES); ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            RuntimeFiles.copy(in, out);
            JSONArray releases = new JSONArray(out.toString("UTF-8"));
            for (int i = 0; i < releases.length(); i++) {
                JSONObject release = releases.getJSONObject(i);
                String tag = release.optString("tag_name");
                if (release.optBoolean("draft") || release.optBoolean("prerelease")
                        || !tag.matches("rust-v[0-9]+\\.[0-9]+\\.[0-9]+")) continue;
                JSONArray assets = release.getJSONArray("assets");
                boolean hasApk = false;
                boolean hasManifest = false;
                for (int j = 0; j < assets.length(); j++) {
                    String name = assets.getJSONObject(j).optString("name");
                    hasApk |= name.equals("rust-web-server.apk");
                    hasManifest |= name.equals("update.json");
                }
                if (hasApk && hasManifest) return tag;
            }
            return null;
        }
    }

    private static InputStream open(String url) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) new URL(url).openConnection();
        connection.setConnectTimeout(15000);
        connection.setReadTimeout(30000);
        connection.setRequestProperty("User-Agent", "Android-Web-Server");
        return connection.getInputStream();
    }

    private static String hash(File file) throws Exception {
        MessageDigest hash = MessageDigest.getInstance("SHA-256");
        try (InputStream in = new FileInputStream(file)) {
            byte[] buffer = new byte[65536];
            int count;
            while ((count = in.read(buffer)) != -1) hash.update(buffer, 0, count);
        }
        StringBuilder hex = new StringBuilder();
        for (byte b : hash.digest()) hex.append(String.format(java.util.Locale.ROOT, "%02x", b & 255));
        return hex.toString();
    }

    static void apply(File installed, InputStream patch, File output, long size) throws IOException {
        try (DataInputStream in = new DataInputStream(new GZIPInputStream(patch));
             RandomAccessFile old = new RandomAccessFile(installed, "r");
             OutputStream out = new BufferedOutputStream(new FileOutputStream(output))) {
            if (in.readInt() != 0x41575331 || in.readLong() != size || size < 1 || size > 250_000_000)
                throw new IOException("Geçersiz güncelleme dosyası.");
            byte[] buffer = new byte[65536];
            long remaining = size;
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
                }
            }
            if (in.read() != -1) throw new IOException("Güncelleme dosyasında fazladan veri var.");
        }
    }
}
