package dev.localweb.server;

import android.content.Context;
import android.net.Uri;
import java.io.*;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

final class SiteImport {
    static void replace(Context context, Uri uri, boolean preserveRecords) throws Exception {
        RuntimeFiles.requireExternal(context);
        File site = RuntimeFiles.site(context);
        boolean external = !RuntimeFiles.externalPath(context).isEmpty();
        String suffix = external ? ".aws-" + java.util.UUID.randomUUID() : "";
        File stage = new File(site.getParentFile(), site.getName() + "-stage" + suffix).getCanonicalFile();
        File backup = new File(site.getParentFile(), site.getName() + "-backup" + suffix);
        if (external && (stage.exists() || backup.exists())) throw new IOException("Geçici klasör çakışması.");
        if (!site.exists() && backup.exists() && !backup.renameTo(site))
            throw new IOException("Önceki site geri yüklenemedi.");
        if (!external) RuntimeFiles.delete(stage);
        if (!stage.mkdirs()) throw new IOException("Geçici klasör oluşturulamadı.");
        try {
        long total = 0;
        int entries = 0;
        try (ZipInputStream zip = new ZipInputStream(context.getContentResolver().openInputStream(uri))) {
            ZipEntry entry;
            byte[] buffer = new byte[65536];
            while ((entry = zip.getNextEntry()) != null) {
                if (++entries > 50000) throw new IOException("ZIP dosyasında çok fazla dosya var.");
                File dest = RuntimeFiles.below(stage, entry.getName());
                if (entry.isDirectory()) { dest.mkdirs(); continue; }
                dest.getParentFile().mkdirs();
                try (OutputStream out = new FileOutputStream(dest)) {
                    int n;
                    while ((n = zip.read(buffer)) != -1) {
                        total += n;
                        if (total > 2L * 1024 * 1024 * 1024) throw new IOException("ZIP açıldığında 2 GB sınırını aşıyor.");
                        out.write(buffer, 0, n);
                    }
                }
            }
        }
        File candidate = stage;
        File[] contents = stage.listFiles();
        if (contents != null && contents.length == 1 && contents[0].isDirectory()) candidate = contents[0];
        if (!new File(candidate, "index.php").isFile() && !new File(candidate, "index.html").isFile()
                && !new File(candidate, "portal.php").isFile())
            throw new IOException("ZIP içinde index.php, index.html veya portal.php bulunamadı.");
        if (preserveRecords) {
            for (String path : new String[]{"data", "disiplin/data", "chat/msgs.json"}) {
                File old = new File(site, path);
                if (old.exists()) preserve(old, new File(candidate, path));
            }
        }
        if (!external) RuntimeFiles.delete(backup);
        if (site.exists() && !site.renameTo(backup)) throw new IOException("Site yedeklenemedi.");
        if (!candidate.renameTo(site)) {
            if (backup.exists() && !backup.renameTo(site))
                throw new IOException("Yeni site etkinleştirilemedi. Önceki site: " + backup.getPath());
            throw new IOException("Yeni site etkinleştirilemedi.");
        }
        RuntimeFiles.delete(backup);
        } finally { RuntimeFiles.delete(stage); }
    }

    private static void preserve(File old, File target) throws IOException {
        if (old.isDirectory()) {
            target.mkdirs();
            File[] children = old.listFiles();
            if (children == null) throw new IOException("Eski kayıtlar okunamadı.");
            for (File child : children) preserve(child, new File(target, child.getName()));
        } else {
            target.getParentFile().mkdirs();
            Files.copy(old.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING);
        }
    }
}
