package dev.localweb.server;

import java.io.File;
import java.io.IOException;
import java.net.InetAddress;
import java.net.UnknownHostException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.text.SimpleDateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;
import java.util.Locale;

/**
 * Motorun `AWS_BOT=<ad> <ip> <site> <kod> <yol>` satırı ve ziyaretin gerçekten Google'dan gelip gelmediği.
 * Google'ın önerdiği yol: IP'nin adı *.googlebot.com olmalı ve o ad aynı IP'ye çözülmeli.
 * Android'e bağlı değildir; denemesi GoogleVisitTest.
 */
final class GoogleVisit {
    static final String PREFIX = "AWS_BOT=";
    static final int KEEP = 200;
    static final long DAY = 24 * 60 * 60 * 1000L;
    final long at;
    final int status;
    final String bot, site, page;
    /** Kaydedilmez. */
    final String ip;

    private GoogleVisit(long at, String bot, String ip, String site, int status, String page) {
        this.at = at; this.bot = bot; this.ip = ip; this.site = site; this.status = status; this.page = page;
    }

    /** Tanınmayan satırda null. IP yalnız rakamlardan oluşur; bu yüzden InetAddress ad sorgusu yapmaz. */
    static GoogleVisit parse(String line, long now) {
        if (!line.matches("AWS_BOT=(Googlebot|Google-InspectionTool) [0-9a-fA-F.:]{3,45} [A-Za-z0-9.-]{1,253} [0-9]{3} /[!-~]{0,200}")) return null;
        String[] parts = line.substring(PREFIX.length()).split(" ");
        return parts[1].indexOf(':') < 0 && !parts[1].matches("[0-9]{1,3}(\\.[0-9]{1,3}){3}")
                ? null : new GoogleVisit(now, parts[0], parts[1], parts[2], Integer.parseInt(parts[3]), parts[4]);
    }

    static boolean googleName(String host) {
        return host.toLowerCase(Locale.ROOT).matches("[a-z0-9.-]+\\.googlebot\\.com\\.?");
    }

    /** Ağ kullanır; ana iş parçacığında çağrılmaz. */
    boolean verified() {
        try {
            InetAddress address = InetAddress.getByName(ip);
            String host = address.getCanonicalHostName();
            if (!googleName(host)) return false;
            for (InetAddress back : InetAddress.getAllByName(host)) if (back.equals(address)) return true;
        } catch (UnknownHostException | SecurityException unverified) { return false; }
        return false;
    }

    /** Dosya satırı: zaman, bot, site, kod, sayfa (sekmeyle ayrılır). */
    static synchronized List<GoogleVisit> read(File file) {
        List<GoogleVisit> visits = new ArrayList<>();
        try {
            for (String line : Files.readAllLines(file.toPath(), StandardCharsets.UTF_8)) {
                String[] p = line.split("\t");
                if (p.length == 5 && p[0].matches("[0-9]{1,15}") && p[3].matches("[0-9]{3}"))
                    visits.add(new GoogleVisit(Long.parseLong(p[0]), p[1], "", p[2], Integer.parseInt(p[3]), p[4]));
            }
        } catch (IOException missing) { return visits; }
        return visits;
    }

    /** true: bu site için son 24 saatteki ilk ziyaret (haber verilir). */
    static synchronized boolean append(File file, GoogleVisit visit) throws IOException {
        List<GoogleVisit> all = read(file);
        boolean first = true;
        for (GoogleVisit v : all) if (v.site.equals(visit.site) && v.at <= visit.at && visit.at - v.at < DAY) first = false;
        all.add(visit);
        List<String> lines = new ArrayList<>();
        for (GoogleVisit v : all.subList(Math.max(0, all.size() - KEEP), all.size()))
            lines.add(v.at + "\t" + v.bot + "\t" + v.site + "\t" + v.status + "\t" + v.page);
        File folder = file.getParentFile();
        if (!folder.isDirectory() && !folder.mkdirs()) throw new IOException("Kayıt klasörü oluşturulamadı");
        Files.write(file.toPath(), lines, StandardCharsets.UTF_8);
        return first;
    }

    static String result(int status) {
        if (status == 304 || status >= 200 && status < 300) return "Açıldı";
        if (status >= 300 && status < 400) return "Yönlendirildi";
        if (status == 404) return "Sayfa yok";
        return status >= 500 ? "Sunucu hatası" : "Açılmadı";
    }

    static String describe(List<GoogleVisit> visits, long now) {
        if (visits.isEmpty()) return "Google botu henüz görülmedi. Yeni bir sitede ilk ziyaret günler sürebilir.";
        GoogleVisit last = visits.get(visits.size() - 1);
        int day = 0, failed = 0;
        for (GoogleVisit v : visits) if (now - v.at < DAY) { day++; if (v.status >= 400) failed++; }
        StringBuilder out = new StringBuilder("Son ziyaret: ")
                .append(new SimpleDateFormat("dd.MM.yyyy HH:mm", Locale.US).format(new Date(last.at)))
                .append("\nSite: ").append("-".equals(last.site) ? "bilinmiyor" : last.site)
                .append("\nBot: ").append(last.bot).append("Googlebot".equals(last.bot)
                        ? " (Google Arama için sayfaları okuyan bot)" : " (Search Console'da elle istenen canlı deneme)")
                .append("\nSon 24 saatte ").append(day).append(" istek, ").append(failed).append(" tanesi açılamadı.")
                .append("\nAdres Google'a ait mi diye denetlendi. Ziyaret, sitenin Google'da çıkacağını tek başına göstermez.\n");
        SimpleDateFormat time = new SimpleDateFormat("dd.MM HH:mm", Locale.US);
        for (int i = visits.size() - 1; i >= 0; i--) {
            GoogleVisit v = visits.get(i);
            out.append('\n').append(time.format(new Date(v.at))).append(" · ").append(v.page)
                    .append(" · ").append(result(v.status)).append(" (").append(v.status).append(')');
        }
        return out.toString();
    }
}
