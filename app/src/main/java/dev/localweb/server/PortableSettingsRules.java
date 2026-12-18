package dev.localweb.server;

import java.net.URI;

/** Validate allowlisted settings without normalizing or altering saved credentials. */
final class PortableSettingsRules {
    private PortableSettingsRules() {}

    static String string(Object value, int max, String label) {
        if (!(value instanceof String) || ((String) value).length() > max) throw invalid(label);
        String text = (String) value;
        if (text.matches("(?s).*[\\p{Cntrl}\\p{Cf}].*")) throw invalid(label);
        return text;
    }

    static String secret(Object value, int max, String label) {
        if (!(value instanceof String) || ((String) value).length() > max) throw invalid(label);
        return (String) value;
    }

    static int integer(Object value, int min, int max, String label) {
        if (!(value instanceof Integer || value instanceof Long)) throw invalid(label);
        long number = ((Number) value).longValue();
        if (number < min || number > max) throw invalid(label);
        return (int) number;
    }

    static boolean bool(Object value, String label) {
        if (!(value instanceof Boolean)) throw invalid(label);
        return (Boolean) value;
    }

    static String host(Object value) {
        String host = string(value, 512, "FTP sunucusu");
        if (host.isEmpty() || host.matches("(?s).*[\\s/@?#\\\\].*")) throw invalid("FTP sunucusu");
        return host;
    }

    static String repository(Object value) {
        String name = string(value, 200, "GitHub deposu");
        if (!name.isEmpty() && (!name.matches("[A-Za-z0-9-]+/[A-Za-z0-9_.-]+") || name.endsWith("/.") || name.endsWith("/..")))
            throw invalid("GitHub deposu");
        return name;
    }

    static String tunnel(Object value) {
        String address = string(value, 512, "Tünel HTTPS adresi");
        if (address.isEmpty()) return address;
        try {
            URI uri = new URI(address);
            if ("https".equalsIgnoreCase(uri.getScheme()) && uri.getHost() != null &&
                    uri.getUserInfo() == null && uri.getPort() == -1 && uri.getQuery() == null &&
                    uri.getFragment() == null && (uri.getPath().isEmpty() || uri.getPath().equals("/")))
                return address;
        } catch (java.net.URISyntaxException ignored) {}
        throw invalid("Tünel HTTPS adresi");
    }

    static String siteName(Object value) {
        String name = string(value, 60, "Site klasörü");
        if (!name.isEmpty() && !name.matches("[\\p{L}\\p{N}][\\p{L}\\p{N} _-]{0,59}")) throw invalid("Site klasörü");
        return name;
    }

    static String external(Object value) {
        String path = string(value, 4096, "Yerel site klasörü");
        if (!path.isEmpty() && (!path.startsWith("/") || path.contains(":") || path.contains("\\")))
            throw invalid("Yerel site klasörü");
        return path;
    }

    private static IllegalArgumentException invalid(String label) {
        return new IllegalArgumentException(label + " geçersiz.");
    }
}
