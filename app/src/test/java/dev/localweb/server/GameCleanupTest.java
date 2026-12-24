package dev.localweb.server;

import java.io.*;
import java.nio.file.*;
import java.util.*;

/** Eski sürüm temizliği; Android gerekmez: javac GameCleanup.java GameCleanupTest.java */
public final class GameCleanupTest {
    private static void check(boolean ok, String message) { if (!ok) throw new AssertionError(message); }
    private static String id(char c) { char[] a = new char[40]; Arrays.fill(a, c); return new String(a); }
    private static String hash(char c) { return id(c) + id(c).substring(0, 24); }
    private static void write(File file, String text) throws IOException {
        file.getParentFile().mkdirs();
        Files.write(file.toPath(), text.getBytes("UTF-8"));
    }
    private static void version(File home, char c, int age) throws IOException {
        write(new File(home, "site/game/releases/" + id(c) + "/index.html"), "release " + c);
        write(new File(home, "site/game/releases/" + id(c) + "/games/a/big.webp"), "xxxxxxxxxx");
        File mark = new File(home, "verified-" + id(c));
        write(mark, "ok");
        check(mark.setLastModified(1_700_000_000_000L - age * 60_000L), "clock");
    }
    private static Set<String> names(File folder) {
        String[] list = folder.list();
        return new TreeSet<>(Arrays.asList(list == null ? new String[0] : list));
    }
    public static void main(String[] args) throws Exception {
        File home = Files.createTempDirectory("game-cleanup").toFile(), versions = new File(home, "site/game/releases");
        write(new File(home, "site/index.html"), "selector");
        write(new File(home, "site/data/word-bank/changes.json"), "teacher");
        // Çalışan sürüm en yeni kurulan olmayabilir (geri dönülmüş yayın): yine de kalır.
        version(home, 'a', 9); version(home, 'b', 1); version(home, 'c', 2); version(home, 'd', 3); version(home, 'e', 4); version(home, 'f', 5);
        write(new File(versions, id('e') + "/data/word-bank/changes.json"), "saved here by an old server");
        write(new File(versions, "notes/keep.txt"), "not a version");
        write(new File(home, "trash-" + id('9') + "/x/y.txt"), "left over");
        for (char c : "12".toCharArray()) write(new File(home, "blobs/" + hash(c)), "blob " + c);
        write(new File(home, "blobs/" + hash('3') + ".part"), "half");
        write(new File(home, "blobs/readme"), "other");
        File outside = Files.createTempDirectory("game-outside").toFile();
        write(new File(outside, "precious.txt"), "outside");
        Files.createSymbolicLink(new File(versions, id('7')).toPath(), outside.toPath());
        Files.createSymbolicLink(new File(versions, id('f') + "/link").toPath(), outside.toPath());

        check(GameCleanup.run(home, versions, "../" + id('a').substring(3), null) == 0 && GameCleanup.run(home, versions, id('0'), null) == 0, "bad active");
        check(names(versions).size() == 8, "nothing removed without a valid active version");
        long freed = GameCleanup.run(home, versions, id('a'), new HashSet<>(Collections.singleton(hash('1'))));
        check(names(versions).equals(new TreeSet<>(Arrays.asList(id('a'), id('b'), id('c'), id('e'), id('7'), "notes"))), "kept: " + names(versions));
        check(new File(versions, id('a') + "/index.html").isFile() && freed > 30, "active version, freed " + freed);
        check(names(new File(home, "blobs")).equals(new TreeSet<>(Arrays.asList(hash('1'), "readme"))), "blobs");
        check(names(home).equals(new TreeSet<>(Arrays.asList("blobs", "site", "verified-" + id('a'), "verified-" + id('b'), "verified-" + id('c'), "verified-" + id('e')))), "home: " + names(home));
        check(new File(outside, "precious.txt").isFile() && new File(home, "site/data/word-bank/changes.json").isFile() && new File(home, "site/index.html").isFile(), "nothing else touched");
        check(GameCleanup.run(home, versions, id('a'), null) == 0, "second run has nothing to do");
        System.out.println("Game cleanup: active and two newest kept; records, links and other folders untouched.");
    }
}
