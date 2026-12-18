package dev.localweb.server;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.Uri;
import android.util.JsonReader;
import android.util.JsonToken;
import org.json.JSONObject;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.StringReader;
import java.nio.ByteBuffer;
import java.nio.charset.CodingErrorAction;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Iterator;
import java.util.Map;

/** Only saved settings, not website files, application identity, sync baselines or sessions. */
final class PortableSettings {
    private PortableSettings() {}

    static void write(Context c, Uri target, char[] password) throws Exception {
        JSONObject ftp = FtpProfile.read(c);
        Object profile = ftp.length() == 0 ? JSONObject.NULL : new JSONObject()
                .put("host", ftp.getString("host")).put("port", ftp.getInt("port"))
                .put("username", ftp.getString("user")).put("password", ftp.getString("password"))
                .put("remoteDirectory", ftp.getString("folder")).put("tls", ftp.getBoolean("tls"));
        SharedPreferences git = c.getSharedPreferences("github-site", Context.MODE_PRIVATE);
        SharedPreferences tunnel = TunnelManager.settings(c);
        JSONObject groups = new JSONObject().put("ftp", profile)
                .put("github", new JSONObject().put("repository", git.getString("repository", ""))
                    .put("ref", git.getString("ref", "")))
                .put("tunnel", new JSONObject().put("address", tunnel.getString("address", ""))
                    .put("token", tunnel.getString("token", "")).put("reconnect", tunnel.getBoolean("reconnect", true)))
                .put("siteLocation", new JSONObject().put("name", RuntimeFiles.siteName(c))
                    .put("external", RuntimeFiles.externalPath(c)));
        JSONObject document = new JSONObject().put("schema", 1).put("platform", "android").put("settings", groups);
        byte[] plain = validate(document).toString().getBytes(StandardCharsets.UTF_8);
        byte[] encrypted;
        try { encrypted = SettingsCipher.encrypt(plain, password); }
        finally { Arrays.fill(plain, (byte) 0); }
        // Do not open the destination until the complete encrypted backup has been generated.
        try (OutputStream out = c.getContentResolver().openOutputStream(target, "wt")) {
            if (out == null) throw new IOException("Ayar dosyası yazılamadı.");
            out.write(encrypted);
        }
    }

    static JSONObject read(Context c, Uri source, char[] password) throws Exception {
        byte[] bytes;
        try (InputStream in = c.getContentResolver().openInputStream(source);
             ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            if (in == null) throw new IOException("Ayar dosyası açılamadı.");
            byte[] buffer = new byte[4096];
            for (int n; (n = in.read(buffer)) != -1;) {
                if (n > SettingsCipher.MAX_FILE - out.size()) throw new IOException("Ayar dosyası boyut sınırını aşıyor.");
                out.write(buffer, 0, n);
            }
            bytes = out.toByteArray();
        }
        byte[] plain = SettingsCipher.decrypt(bytes, password);
        try {
            String text = StandardCharsets.UTF_8.newDecoder().onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT).decode(ByteBuffer.wrap(plain)).toString();
            // Strict streaming parse: bounded nesting, duplicate rejection, no arrays, no coercion.
            try (JsonReader reader = new JsonReader(new StringReader(text))) {
                reader.setLenient(false);
                JSONObject value = readObject(reader, 1);
                if (reader.peek() != JsonToken.END_DOCUMENT) throw new IOException("Geçersiz JSON biçimi.");
                return validate(value);
            }
        } finally { Arrays.fill(plain, (byte) 0); }
    }

    private static JSONObject readObject(JsonReader reader, int depth) throws Exception {
        if (depth > 3) throw new IOException("Ayar yapısı çok derin.");
        JSONObject object = new JSONObject();
        reader.beginObject();
        while (reader.hasNext()) {
            String name = reader.nextName();
            if (name.length() > 40 || object.length() >= 8 || object.has(name))
                throw new IOException("Geçersiz ayar alanı.");
            switch (reader.peek()) {
                case BEGIN_OBJECT: object.put(name, readObject(reader, depth + 1)); break;
                case STRING: object.put(name, reader.nextString()); break;
                case NUMBER:
                    String number = reader.nextString();
                    if (!number.matches("-?(0|[1-9][0-9]*)")) throw new IOException("Geçersiz sayı.");
                    object.put(name, Long.parseLong(number)); break;
                case BOOLEAN: object.put(name, reader.nextBoolean()); break;
                case NULL: reader.nextNull(); object.put(name, JSONObject.NULL); break;
                default: throw new IOException("Geçersiz ayar türü.");
            }
        }
        reader.endObject();
        return object;
    }

    private static void keys(JSONObject object, String... required) throws IOException {
        if (object.length() != required.length) throw new IOException("Eksik veya desteklenmeyen ayar alanı.");
        Iterator<String> it = object.keys();
        while (it.hasNext()) if (!Arrays.asList(required).contains(it.next()))
            throw new IOException("Desteklenmeyen ayar alanı.");
    }

    static JSONObject validate(JSONObject document) throws Exception {
        keys(document, "schema", "platform", "settings");
        PortableSettingsRules.integer(document.get("schema"), 1, 1, "Ayar sürümü");
        if (!"android".equals(document.get("platform"))) throw new IOException("Yalnızca şifreli Android ayar dosyası desteklenir.");
        JSONObject groups = document.getJSONObject("settings");
        keys(groups, "ftp", "github", "tunnel", "siteLocation");
        if (!groups.isNull("ftp")) {
            JSONObject ftp = groups.getJSONObject("ftp");
            keys(ftp, "host", "port", "username", "password", "remoteDirectory", "tls");
            PortableSettingsRules.host(ftp.get("host"));
            PortableSettingsRules.integer(ftp.get("port"), 1, 65535, "FTP portu");
            PortableSettingsRules.string(ftp.get("username"), 1024, "FTP kullanıcı adı");
            PortableSettingsRules.secret(ftp.get("password"), 4096, "FTP parolası");
            PortableSettingsRules.string(ftp.get("remoteDirectory"), 4096, "FTP başlangıç klasörü");
            PortableSettingsRules.bool(ftp.get("tls"), "FTP TLS");
        }
        JSONObject git = groups.getJSONObject("github");
        keys(git, "repository", "ref");
        PortableSettingsRules.repository(git.get("repository"));
        PortableSettingsRules.string(git.get("ref"), 1024, "GitHub dalı/etiketi");
        JSONObject tunnel = groups.getJSONObject("tunnel");
        keys(tunnel, "address", "token", "reconnect");
        PortableSettingsRules.tunnel(tunnel.get("address"));
        String token = PortableSettingsRules.secret(tunnel.get("token"), 8192, "Tünel tokeni");
        if (!token.isEmpty() && !token.equals(TunnelManager.parseToken(token))) throw new IOException("Geçersiz tünel tokeni.");
        PortableSettingsRules.bool(tunnel.get("reconnect"), "Tünel yeniden bağlanma");
        JSONObject location = groups.getJSONObject("siteLocation");
        keys(location, "name", "external");
        PortableSettingsRules.siteName(location.get("name"));
        PortableSettingsRules.external(location.get("external"));
        return document;
    }

    /** Never point to another edition’s private storage. Only existing safe private paths may be selected. */
    static boolean internalLocationAvailable(Context c, String name) {
        try {
            File root = c.getFilesDir().getCanonicalFile();
            File folder = name.isEmpty() ? new File(root, "site") : new File(root, "site-folders/" + name);
            File canonical = folder.getCanonicalFile();
            if (!canonical.equals(folder.getAbsoluteFile()) || !canonical.getPath().startsWith(root.getPath() + File.separator))
                return false;
            if (name.isEmpty()) return !folder.exists() || folder.isDirectory();
            File site = new File(folder, "site");
            return folder.isDirectory() && site.getCanonicalFile().equals(site.getAbsoluteFile())
                    && (!site.exists() || site.isDirectory());
        } catch (IOException error) { return false; }
    }

    static boolean externalLocationAvailable(Context c, String external) {
        try { return !external.isEmpty() && RuntimeFiles.validateExternal(c, new File(external)).getPath().equals(external); }
        catch (Exception error) { return false; }
    }

    private static void commit(SharedPreferences.Editor edit) throws IOException {
        if (!edit.commit()) throw new IOException("Ayarlar kaydedilemedi.");
    }

    private static void restore(SharedPreferences prefs, Map<String, ?> before, String... names) {
        SharedPreferences.Editor edit = prefs.edit();
        for (String key : names) {
            Object value = before.get(key);
            if (value instanceof String) edit.putString(key, (String) value);
            else if (value instanceof Boolean) edit.putBoolean(key, (Boolean) value);
            else edit.remove(key);
        }
        edit.commit();
    }

    static void apply(Context c, JSONObject data, boolean useExternal) throws Exception {
        JSONObject groups = validate(data).getJSONObject("settings");
        SharedPreferences ftpPrefs = c.getSharedPreferences("ftp-profile", Context.MODE_PRIVATE);
        SharedPreferences gitPrefs = c.getSharedPreferences("github-site", Context.MODE_PRIVATE);
        SharedPreferences tunnelPrefs = TunnelManager.settings(c);
        SharedPreferences locationPrefs = c.getSharedPreferences("site-location", Context.MODE_PRIVATE);
        Map<String, ?> oldFtp = ftpPrefs.getAll(), oldGit = gitPrefs.getAll(),
                oldTunnel = tunnelPrefs.getAll(), oldLocation = locationPrefs.getAll();
        JSONObject ftp = groups.optJSONObject("ftp"), git = groups.getJSONObject("github"),
                tunnel = groups.getJSONObject("tunnel"), location = groups.getJSONObject("siteLocation");
        String name = location.getString("name"), external = location.getString("external");
        if (useExternal && !externalLocationAvailable(c, external)) throw new IOException("Yerel site klasörü artık kullanılamıyor.");
        try {
            if (ftp == null) commit(ftpPrefs.edit().remove("encrypted"));
            else FtpProfile.save(c, new JSONObject().put("host", ftp.getString("host"))
                    .put("port", ftp.getInt("port")).put("user", ftp.getString("username"))
                    .put("password", ftp.getString("password")).put("folder", ftp.getString("remoteDirectory"))
                    .put("tls", ftp.getBoolean("tls")));
            // These caches contain no website data, but are tied to the old account/site.
            commit(gitPrefs.edit().putString("repository", git.getString("repository"))
                    .putString("ref", git.getString("ref")).remove("commit").remove("directory"));
            commit(tunnelPrefs.edit().putString("address", tunnel.getString("address"))
                    .putString("token", tunnel.getString("token")).putBoolean("reconnect", tunnel.getBoolean("reconnect")));
            if (useExternal) commit(locationPrefs.edit().putString("name", name).putString("external", external));
            else if (external.isEmpty() && internalLocationAvailable(c, name))
                commit(locationPrefs.edit().putString("name", name).remove("external"));
            RuntimeFiles.delete(new File(c.getFilesDir(), "ftp-work"));
            RuntimeFiles.delete(new File(c.getFilesDir(), "github-work"));
        } catch (Exception error) {
            // Separate preference stores: roll back values when a write or cache reset fails.
            restore(ftpPrefs, oldFtp, "encrypted");
            restore(gitPrefs, oldGit, "repository", "ref", "commit", "directory");
            restore(tunnelPrefs, oldTunnel, "address", "token", "reconnect");
            restore(locationPrefs, oldLocation, "name", "external");
            throw error;
        }
    }
}
