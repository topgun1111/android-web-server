package dev.localweb.server;

import java.io.File;
import java.io.IOException;
import java.nio.file.*;
import java.util.*;
import java.util.stream.Stream;

/**
 * Eski oyun sürümlerini siler: etkin sürüm ve en yeni iki sürüm daha kalır (o sırada oynayanların dosyası kaybolmasın).
 * Yalnız eşitlemenin kendi klasörlerine bakar. Kelime bankasının kayıtları <site>/data içindedir, buraya girmez.
 * Android'e bağlı değildir; denemesi GameCleanupTest.
 */
final class GameCleanup {
    static final int KEEP = 3;
    private static final String ID = "[0-9a-f]{40}", HASH = "[0-9a-f]{64}";

    private GameCleanup() {}

    /**
     * home: yönetilen klasör, versions: site/game/releases, active: çalışan sürüm.
     * used: etkin sürümün dosya özetleri; verilirse depoda bunların dışındakiler de silinir. Açılan yeri (bayt) döndürür.
     */
    static long run(File home, File versions, String active, Set<String> used) throws IOException {
        if (!active.matches(ID) || !plainFolder(new File(versions, active))) return 0;
        long freed = 0;
        // Önceki temizlik yarıda kaldıysa artıkları.
        for (File old : list(home)) if (old.getName().matches("trash-" + ID)) freed += delete(old);

        List<File> others = new ArrayList<>();
        for (File version : list(versions))
            if (version.getName().matches(ID) && !version.getName().equals(active) && plainFolder(version)) others.add(version);
        Map<File, Long> times = new HashMap<>();
        for (File version : others) times.put(version, installed(home, version));
        others.sort((a, b) -> {
            int order = Long.compare(times.get(b), times.get(a));
            return order != 0 ? order : a.getName().compareTo(b.getName());
        });
        for (File version : others.subList(Math.min(KEEP - 1, others.size()), others.size())) {
            // Yayınlanan sürümde "data" klasörü olamaz; varsa sunucu sonradan kayıt yazmıştır, silinmez.
            if (new File(version, "data").exists()) continue;
            // Önce siteden çıkarılır: yarım silinmiş bir sürüm hiçbir zaman sunulmaz.
            File trash = new File(home, "trash-" + version.getName());
            Files.move(version.toPath(), trash.toPath(), StandardCopyOption.ATOMIC_MOVE);
            Files.deleteIfExists(new File(home, "verified-" + version.getName()).toPath());
            freed += delete(trash);
        }
        if (used != null && !used.isEmpty() && plainFolder(new File(home, "blobs")))
            for (File blob : list(new File(home, "blobs")))
                if (blob.getName().matches(HASH + "(\\.part)?") && !used.contains(blob.getName())) freed += delete(blob);
        return freed;
    }
    private static long installed(File home, File version) {
        File mark = new File(home, "verified-" + version.getName());
        return mark.isFile() ? mark.lastModified() : version.lastModified();
    }
    private static boolean plainFolder(File folder) {
        return Files.isDirectory(folder.toPath(), LinkOption.NOFOLLOW_LINKS);
    }
    private static File[] list(File folder) {
        File[] files = folder.listFiles();
        return files == null ? new File[0] : files;
    }
    /** Bağlantıların kendisi silinir, gösterdikleri yer değil. */
    private static long delete(File target) throws IOException {
        long size = 0;
        List<Path> items = new ArrayList<>();
        try (Stream<Path> walk = Files.walk(target.toPath())) { walk.forEach(items::add); }
        Collections.reverse(items);
        for (Path item : items) {
            if (Files.isRegularFile(item, LinkOption.NOFOLLOW_LINKS)) size += Files.size(item);
            Files.delete(item);
        }
        return size;
    }
}
