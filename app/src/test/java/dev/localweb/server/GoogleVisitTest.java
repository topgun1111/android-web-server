package dev.localweb.server;

/** Android gerekmez: javac GoogleVisit.java GoogleVisitTest.java */
public final class GoogleVisitTest {
    private static void check(boolean ok, String what) { if (!ok) throw new AssertionError(what); }

    public static void main(String[] args) {
        GoogleVisit visit = GoogleVisit.parse("AWS_BOT=Googlebot 66.249.66.1 example.com");
        check(visit != null && visit.ip.equals("66.249.66.1") && visit.site.equals("example.com"), "line");
        check(GoogleVisit.parse("AWS_BOT=Google-InspectionTool 2001:4860:4801::1 -") != null, "IPv6");
        for (String bad : new String[] {"AWS_BOT=Googlebot evil.example a", "AWS_BOT=Other 1.2.3.4 a", "AWS_BOT=Googlebot 1.2.3.4",
                "AWS_BOT=Googlebot abc a", "AWS_BOT=Googlebot 1.2.3.4 a b"}) check(GoogleVisit.parse(bad) == null, bad);
        check(GoogleVisit.googleName("crawl-66-249-66-1.googlebot.com"), "real name");
        check(GoogleVisit.googleName("geo-crawl-1.geo.googlebot.com."), "geo name");
        for (String bad : new String[] {"googlebot.com.evil.example", "evilgooglebot.com", "66.249.66.1", "x.googleusercontent.com"})
            check(!GoogleVisit.googleName(bad), bad);
        check(!GoogleVisit.parse("AWS_BOT=Googlebot 127.0.0.1 a").verified(), "a fake is not verified");
        // DNS'e bağlı olduğu için yalnız bilgi verir; testi düşürmez.
        System.out.println("GoogleVisit OK; real address confirmed: " + visit.verified());
    }
}
