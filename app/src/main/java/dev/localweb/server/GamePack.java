package dev.localweb.server;

import java.io.*;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.util.*;

/**
 * Oyun sürümünün paketleri (pack-*): dosyalar bir pakette arka arkaya durur, manifest her birinin yerini söyler.
 * Yalnız eksik dosyaların bulunduğu aralık indirilir. Android'e bağlı değildir; denemesi GamePackTest.
 */
final class GamePack {
    /** İki eksik dosyanın arası bundan kısaysa yeni istek açmak yerine arası da okunup atılır. */
    static final long GAP = 256 * 1024;

    interface Step { void run() throws IOException; }

    static final class Part {
        final String hash;
        final long offset, size;
        Part(String hash, long offset, long size) { this.hash = hash; this.offset = offset; this.size = size; }
        long end() { return offset + size; }
    }
    /** Tek istekle alınan aralık: [from, to). */
    static final class Run {
        final long from;
        long to;
        final List<Part> parts = new ArrayList<>();
        Run(Part first) { from = first.offset; add(first); }
        void add(Part part) { parts.add(part); to = part.end(); }
    }
    private GamePack() {}

    /** Bir paketteki eksik parçaları en az sayıda isteğe toplar. Çakışan parçalar reddedilir. */
    static List<Run> runs(Collection<Part> missing) throws IOException {
        List<Part> parts = new ArrayList<>(missing);
        parts.sort(Comparator.comparingLong(p -> p.offset));
        List<Run> runs = new ArrayList<>();
        Run last = null;
        for (Part part : parts) {
            if (part.size <= 0 || part.offset < 0) throw new IOException("Geçersiz paket parçası.");
            if (last != null && part.offset < last.to) throw new IOException("Paket parçaları çakışıyor.");
            if (last != null && part.offset - last.to <= GAP) last.add(part);
            else runs.add(last = new Run(part));
        }
        return runs;
    }

    /** "bytes 100-199/5000" başlığı istenen aralığı mı anlatıyor? */
    static boolean matches(String contentRange, Run run) {
        return contentRange != null && contentRange.matches("bytes " + run.from + "-" + (run.to - 1) + "/([0-9]+|\\*)");
    }

    /**
     * Akıştaki dosyaları ayırır; her dosya doğrulanınca depoya girer, yarıda kesilirse öncekiler kalır.
     * position: akışın paketteki başlangıcı (sunucu aralık göndermediyse 0).
     */
    static void split(InputStream in, long position, Run run, File cache, Step check, Step done) throws Exception {
        byte[] buffer = new byte[65536];
        for (Part part : run.parts) {
            while (position < part.offset) position += read(in, buffer, part.offset - position, check);
            File temp = new File(cache, part.hash + ".part");
            try {
                MessageDigest digest = MessageDigest.getInstance("SHA-256");
                try (FileOutputStream out = new FileOutputStream(temp)) {
                    for (long left = part.size; left > 0; ) {
                        int n = read(in, buffer, left, check);
                        out.write(buffer, 0, n);
                        digest.update(buffer, 0, n);
                        left -= n;
                        position += n;
                    }
                    out.getFD().sync();
                }
                if (!hex(digest.digest()).equals(part.hash)) throw new IOException("İndirilen dosya doğrulanamadı.");
                Files.move(temp.toPath(), new File(cache, part.hash).toPath(),
                        StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            } finally { temp.delete(); }
            done.run();
        }
    }
    private static int read(InputStream in, byte[] buffer, long most, Step check) throws IOException {
        check.run();
        int n = in.read(buffer, 0, (int) Math.min(buffer.length, most));
        if (n <= 0) throw new EOFException("İndirme yarıda kesildi.");
        return n;
    }
    private static String hex(byte[] bytes) {
        StringBuilder s = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) s.append(Character.forDigit((b >> 4) & 15, 16)).append(Character.forDigit(b & 15, 16));
        return s.toString();
    }
}
