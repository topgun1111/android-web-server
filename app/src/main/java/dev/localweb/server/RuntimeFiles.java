package dev.localweb.server;

import android.content.Context;
import android.os.Build;
import android.system.Os;
import org.apache.commons.compress.archivers.tar.TarArchiveEntry;
import org.apache.commons.compress.archivers.tar.TarArchiveInputStream;
import java.io.*;
import java.util.zip.GZIPInputStream;

final class RuntimeFiles {
    static String siteName(Context context) {
        String name = context.getSharedPreferences("site-location", Context.MODE_PRIVATE).getString("name", "");
        return name.matches("[\\p{L}\\p{N}][\\p{L}\\p{N} _-]{0,59}") ? name : "";
    }

    static String externalPath(Context context) {
        return context.getSharedPreferences("site-location", Context.MODE_PRIVATE).getString("external", "");
    }

    static String siteRelative(Context context) {
        String external = externalPath(context);
        if (!external.isEmpty()) return external;
        String name = siteName(context);
        return name.isEmpty() ? "site" : "site-folders/" + name + "/site";
    }

    static File site(Context context) {
        String external = externalPath(context);
        return external.isEmpty() ? new File(context.getFilesDir(), siteRelative(context)) : new File(external);
    }

    static boolean externalAccess() {
        return Build.VERSION.SDK_INT >= 30 && android.os.Environment.isExternalStorageManager();
    }

    static File validateExternal(Context context, File folder) throws IOException {
        if (!externalAccess()) throw new IOException("Yerel klasör için tüm dosyalara erişim izni gerekli.");
        File canonical = folder.getCanonicalFile();
        if (!canonical.equals(folder.getAbsoluteFile()) || canonical.getPath().matches("(?s).*[:\\r\\n].*"))
            throw new IOException("Yerel klasör yolu desteklenmiyor.");
        android.os.storage.StorageManager manager = context.getSystemService(android.os.storage.StorageManager.class);
        boolean allowed = false;
        for (android.os.storage.StorageVolume volume : manager.getStorageVolumes()) {
            File directory = volume.getDirectory();
            if (directory == null) continue;
            File root = directory.getCanonicalFile();
            if (!canonical.getPath().startsWith(root.getPath() + File.separator)) continue;
            String relative = canonical.getPath().substring(root.getPath().length() + 1);
            String first = relative.split("/", 2)[0];
            if (first.equalsIgnoreCase("Android") ||
                    (!relative.contains("/") && java.util.Arrays.asList("download", "downloads", "documents", "dcim",
                            "pictures", "movies", "music", "alarms", "notifications", "ringtones", "podcasts", "recordings")
                            .contains(first.toLowerCase(java.util.Locale.ROOT))))
                throw new IOException("Siteye ayrılmış bir alt klasör seçin.");
            allowed = true;
            break;
        }
        if (!allowed || !canonical.isDirectory() || !canonical.canRead() || !canonical.canWrite())
            throw new IOException("Yerel site klasörü okunamıyor veya yazılamıyor.");
        return canonical;
    }

    static void requireExternal(Context context) throws IOException {
        if (!externalPath(context).isEmpty()) validateExternal(context, site(context));
    }

    static String externalMount(Context context) {
        return "/external-" + java.util.UUID.nameUUIDFromBytes(externalPath(context).getBytes(java.nio.charset.StandardCharsets.UTF_8));
    }

    static String transferTarget(Context context) {
        return externalPath(context).isEmpty() ? "/aws/" + siteRelative(context)
                : externalMount(context) + "/" + site(context).getName();
    }
    static File runtime(Context context) { return new File(context.getFilesDir(), "runtime-1"); }

    static long copy(InputStream in, OutputStream out) throws IOException {
        byte[] buffer = new byte[65536];
        long written = 0;
        int count;
        while ((count = in.read(buffer)) != -1) {
            out.write(buffer, 0, count);
            written += count;
        }
        return written;
    }

    static void delete(File path) throws IOException {
        java.nio.file.Path p = path.toPath();
        if (!java.nio.file.Files.exists(p, java.nio.file.LinkOption.NOFOLLOW_LINKS)) return;
        try (java.util.stream.Stream<java.nio.file.Path> walk = java.nio.file.Files.walk(p)) {
            for (java.nio.file.Path item : (Iterable<java.nio.file.Path>) walk.sorted(java.util.Comparator.reverseOrder())::iterator)
                java.nio.file.Files.delete(item);
        }
    }

    static File below(File root, String name) throws IOException {
        File target = new File(root, name).getCanonicalFile();
        if (!target.equals(root) && !target.getPath().startsWith(root.getPath() + File.separator))
            throw new IOException("Archive path escapes its destination");
        return target;
    }

    static void prepare(Context context) throws Exception {
        File root = runtime(context);
        if (new File(root, ".ready").isFile()) {
            refreshRouter(context, root);
            return;
        }
        File stage = new File(context.getFilesDir(), "runtime-stage").getCanonicalFile();
        delete(stage);
        if (!stage.mkdirs()) throw new IOException("Cannot stage PHP runtime");
        String abi = Build.SUPPORTED_64_BIT_ABIS[0];
        try (TarArchiveInputStream in = new TarArchiveInputStream(new GZIPInputStream(
                context.getAssets().open("runtime-" + abi + ".rootfs")))) {
            TarArchiveEntry entry;
            while ((entry = in.getNextTarEntry()) != null) {
                File target = below(stage, entry.getName());
                File parent = target.getParentFile();
                if (entry.isDirectory()) {
                    target.mkdirs();
                } else if (entry.isSymbolicLink()) {
                    parent.mkdirs();
                    Os.symlink(entry.getLinkName(), target.getPath());
                } else if (entry.isLink()) {
                    parent.mkdirs();
                    java.nio.file.Files.createLink(target.toPath(), below(stage, entry.getLinkName()).toPath());
                } else if (entry.isFile()) {
                    parent.mkdirs();
                    try (OutputStream out = new FileOutputStream(target)) { copy(in, out); }
                    Os.chmod(target.getPath(), entry.getMode() & 0777);
                }
            }
        }
        new File(stage, "tmp/sessions").mkdirs();
        refreshRouter(context, stage);
        new File(stage, ".ready").createNewFile();
        delete(root);
        if (!stage.renameTo(root)) throw new IOException("Cannot activate PHP runtime");
    }

    private static void refreshRouter(Context context, File root) throws IOException {
        File pending = new File(root, "router.php.pending");
        try (InputStream in = context.getAssets().open("router.php");
             OutputStream out = new FileOutputStream(pending)) {
            copy(in, out);
        }
        java.nio.file.Files.move(pending.toPath(), new File(root, "router.php").toPath(),
                java.nio.file.StandardCopyOption.REPLACE_EXISTING,
                java.nio.file.StandardCopyOption.ATOMIC_MOVE);
    }
}
