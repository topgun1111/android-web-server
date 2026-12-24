package dev.localweb.server;

import java.io.*;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.*;

/** Paket ayırma denemesi; Android gerekmez: javac GamePack.java GamePackTest.java */
public final class GamePackTest {
    private static String hash(byte[] data) throws Exception {
        StringBuilder s = new StringBuilder();
        for (byte b : MessageDigest.getInstance("SHA-256").digest(data)) s.append(String.format("%02x", b & 255));
        return s.toString();
    }
    private static void check(boolean ok, String message) { if (!ok) throw new AssertionError(message); }
    private static boolean fails(java.util.concurrent.Callable<?> work) {
        try { work.call(); return false; } catch (Exception e) { return true; }
    }
    /** Ağ gibi: istenenden az bayt verebilir. */
    private static InputStream slow(byte[] data, int from, int to) {
        return new FilterInputStream(new ByteArrayInputStream(data, from, to - from)) {
            @Override public int read(byte[] b, int off, int len) throws IOException { return super.read(b, off, Math.min(len, 777)); }
        };
    }
    public static void main(String[] args) throws Exception {
        Random random = new Random(7);
        int[] sizes = {5000, 1, 300000, 70000, 12, 900000, 40};
        ByteArrayOutputStream joined = new ByteArrayOutputStream();
        List<GamePack.Part> parts = new ArrayList<>();
        List<byte[]> files = new ArrayList<>();
        for (int size : sizes) {
            byte[] data = new byte[size];
            random.nextBytes(data);
            parts.add(new GamePack.Part(hash(data), joined.size(), size));
            files.add(data);
            joined.write(data);
        }
        byte[] pack = joined.toByteArray();
        File cache = Files.createTempDirectory("game-pack").toFile();
        int[] done = {0};
        GamePack.Step none = () -> {}, count = () -> done[0]++;

        // İlk kurulum: her şey eksik, tek istek yeter.
        List<GamePack.Run> all = GamePack.runs(parts);
        check(all.size() == 1 && all.get(0).from == 0 && all.get(0).to == pack.length, "whole pack is one request");
        GamePack.split(slow(pack, 0, pack.length), 0, all.get(0), cache, none, count);
        check(done[0] == sizes.length, "all files");
        for (int i = 0; i < sizes.length; i++)
            check(Arrays.equals(files.get(i), Files.readAllBytes(new File(cache, parts.get(i).hash).toPath())), "file " + i);

        // Güncelleme: uzak iki dosya iki istek, yakın olanlar tek istek.
        List<GamePack.Run> some = GamePack.runs(Arrays.asList(parts.get(6), parts.get(0), parts.get(1), parts.get(3)));
        check(some.size() == 3 && some.get(0).parts.size() == 2 && some.get(1).parts.size() == 1, "grouping");
        List<GamePack.Run> near = GamePack.runs(Arrays.asList(parts.get(2), parts.get(4)));
        check(near.size() == 1 && near.get(0).to == parts.get(4).end(), "short gap is read through");
        for (File f : cache.listFiles()) f.delete();
        GamePack.Run run = near.get(0);
        GamePack.split(slow(pack, (int) run.from, (int) run.to), run.from, run, cache, none, count);
        check(cache.list().length == 2, "only the missing files");
        // Sunucu aralık yerine bütün paketi gönderirse öndeki kısım atlanır.
        for (File f : cache.listFiles()) f.delete();
        GamePack.split(slow(pack, 0, pack.length), 0, run, cache, none, count);
        check(cache.list().length == 2, "server ignored the range");
        check(GamePack.matches("bytes " + run.from + "-" + (run.to - 1) + "/" + pack.length, run), "range header");
        check(!GamePack.matches("bytes 0-" + (run.to - 1) + "/" + pack.length, run) && !GamePack.matches(null, run), "wrong range header");

        // Bozuk ya da yarım gelen veri depoya girmez; önceki dosyalar kalır.
        for (File f : cache.listFiles()) f.delete();
        byte[] broken = pack.clone();
        broken[(int) parts.get(2).offset + 9] ^= 1;
        check(fails(() -> { GamePack.split(slow(broken, 0, broken.length), 0, all.get(0), cache, none, count); return 0; }), "corrupt data");
        check(new HashSet<>(Arrays.asList(cache.list())).equals(new HashSet<>(Arrays.asList(parts.get(0).hash, parts.get(1).hash))), "verified files stay");
        check(fails(() -> { GamePack.split(slow(pack, 0, 5000), 0, all.get(0), cache, none, count); return 0; }), "cut connection");
        check(fails(() -> { GamePack.split(slow(pack, 0, pack.length), 0, all.get(0), cache, () -> { throw new IOException("stop"); }, count); return 0; }), "stop");
        check(fails(() -> GamePack.runs(Arrays.asList(new GamePack.Part("a", 0, 10), new GamePack.Part("b", 9, 5)))), "overlap");
        for (String name : cache.list()) check(!name.endsWith(".part"), "no half files");
        for (File f : cache.listFiles()) f.delete();
        cache.delete();
        System.out.println("Game packs: first install, update, range fallback, corruption and interruption passed.");
    }
}
