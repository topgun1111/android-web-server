package dev.localweb.server;

import java.io.File;
import java.nio.file.Files;
import java.util.List;

/** Android gerekmez: javac GoogleVisit.java GoogleVisitTest.java */
public final class GoogleVisitTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    public static void main(String[] args) throws Exception {
        GoogleVisit visit = GoogleVisit.parse("AWS_BOT=Googlebot 66.249.66.1 example.com 200 /games/taxi/", 1000);
        check(visit != null && visit.ip.equals("66.249.66.1") && visit.site.equals("example.com")
                && visit.status == 200 && visit.page.equals("/games/taxi/"), "line");
        check(GoogleVisit.parse("AWS_BOT=Google-InspectionTool 2001:4860:4801::1 - 404 /x", 1) != null, "IPv6");
        for (String bad : new String[] {"AWS_BOT=Googlebot evil.example a 200 /", "AWS_BOT=Other 1.2.3.4 a 200 /", "AWS_BOT=Googlebot 1.2.3.4 a 200",
                "AWS_BOT=Googlebot abc a 200 /", "AWS_BOT=Googlebot 1.2.3.4 a 200 /a b"}) check(GoogleVisit.parse(bad, 1) == null, bad);
        check(GoogleVisit.googleName("crawl-66-249-66-1.googlebot.com"), "real name");
        check(GoogleVisit.googleName("geo-crawl-1.geo.googlebot.com."), "geo name");
        for (String bad : new String[] {"googlebot.com.evil.example", "evilgooglebot.com", "66.249.66.1", "x.googleusercontent.com"})
            check(!GoogleVisit.googleName(bad), bad);
        check(!GoogleVisit.parse("AWS_BOT=Googlebot 127.0.0.1 a 200 /", 1).verified(), "a fake is not verified");
        File file = new File(Files.createTempDirectory("visits").toFile(), "monitor/google-visits.txt");
        check(GoogleVisit.describe(GoogleVisit.read(file), 1).contains("henüz"), "no visit yet");
        check(GoogleVisit.append(file, visit), "first visit is news");
        for (int i = 0; i < GoogleVisit.KEEP + 5; i++) check(!GoogleVisit.append(file, visit), "same day is not news");
        List<GoogleVisit> saved = GoogleVisit.read(file);
        check(saved.size() == GoogleVisit.KEEP && !new String(Files.readAllBytes(file.toPath())).contains("66.249"), "bounded, no address");
        check(GoogleVisit.describe(saved, 2000).contains("/games/taxi/ · Açıldı (200)"), "summary");
        check(GoogleVisit.append(file, GoogleVisit.parse("AWS_BOT=Googlebot 66.249.66.1 example.com 200 /", 1000 + GoogleVisit.DAY)), "next day is news");
        // DNS'e bağlı olduğu için yalnız bilgi verir; testi düşürmez.
        System.out.println("GoogleVisit OK; real address confirmed: " + visit.verified());
    }
}
