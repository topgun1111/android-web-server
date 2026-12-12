package dev.localweb.server;

import java.io.File;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.nio.file.Path;
import java.util.Iterator;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

final class SiteBackup {
    private SiteBackup() {}

    static void write(File site, OutputStream output) throws IOException {
        Path root = site.toPath();
        if (!Files.isDirectory(root, LinkOption.NOFOLLOW_LINKS)) throw new IOException("Yedeklenecek site yok.");
        try (ZipOutputStream zip = new ZipOutputStream(output);
             java.util.stream.Stream<Path> items = Files.walk(root)) {
            Iterator<Path> iterator = items.iterator();
            while (iterator.hasNext()) {
                Path item = iterator.next();
                if (root.equals(item) || !Files.isRegularFile(item, LinkOption.NOFOLLOW_LINKS)) continue;
                String name = root.relativize(item).toString();
                if (name.startsWith("data/sessions/") || name.equals("data/qr_tokens.json")) continue;
                zip.putNextEntry(new ZipEntry(name));
                Files.copy(item, zip);
                zip.closeEntry();
            }
        }
    }
}
