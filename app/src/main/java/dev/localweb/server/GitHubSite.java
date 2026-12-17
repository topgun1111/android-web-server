package dev.localweb.server;

import android.net.Uri;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;

final class GitHubSite {
    private static final long MAX_ARCHIVE = 2L * 1024 * 1024 * 1024;

    static String repository(String value) {
        String name = value.trim().replaceFirst("(?i)^https://github\\.com/", "")
                .replaceFirst("/+$", "").replaceFirst("\\.git$", "");
        if (!name.matches("[A-Za-z0-9-]+/[A-Za-z0-9_.-]+")
                || name.endsWith("/.") || name.endsWith("/.."))
            throw new IllegalArgumentException("Depoyu kullanıcı/depo biçiminde girin.");
        return name;
    }

    static void download(String repository, String ref, String token, File file) throws IOException {
        String endpoint = "https://api.github.com/repos/" + repository + "/zipball";
        if (!ref.isEmpty()) endpoint += "/" + Uri.encode(ref);
        HttpURLConnection request = open(new URL(endpoint));
        URL archive;
        try {
            request.setRequestProperty("Accept", "application/vnd.github+json");
            if (!token.isEmpty()) request.setRequestProperty("Authorization", "Bearer " + token);
            int status = request.getResponseCode();
            if (status != 302) throw new IOException("GitHub depo arşivini vermedi (HTTP " + status + "). Depoyu, dalı ve erişim iznini kontrol edin.");
            String location = request.getHeaderField("Location");
            if (location == null) throw new IOException("GitHub arşiv adresi vermedi.");
            archive = new URL(location);
        } finally {
            request.disconnect();
        }
        if (!"https".equals(archive.getProtocol()) || !"codeload.github.com".equalsIgnoreCase(archive.getHost())
                || archive.getUserInfo() != null || (archive.getPort() != -1 && archive.getPort() != 443))
            throw new IOException("GitHub arşiv adresi doğrulanamadı.");

        HttpURLConnection download = open(archive);
        try {
            if (download.getResponseCode() != 200) throw new IOException("GitHub ZIP dosyası indirilemedi.");
            if (download.getContentLengthLong() > MAX_ARCHIVE) throw new IOException("GitHub ZIP dosyası 2 GB sınırını aşıyor.");
            try (InputStream input = download.getInputStream(); FileOutputStream output = new FileOutputStream(file)) {
                byte[] buffer = new byte[65536];
                long total = 0;
                for (int count; (count = input.read(buffer)) != -1; ) {
                    total += count;
                    if (total > MAX_ARCHIVE) throw new IOException("GitHub ZIP dosyası 2 GB sınırını aşıyor.");
                    output.write(buffer, 0, count);
                }
            }
        } finally {
            download.disconnect();
        }
    }

    private static HttpURLConnection open(URL url) throws IOException {
        HttpURLConnection connection = (HttpURLConnection) url.openConnection();
        connection.setInstanceFollowRedirects(false);
        connection.setConnectTimeout(15000);
        connection.setReadTimeout(45000);
        connection.setRequestProperty("User-Agent", "Rust-Web-Server-Advanced");
        return connection;
    }

    private GitHubSite() {}
}
