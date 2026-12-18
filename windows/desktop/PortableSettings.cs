using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Win32;

// A versioned encrypted backup, shared by both Windows editions. Version 1 fixes
// PBKDF2-HMAC-SHA256 (600,000 iterations), AES-256-CBC/PKCS7 and HMAC-SHA256.
// Layout: magic/version (8), salt (16), IV (16), ciphertext, MAC (32).
// The MAC authenticates every preceding byte; decrypt only after verification.
internal static class PortableSettings
{
    internal const int MaxPayloadBytes = 65536;
    internal const int MaxFileBytes = MaxPayloadBytes + 88;
    internal const int Iterations = 600000;
    private const int HeaderSize = 40, TagSize = 32;
    private static readonly byte[] Magic = Encoding.ASCII.GetBytes("RWSWIN01");
    private static readonly UTF8Encoding Utf8 = new UTF8Encoding(false, true);

    private static JavaScriptSerializer Serializer()
    {
        return new JavaScriptSerializer { MaxJsonLength = MaxPayloadBytes, RecursionLimit = 10 };
    }

    internal static Dictionary<string, object> Decode(string json)
    {
        if (Utf8.GetByteCount(json) > MaxPayloadBytes) throw new InvalidDataException("Ayar dosyası çok büyük.");
        var root = Object(Serializer().DeserializeObject(json), "schema", "platform", "settings");
        if (Int(root, "schema", 1, 1) != 1 || String(root, "platform", 16, false) != "windows")
            throw new InvalidDataException("Desteklenmeyen Windows ayar dosyası.");
        var settings = Object(Required(root, "settings"), "port", "tray", "lan", "startup", "site", "ftp", "github", "tunnel");
        Int(settings, "port", 1024, 65535);
        Bool(settings, "tray");
        Bool(settings, "lan");
        Bool(settings, "startup");
        String(settings, "site", 4096, true);
        if (Required(settings, "ftp") != null) settings["ftp"] = ValidateFtp(settings["ftp"]);
        if (Required(settings, "github") != null)
        {
            var github = Object(settings["github"], "repository", "ref");
            github["repository"] = GitHubSite.Repository(String(github, "repository", 256, false));
            String(github, "ref", 1024, true);
        }
        if (Required(settings, "tunnel") != null)
        {
            var tunnel = Object(settings["tunnel"], "binary", "address", "token");
            String(tunnel, "binary", 4096, true);
            var address = String(tunnel, "address", 4096, false);
            Uri uri;
            if (!Uri.TryCreate(address, UriKind.Absolute, out uri) || uri.Scheme != "https" ||
                !string.IsNullOrEmpty(uri.UserInfo) || string.IsNullOrEmpty(uri.Host))
                throw new InvalidDataException("Geçersiz HTTPS tünel adresi.");
            String(tunnel, "token", 16384, false);
        }
        return settings;
    }

    internal static string Encode(Dictionary<string, object> settings)
    {
        var json = Serializer().Serialize(new Dictionary<string, object> {
            { "schema", 1 }, { "platform", "windows" }, { "settings", settings }
        });
        Decode(json);
        return json;
    }

    private static void ValidatePassword(string password)
    {
        if (password == null || password.Length < 12 || password.Length > 1024 ||
            string.IsNullOrWhiteSpace(password))
            throw new InvalidDataException("En az 12 karakterli bir yedek parolası gerekli.");
    }

    internal static byte[] Encrypt(Dictionary<string, object> settings, string password)
    {
        ValidatePassword(password);
        var plain = Utf8.GetBytes(Encode(settings));
        var salt = new byte[16];
        var iv = new byte[16];
        using (var random = RandomNumberGenerator.Create()) { random.GetBytes(salt); random.GetBytes(iv); }
        byte[] encKey = null, macKey = null;
        try
        {
            using (var kdf = new Rfc2898DeriveBytes(password, salt, Iterations, HashAlgorithmName.SHA256))
            {
                encKey = kdf.GetBytes(32);
                macKey = kdf.GetBytes(32);
            }
            byte[] cipher;
            using (var aes = Aes.Create())
            {
                aes.Key = encKey; aes.IV = iv; aes.Mode = CipherMode.CBC; aes.Padding = PaddingMode.PKCS7;
                using (var enc = aes.CreateEncryptor()) cipher = enc.TransformFinalBlock(plain, 0, plain.Length);
            }
            var output = new byte[HeaderSize + cipher.Length + TagSize];
            Buffer.BlockCopy(Magic, 0, output, 0, Magic.Length);
            Buffer.BlockCopy(salt, 0, output, Magic.Length, salt.Length);
            Buffer.BlockCopy(iv, 0, output, Magic.Length + salt.Length, iv.Length);
            Buffer.BlockCopy(cipher, 0, output, HeaderSize, cipher.Length);
            using (var hmac = new HMACSHA256(macKey))
            {
                var tag = hmac.ComputeHash(output, 0, output.Length - TagSize);
                Buffer.BlockCopy(tag, 0, output, output.Length - TagSize, TagSize);
            }
            return output;
        }
        finally { Clear(plain); Clear(encKey); Clear(macKey); }
    }

    internal static Dictionary<string, object> Decrypt(byte[] input, string password)
    {
        ValidatePassword(password);
        if (input == null || input.Length < HeaderSize + 16 + TagSize || input.Length > MaxFileBytes ||
            (input.Length - HeaderSize - TagSize) % 16 != 0 ||
            !Magic.SequenceEqual(input.Take(Magic.Length)))
            throw new InvalidDataException("Geçersiz veya desteklenmeyen şifreli ayar dosyası.");
        var salt = new byte[16];
        var iv = new byte[16];
        Buffer.BlockCopy(input, Magic.Length, salt, 0, salt.Length);
        Buffer.BlockCopy(input, Magic.Length + salt.Length, iv, 0, iv.Length);
        byte[] encKey = null, macKey = null, plain = null;
        try
        {
            using (var kdf = new Rfc2898DeriveBytes(password, salt, Iterations, HashAlgorithmName.SHA256))
            {
                encKey = kdf.GetBytes(32);
                macKey = kdf.GetBytes(32);
            }
            using (var hmac = new HMACSHA256(macKey))
            {
                var tag = hmac.ComputeHash(input, 0, input.Length - TagSize);
                int difference = 0;
                for (int i = 0; i < TagSize; i++) difference |= tag[i] ^ input[input.Length - TagSize + i];
                if (difference != 0) throw new CryptographicException("Yedek parolası yanlış veya dosya bozulmuş.");
            }
            using (var aes = Aes.Create())
            {
                aes.Key = encKey; aes.IV = iv; aes.Mode = CipherMode.CBC; aes.Padding = PaddingMode.PKCS7;
                using (var dec = aes.CreateDecryptor())
                    plain = dec.TransformFinalBlock(input, HeaderSize, input.Length - HeaderSize - TagSize);
            }
            if (plain.Length > MaxPayloadBytes) throw new InvalidDataException("Ayar dosyası çok büyük.");
            return Decode(Utf8.GetString(plain));
        }
        finally { Clear(plain); Clear(encKey); Clear(macKey); }
    }

    internal static void Clear(byte[] data)
    {
        if (data != null) Array.Clear(data, 0, data.Length);
    }

    internal static byte[] Read(string path)
    {
        using (var input = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read))
        {
            if (input.Length > MaxFileBytes) throw new InvalidDataException("Ayar dosyası çok büyük.");
            var data = new byte[MaxFileBytes + 1];
            int length = 0, count;
            while (length < data.Length && (count = input.Read(data, length, data.Length - length)) > 0) length += count;
            if (length > MaxFileBytes) throw new InvalidDataException("Ayar dosyası çok büyük.");
            Array.Resize(ref data, length);
            return data;
        }
    }

    internal static void AtomicWrite(string path, byte[] bytes)
    {
        var stage = path + ".tmp-" + Guid.NewGuid().ToString("N");
        try
        {
            using (var stream = new FileStream(stage, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                stream.Write(bytes, 0, bytes.Length);
                stream.Flush(true);
            }
            if (File.Exists(path)) File.Replace(stage, path, null);
            else File.Move(stage, path);
        }
        finally { if (File.Exists(stage)) File.Delete(stage); }
    }

    private static Dictionary<string, object> Object(object value, params string[] keys)
    {
        var map = value as Dictionary<string, object>;
        if (map == null || map.Count != keys.Length || map.Keys.Any(key => !keys.Contains(key)))
            throw new InvalidDataException("Bilinmeyen veya eksik ayar alanı.");
        return map;
    }

    private static object Required(Dictionary<string, object> map, string key)
    {
        object value;
        if (!map.TryGetValue(key, out value)) throw new InvalidDataException("Eksik ayar alanı.");
        return value;
    }

    private static int Int(Dictionary<string, object> map, string key, int min, int max)
    {
        var value = Required(map, key);
        if (!(value is int) || (int)value < min || (int)value > max)
            throw new InvalidDataException("Geçersiz sayısal ayar.");
        return (int)value;
    }

    private static bool Bool(Dictionary<string, object> map, string key)
    {
        var value = Required(map, key);
        if (!(value is bool)) throw new InvalidDataException("Geçersiz mantıksal ayar.");
        return (bool)value;
    }

    private static string String(Dictionary<string, object> map, string key, int max, bool empty)
    {
        var value = Required(map, key) as string;
        if (value == null || value.Length > max || (!empty && value.Length == 0) || value.Any(Char.IsControl))
            throw new InvalidDataException("Geçersiz metin ayarı.");
        return value;
    }

    private static Dictionary<string, object> ValidateFtp(object value)
    {
        var ftp = Object(value, "host", "port", "user", "password", "folder", "tls", "mode");
        // The saved form may contain incomplete fields; restoring does not connect.
        String(ftp, "host", 1024, true);
        Int(ftp, "port", 1, 65535);
        String(ftp, "user", 1024, true);
        String(ftp, "password", 16384, true);
        String(ftp, "folder", 4096, true);
        Bool(ftp, "tls");
        if (String(ftp, "mode", 16, false) != "list") throw new InvalidDataException("Geçersiz FTP profili.");
        return ftp;
    }
}

internal sealed partial class ServerWindow
{
    private bool applyingPortableSettings;
    private static string PortableFtpPath { get { return Path.Combine(Path.GetDirectoryName(ManagedSite), "ftp-profile.bin"); } }

    private static JavaScriptSerializer ProfileSerializer()
    {
        return new JavaScriptSerializer { MaxJsonLength = 262144, RecursionLimit = 10 };
    }

    private static Dictionary<string, object> ReadLocalFtp()
    {
        byte[] encrypted;
        try
        {
            using (var input = new FileStream(PortableFtpPath, FileMode.Open, FileAccess.Read, FileShare.Read))
            {
                if (input.Length > 262144) throw new InvalidDataException();
                encrypted = new byte[(int)input.Length];
                int offset = 0, count;
                while (offset < encrypted.Length &&
                    (count = input.Read(encrypted, offset, encrypted.Length - offset)) > 0) offset += count;
                if (offset != encrypted.Length || input.ReadByte() != -1) throw new InvalidDataException();
            }
        }
        catch (FileNotFoundException) { return null; }
        catch (DirectoryNotFoundException) { return null; }
        var plaintext = ProtectedData.Unprotect(encrypted, null, DataProtectionScope.CurrentUser);
        try
        {
            var profile = ProfileSerializer().Deserialize<Dictionary<string, object>>(Encoding.UTF8.GetString(plaintext));
            if (profile == null) throw new InvalidDataException();
            return profile;
        }
        finally { PortableSettings.Clear(plaintext); }
    }

    private static string[] ReadLocalTunnel(RegistryKey key)
    {
        var saved = key == null ? null : key.GetValue(TunnelProfileValue);
        if (saved == null) return null;
        var encrypted = saved as byte[];
        if (encrypted == null || encrypted.Length > 262144) throw new InvalidDataException();
        var plaintext = ProtectedData.Unprotect(encrypted, null, DataProtectionScope.CurrentUser);
        try
        {
            var profile = ProfileSerializer().Deserialize<string[]>(Encoding.UTF8.GetString(plaintext));
            if (profile == null || profile.Length != 3 || profile.Any(x => x == null)) throw new InvalidDataException();
            return profile;
        }
        finally { PortableSettings.Clear(plaintext); }
    }

    private static byte[] ProtectProfile(object profile)
    {
        var plaintext = Encoding.UTF8.GetBytes(ProfileSerializer().Serialize(profile));
        try { return ProtectedData.Protect(plaintext, null, DataProtectionScope.CurrentUser); }
        finally { PortableSettings.Clear(plaintext); }
    }

    private void AddPortableSettingsMenu()
    {
        var menu = new ToolStripMenuItem("Ayarlar");
        menu.DropDownItems.Add("Ayarları dışa aktar", null, delegate { ExportPortableSettings(); });
        menu.DropDownItems.Add("Ayarları içe aktar", null, delegate { ImportPortableSettings(); });
        actions.Items.Add(menu);
    }

    private string RequestBackupPassword(bool confirm)
    {
        using (var dialog = new Form { Text = confirm ? "Yedeği şifrele" : "Yedek parolası",
            ClientSize = new System.Drawing.Size(500, confirm ? 220 : 160), StartPosition = FormStartPosition.CenterParent,
            FormBorderStyle = FormBorderStyle.FixedDialog, MaximizeBox = false, MinimizeBox = false, ShowInTaskbar = false })
        {
            var explanation = new Label { Text = confirm ? "FTP parolası ve Cloudflare tokenı dahil tüm kayıtlı ayarlar şifrelenir.\nEn az 12 karakter kullanın. Unutulan parola kurtarılamaz." :
                "Şifreli ayar yedeğinin parolasını girin.", Left = 16, Top = 16, Width = 466, Height = 51 };
            var first = new TextBox { Left = 16, Top = 72, Width = 466, UseSystemPasswordChar = true,
                MaxLength = 1024, AccessibleName = "Yedek parolası" };
            var second = new TextBox { Left = 16, Top = 132, Width = 466, UseSystemPasswordChar = true,
                MaxLength = 1024, AccessibleName = "Yedek parolasını doğrula" };
            var ok = new Button { Left = 296, Top = confirm ? 185 : 120, Width = 86, Text = "Tamam" };
            var cancel = new Button { Left = 390, Top = ok.Top, Width = 92, Text = "İptal", DialogResult = DialogResult.Cancel };
            ok.Click += delegate {
                if (first.Text.Length < 12 || string.IsNullOrWhiteSpace(first.Text) || (confirm && first.Text != second.Text))
                {
                    MessageBox.Show(dialog, "En az 12 karakterli ve eşleşen parola girin.", "Yedek parolası");
                    return;
                }
                dialog.DialogResult = DialogResult.OK;
            };
            dialog.Controls.AddRange(new Control[] { explanation, first, ok, cancel });
            if (confirm)
            {
                dialog.Controls.Add(new Label { Text = "Parolayı tekrar girin", Left = 16, Top = 107, Width = 466, Height = 23 });
                dialog.Controls.Add(second);
            }
            dialog.AcceptButton = ok;
            dialog.CancelButton = cancel;
            if (dialog.ShowDialog(this) != DialogResult.OK) return null;
            var result = first.Text;
            first.Clear(); second.Clear();
            return result;
        }
    }

    private Dictionary<string, object> SnapshotPortableSettings()
    {
        var settings = new Dictionary<string, object> { { "port", (int)port.Value }, { "tray", useTray.Checked },
            { "lan", useLan.Checked }, { "startup", launchAtSignIn.Checked }, { "site", site.Text.Trim() },
            { "ftp", ReadLocalFtp() }, { "github", null }, { "tunnel", null } };
        using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
        {
            var repo = key == null ? "" : key.GetValue("GitHubRepository", "") as string;
            if (!string.IsNullOrEmpty(repo)) settings["github"] = new Dictionary<string, object> {
                { "repository", repo }, { "ref", key.GetValue("GitHubRef", "") as string ?? "" }
            };
            var profile = ReadLocalTunnel(key);
            if (profile != null) settings["tunnel"] = new Dictionary<string, object> {
                { "binary", profile[0] }, { "address", profile[1] }, { "token", profile[2] }
            };
        }
        return settings;
    }

    private void ExportPortableSettings()
    {
        if (changing || checkingUpdates) { ShowError("Önce çalışmakta olan işlemi tamamlayın."); return; }
        try
        {
            string path;
            using (var picker = new SaveFileDialog {
                Filter = "Şifreli Windows ayar yedeği (*.rwsbak)|*.rwsbak", FileName = "rust-web-server-settings.rwsbak",
                DefaultExt = "rwsbak", AddExtension = true, OverwritePrompt = true
            })
            {
                if (picker.ShowDialog(this) != DialogResult.OK) return;
                path = picker.FileName;
            }
            if (!SafeBackupPath(path)) { ShowError("Yedeği site klasörünün ve uygulama veri klasörünün dışında kaydedin."); return; }
            var password = RequestBackupPassword(true);
            if (password == null) return;
            UseWaitCursor = true;
            try { PortableSettings.AtomicWrite(path, PortableSettings.Encrypt(SnapshotPortableSettings(), password)); }
            finally { UseWaitCursor = false; }
            Record("Şifreli Windows ayarları dışa aktarıldı");
            MessageBox.Show(this, "Kayıtlı FTP ve Cloudflare kimlik bilgileri dahil ayarlar şifreli olarak kaydedildi. Site dosyaları ve oturumlar bu yedekte yoktur.",
                "Ayarlar", MessageBoxButtons.OK, MessageBoxIcon.Information);
        }
        catch (Exception error) { Record("Ayar dışa aktarma: " + error.GetType().Name); ShowError("Ayarlar güvenli biçimde dışa aktarılamadı."); }
    }

    private static bool IsWithin(string path, string folder)
    {
        if (string.IsNullOrWhiteSpace(folder)) return false;
        var full = Path.GetFullPath(path).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        var parent = Path.GetFullPath(folder).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        return string.Equals(full, parent, StringComparison.OrdinalIgnoreCase) ||
            full.StartsWith(parent + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
    }

    private bool SafeBackupPath(string path)
    {
        if (IsWithin(path, Path.GetDirectoryName(ManagedSite)) || IsWithin(path, Package)) return false;
        return !IsWithin(path, site.Text.Trim());
    }

    private bool AskToRestore(string message)
    {
        return MessageBox.Show(this, message, "Ayarları içe aktar", MessageBoxButtons.YesNo,
            MessageBoxIcon.Warning, MessageBoxDefaultButton.Button2) == DialogResult.Yes;
    }

    private static bool IsLocalAbsolute(string path)
    {
        return !string.IsNullOrWhiteSpace(path) && path.Length >= 3 && char.IsLetter(path[0]) &&
            path[1] == ':' && (path[2] == '\\' || path[2] == '/') && path.IndexOf(':', 2) < 0;
    }

    private void ImportPortableSettings()
    {
        if (!RequireStopped()) return;
        if (tunnel != null || checkingUpdates) { ShowError("Önce tüneli veya güncelleme işlemini durdurun."); return; }
        try
        {
            byte[] archive;
            using (var picker = new OpenFileDialog {
                Filter = "Şifreli Windows ayar yedeği (*.rwsbak)|*.rwsbak", CheckFileExists = true, Multiselect = false
            })
            {
                if (picker.ShowDialog(this) != DialogResult.OK) return;
                archive = PortableSettings.Read(picker.FileName);
            }
            var password = RequestBackupPassword(false);
            if (password == null) return;
            Dictionary<string, object> settings;
            UseWaitCursor = true;
            try { settings = PortableSettings.Decrypt(archive, password); }
            finally { UseWaitCursor = false; }

            bool chosenLan = (bool)settings["lan"];
            bool chosenStartup = (bool)settings["startup"];
            // Enabling either permission requires separate explicit confirmation.
            if (chosenLan && !useLan.Checked)
                chosenLan = AskToRestore("Yedekte yerel ağ erişimi açık. Bu uygulamaya da yerel ağ erişimi verilsin mi?");
            if (chosenStartup && !launchAtSignIn.Checked)
                chosenStartup = AskToRestore("Yedekte Windows açılışında otomatik sunucu başlatma açık. Bu uygulama da otomatik başlatılsın mı?");
            var chosenSite = site.Text;
            var importedSite = (string)settings["site"];
            if (!string.Equals(importedSite, chosenSite, StringComparison.OrdinalIgnoreCase))
            {
                if (importedSite.Length == 0)
                {
                    if (AskToRestore("Yedekte site klasörü seçilmemiş. Mevcut site seçimi kaldırılsın mı?")) chosenSite = "";
                }
                else if (IsLocalAbsolute(importedSite) && Directory.Exists(importedSite) && new DirectoryInfo(importedSite).Parent != null)
                {
                    if (AskToRestore("Yedekteki site klasörünü kullanmak iki sürümün aynı dosyaları kullanmasına neden olabilir.\n\n" +
                        importedSite + "\n\nBu klasöre geçilsin mi?")) chosenSite = Path.GetFullPath(importedSite);
                }
                else MessageBox.Show(this, "Yedekteki site klasörü bu bilgisayarda kullanılamıyor; mevcut seçim korunacak.",
                    "Ayarlar", MessageBoxButtons.OK, MessageBoxIcon.Warning);
            }
            var profile = settings["tunnel"] as Dictionary<string, object>;
            string binary = profile == null ? "" : (string)profile["binary"];
            if (binary.Length != 0)
            {
                // A backup can contain a custom executable path. Never silently trust it.
                if (!IsLocalAbsolute(binary) || !File.Exists(binary) || !string.Equals(Path.GetExtension(binary), ".exe", StringComparison.OrdinalIgnoreCase))
                {
                    MessageBox.Show(this, "Yedekteki özel Cloudflared dosyası kullanılamıyor; paket içindeki dosya seçilecek.", "Ayarlar");
                    binary = "";
                }
                else if (!AskToRestore("Yedek özel bir Cloudflared yürütülebilir dosyası belirtiyor:\n\n" + binary +
                    "\n\nYalnız kendi güvendiğiniz dosyayı seçin. Bu yolu kullanmak istiyor musunuz?")) binary = "";
            }
            int chosenPort = (int)settings["port"];
            if (chosenPort != (int)port.Value && !AskToRestore("Yedekteki port: " + chosenPort + "; mevcut port: " + port.Value +
                ".\n\nStandart ve Advanced aynı anda çalışacaksa farklı portlar kullanmalıdır. Yedekteki porta geçilsin mi?"))
                chosenPort = (int)port.Value;
            try { AvailablePort(chosenPort, 1, chosenLan ? IPAddress.Any : IPAddress.Loopback); }
            catch (IOException)
            {
                if (chosenPort == (int)port.Value)
                {
                    if (!AskToRestore("Mevcut port " + chosenPort + " şu anda kullanılamıyor. Sunucuyu başlatmadan önce kullanılabilir bir port seçmelisiniz. Diğer ayarlar aktarılsın mı?")) return;
                }
                else
                {
                    if (!AskToRestore("Yedekteki " + chosenPort + " bağlantı noktası şu anda kullanılamıyor (diğer Rust Web Server sürümü kullanıyor olabilir). Mevcut " + port.Value +
                        " bağlantı noktası korunsun ve diğer ayarlar aktarılsın mı?")) return;
                    chosenPort = (int)port.Value;
                }
            }
            string summary = "Bağlantı noktası: " + port.Value + " → " + chosenPort +
                "\nSistem tepsisi: " + ((bool)settings["tray"] ? "Açık" : "Kapalı") +
                "\nYerel ağ: " + (chosenLan ? "Açık" : "Kapalı") +
                "\nOtomatik başlatma: " + (chosenStartup ? "Açık" : "Kapalı") +
                "\nSite klasörü: " + (chosenSite == site.Text ? "Korunacak" : "Değişecek") +
                "\nFTP profili ve parolası: " + (settings["ftp"] == null ? "Silinecek" : "Değiştirilecek") +
                "\nCloudflare profili ve tokenı: " + (profile == null ? "Silinecek" : "Değiştirilecek") +
                "\nGitHub profili: " + (settings["github"] == null ? "Silinecek" : "Değiştirilecek") +
                "\n\nMevcut kayıtlı ayarlar bu yedekle değiştirilecek. Sunucu ve tünel başlatılmayacak." +
                "\nStandart ve Advanced sürümlerini aynı anda kullanırken farklı portlar seçin." +
                (profile == null ? "" : "\nAynı Cloudflare tünelini iki sürümde birden açmayın; trafik yanlış sunucuya yönlenebilir.");
            if (!AskToRestore(summary + "\n\nDevam edilsin mi?")) return;
            ApplyPortableSettings(settings, chosenPort, chosenLan, chosenStartup, chosenSite, binary);
            Record("Şifreli Windows ayarları içe aktarıldı");
            MessageBox.Show(this, "Ayarlar aktarıldı. Site dosyaları değişmedi. Sunucuyu ve tüneli gerektiğinde elle başlatın.",
                "Ayarlar", MessageBoxButtons.OK, MessageBoxIcon.Information);
        }
        catch (CryptographicException) { ShowError("Yedek parolası yanlış, dosya bozulmuş veya ayarlar korunamadı."); }
        catch (Exception error) { Record("Ayar içe aktarma: " + error.GetType().Name); ShowError("Ayar dosyası geçersiz veya ayarlar kaydedilemedi."); }
    }

    private void ApplyPortableSettings(Dictionary<string, object> settings, int chosenPort, bool chosenLan, bool chosenStartup,
        string chosenSite, string binary)
    {
        // Prepare both encrypted profiles before mutating any persistent state.
        byte[] ftpBytes = settings["ftp"] == null ? null : ProtectProfile(settings["ftp"]);
        var values = new Dictionary<string, object> {
            { "Port", chosenPort }, { "Tray", (bool)settings["tray"] ? 1 : 0 },
            { "Lan", chosenLan ? 1 : 0 }, { "Site", chosenSite },
            { "GitHubSiteCommit", null }, { "GitHubSiteDirectory", null }
        };
        var github = settings["github"] as Dictionary<string, object>;
        values["GitHubRepository"] = github == null ? null : github["repository"];
        values["GitHubRef"] = github == null ? null : github["ref"];
        var tunnelProfile = settings["tunnel"] as Dictionary<string, object>;
        values[TunnelProfileValue] = tunnelProfile == null ? null :
            ProtectProfile(new[] { binary, (string)tunnelProfile["address"], (string)tunnelProfile["token"] });

        using (var key = Registry.CurrentUser.CreateSubKey(RegistryPath))
        using (var run = Registry.CurrentUser.CreateSubKey(RunKey))
        {
            var original = new Dictionary<string, object>();
            var kinds = new Dictionary<string, RegistryValueKind>();
            foreach (var name in values.Keys)
            {
                original[name] = key.GetValue(name, null, RegistryValueOptions.DoNotExpandEnvironmentNames);
                if (original[name] != null) kinds[name] = key.GetValueKind(name);
            }
            var originalRun = run.GetValue(RunValue, null, RegistryValueOptions.DoNotExpandEnvironmentNames);
            var originalRunKind = originalRun == null ? RegistryValueKind.String : run.GetValueKind(RunValue);
            try
            {
                foreach (var pair in values)
                    if (pair.Value == null) key.DeleteValue(pair.Key, false);
                    else key.SetValue(pair.Key, pair.Value);
                if (chosenStartup) run.SetValue(RunValue, Quote(Application.ExecutablePath) + " --tray");
                else run.DeleteValue(RunValue, false);
                // Last mutating operation; atomic replacement leaves old FTP profile intact on failure.
                if (ftpBytes == null)
                {
                    try { File.Delete(PortableFtpPath); }
                    catch (DirectoryNotFoundException) { }
                }
                else
                {
                    Directory.CreateDirectory(Path.GetDirectoryName(PortableFtpPath));
                    PortableSettings.AtomicWrite(PortableFtpPath, ftpBytes);
                }
            }
            catch
            {
                foreach (var pair in original)
                    if (pair.Value == null) key.DeleteValue(pair.Key, false);
                    else key.SetValue(pair.Key, pair.Value, kinds[pair.Key]);
                if (originalRun == null) run.DeleteValue(RunValue, false);
                else run.SetValue(RunValue, originalRun, originalRunKind);
                throw;
            }
        }
        applyingPortableSettings = true;
        try
        {
            site.Text = chosenSite;
            port.Value = chosenPort;
            useTray.Checked = (bool)settings["tray"];
            useLan.Checked = chosenLan;
            launchAtSignIn.Checked = chosenStartup;
            UpdateControls();
        }
        finally { applyingPortableSettings = false; }
    }
}
