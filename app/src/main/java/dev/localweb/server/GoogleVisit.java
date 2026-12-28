package dev.localweb.server;

import java.net.InetAddress;
import java.net.UnknownHostException;
import java.util.Locale;

/**
 * Motorun `AWS_BOT=<ad> <ip> <site>` satırı ve ziyaretin gerçekten Google'dan gelip gelmediği.
 * Google'ın önerdiği yol: IP'nin adı *.googlebot.com olmalı ve o ad aynı IP'ye çözülmeli.
 * Android'e bağlı değildir; denemesi GoogleVisitTest.
 */
final class GoogleVisit {
    static final String PREFIX = "AWS_BOT=";
    final String bot, ip, site;

    private GoogleVisit(String bot, String ip, String site) { this.bot = bot; this.ip = ip; this.site = site; }

    /** Tanınmayan satırda null. IP yalnız rakamlardan oluşur; bu yüzden InetAddress ad sorgusu yapmaz. */
    static GoogleVisit parse(String line) {
        if (!line.matches("AWS_BOT=(Googlebot|Google-InspectionTool) [0-9a-fA-F.:]{3,45} [A-Za-z0-9.-]{1,253}")) return null;
        String[] parts = line.substring(PREFIX.length()).split(" ");
        return parts[1].indexOf(':') < 0 && !parts[1].matches("[0-9]{1,3}(\\.[0-9]{1,3}){3}")
                ? null : new GoogleVisit(parts[0], parts[1], parts[2]);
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
}
