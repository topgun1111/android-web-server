using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Reflection;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;

internal sealed partial class ServerWindow
{
    private const string ReleaseEndpoint = "https://api.github.com/repos/topgun1111/android-web-server/releases?per_page=30";
    private const string SetupFilename = "rust-web-server-windows-x64-setup.exe";
    private const string PartialFilename = "rust-web-server-windows-x64-partial-update.exe";
    private const string PartialManifestFilename = "windows-partial.json";
    private const long MaximumManifestSize = 4L * 1024 * 1024;
    private const long MaximumInstallerSize = 250L * 1024 * 1024;
    private bool checkingUpdates;

    public sealed class Release
    {
        public string tag_name { get; set; }
        public bool draft { get; set; }
        public bool prerelease { get; set; }
        public List<Asset> assets { get; set; }
    }

    public sealed class Asset
    {
        public string name { get; set; }
        public string digest { get; set; }
        public long size { get; set; }
    }

    public sealed class RuntimeManifest
    {
        public int schema { get; set; }
        public List<RuntimeFile> files { get; set; }
    }

    public sealed class RuntimeFile
    {
        public string path { get; set; }
        public string sha256 { get; set; }
        public long size { get; set; }
    }

    private void AddUpdateMenu()
    {
        var menu = new ToolStripMenuItem("Sürüm");
        menu.DropDownItems.Add("Güncellemeleri kontrol et…", null, async delegate { await CheckUpdates(); });
        actions.Items.Add(menu);
    }

    private async Task CheckUpdates()
    {
        if (checkingUpdates || changing) return;
        checkingUpdates = true;
        try
        {
            using (var client = GitHubNetwork.Create(true, TimeSpan.FromMinutes(2)))
            {
                var current = Assembly.GetExecutingAssembly().GetName().Version;
                var candidate = await FindUpdate(client, current);
                if (candidate == null)
                {
                    MessageBox.Show(this, "Daha yeni bir sürüm bulunamadı.", "Rust Web Server");
                    return;
                }
                var partial = await FindPartialInstaller(client, candidate, Package);
                var selected = partial ?? InstallerAsset(candidate);
                var updateKind = partial == null ? "Tam güncelleme" : "Kısmi güncelleme";
                var answer = MessageBox.Show(this, "Yeni sürüm: " + candidate.tag_name.Substring(6)
                    + ". " + updateKind + " (" + (selected.size / 1048576.0).ToString("F1")
                    + " MB) indirilecek ve sunucu güvenli biçimde durdurulacak.",
                    "Windows güncellemesi", MessageBoxButtons.OKCancel);
                if (answer != DialogResult.OK) return;

                var directory = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "Rust Web Server", "updates", candidate.tag_name, Guid.NewGuid().ToString("N"));
                Directory.CreateDirectory(directory);
                var target = Path.Combine(directory, selected.name);
                bool launched = false;
                try
                {
                    bool fallback = false;
                    try
                    {
                        await DownloadAsset(client, candidate, selected, target, MaximumInstallerSize);
                    }
                    catch (Exception error)
                    {
                        if (partial == null) throw;
                        Record("Kısmi güncelleme başarısız. Tam kurulum indiriliyor: " + error.Message);
                        fallback = true;
                    }
                    if (fallback)
                    {
                        var full = InstallerAsset(candidate);
                        if (MessageBox.Show(this, "Kısmi güncelleme indirilemedi. Tam kurulumu ("
                            + (full.size / 1048576.0).ToString("F1") + " MB) indirmek ister misiniz?",
                            "Windows güncellemesi", MessageBoxButtons.OKCancel) != DialogResult.OK) return;
                        if (File.Exists(target)) File.Delete(target);
                        target = Path.Combine(directory, SetupFilename);
                        await DownloadInstaller(client, candidate, target);
                    }
                    if (server != null) await StopServer();
                    if (server != null) throw new IOException("Sunucu kapanmadı. Güncelleme başlatılmadı.");
                    Process.Start(new ProcessStartInfo(target) { UseShellExecute = true });
                    launched = true;
                    exiting = true;
                    Close();
                }
                finally { if (!launched) Directory.Delete(directory, true); }
            }
        }
        catch (Exception error)
        {
            string message = GitHubNetwork.Failure(error, "GitHub güncelleme bağlantısı");
            Record(message);
            ShowError(message);
        }
        finally { checkingUpdates = false; }
    }

    internal static async Task<Release> FindUpdate(HttpClient client, Version current)
    {
        using (var response = await client.GetAsync(ReleaseEndpoint))
        {
            GitHubNetwork.CheckStatus(response, "GitHub sürüm listesi");
            var body = await response.Content.ReadAsStringAsync();
            var releases = new JavaScriptSerializer().Deserialize<List<Release>>(body);
            return releases.Where(r => !r.draft && !r.prerelease
                    && r.tag_name != null && Regex.IsMatch(r.tag_name, @"\Arust-v[0-9]+\.[0-9]+\.[0-9]+\z")
                    && r.assets != null && r.assets.Any(a => a.name == SetupFilename))
                .OrderByDescending(r => new Version(r.tag_name.Substring(6) + ".0"))
                .FirstOrDefault(r => new Version(r.tag_name.Substring(6) + ".0") > current);
        }
    }

    internal static Asset InstallerAsset(Release release)
    {
        var asset = release.assets.Single(a => a.name == SetupFilename);
        ValidateAsset(asset, MaximumInstallerSize);
        return asset;
    }

    private static void ValidateAsset(Asset asset, long limit)
    {
        if (asset == null || asset.size < 1 || asset.size > limit || asset.digest == null
                || !Regex.IsMatch(asset.digest, @"\Asha256:[0-9a-fA-F]{64}\z"))
            throw new IOException("Yayın dosyasının boyutu veya SHA-256 bilgisi geçersiz.");
    }

    // The manifest lists all files intentionally omitted from the partial installer.
    // Only an exact match allows an update to reuse those files.
    internal static bool RuntimeMatches(string directory, RuntimeManifest manifest)
    {
        if (manifest == null || manifest.schema != 1 || manifest.files == null
                || manifest.files.Count < 2 || manifest.files.Count > 10000)
            return false;
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        try
        {
            foreach (var entry in manifest.files)
            {
                if (entry == null || entry.path == null || entry.sha256 == null || entry.size < 0
                        || !Regex.IsMatch(entry.sha256, @"\A[0-9a-fA-F]{64}\z")
                        || !Regex.IsMatch(entry.path, @"\A(?:php/[A-Za-z0-9 _./+()-]+|cloudflared\.exe)\z")
                        || entry.path.Split('/').Any(p => p == "." || p == ".." || p.Length == 0)
                        || !seen.Add(entry.path))
                    return false;
                var path = Path.Combine(directory, entry.path.Replace('/', Path.DirectorySeparatorChar));
                var info = new FileInfo(path);
                if (!info.Exists || info.Length != entry.size) return false;
                // A user's replacement runtime file or an unreadable file requires full Setup.
                using (var stream = File.OpenRead(path))
                using (var sha = SHA256.Create())
                {
                    var hash = BitConverter.ToString(sha.ComputeHash(stream)).Replace("-", "");
                    if (!hash.Equals(entry.sha256, StringComparison.OrdinalIgnoreCase)) return false;
                }
            }
            return seen.Contains("php/php.exe") && seen.Contains("cloudflared.exe");
        }
        catch (IOException) { return false; }
        catch (UnauthorizedAccessException) { return false; }
    }

    private static async Task<Asset> FindPartialInstaller(HttpClient client, Release release, string package)
    {
        try
        {
            var partial = release.assets.SingleOrDefault(a => a.name == PartialFilename);
            var manifest = release.assets.SingleOrDefault(a => a.name == PartialManifestFilename);
            if (partial == null || manifest == null) return null;
            ValidateAsset(partial, MaximumInstallerSize);
            ValidateAsset(manifest, MaximumManifestSize);
            if (partial.size + manifest.size >= InstallerAsset(release).size * 0.85) return null;
            // Verify the GitHub digest and size before parsing the manifest.
            var temp = Path.Combine(Path.GetTempPath(), "rust-runtime-" + Guid.NewGuid().ToString("N") + ".json");
            try
            {
                await DownloadAsset(client, release, manifest, temp, MaximumManifestSize);
                var runtime = new JavaScriptSerializer { MaxJsonLength = (int)MaximumManifestSize }
                    .Deserialize<RuntimeManifest>(File.ReadAllText(temp));
                if (await Task.Run(() => RuntimeMatches(package, runtime))) return partial;
            }
            finally { if (File.Exists(temp)) File.Delete(temp); }
        }
        catch (Exception) { /* The verified full installer is always available as fallback. */ }
        return null;
    }

    internal static Task DownloadInstaller(HttpClient client, Release release, string target)
    {
        return DownloadAsset(client, release, InstallerAsset(release), target, MaximumInstallerSize);
    }

    private static async Task DownloadAsset(HttpClient client, Release release, Asset asset, string target, long limit)
    {
        ValidateAsset(asset, limit);
        var url = "https://github.com/topgun1111/android-web-server/releases/download/" + release.tag_name + "/" + asset.name;
        using (var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(10)))
        using (var response = await client.GetAsync(url, HttpCompletionOption.ResponseHeadersRead, timeout.Token))
        {
            GitHubNetwork.CheckStatus(response, "GitHub kurulum dosyası");
            var length = response.Content.Headers.ContentLength;
            if (length.HasValue && length.Value != asset.size)
                throw new IOException("Güncelleme dosyası beklenen boyutta değil.");

            using (var input = await response.Content.ReadAsStreamAsync())
            using (var output = new FileStream(target, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            using (var sha = SHA256.Create())
            {
                var buffer = new byte[65536];
                long written = 0;
                int count;
                while ((count = await input.ReadAsync(buffer, 0, buffer.Length, timeout.Token)) != 0)
                {
                    written += count;
                    if (written > asset.size) throw new IOException("Güncelleme dosyası beklenenden büyük.");
                    sha.TransformBlock(buffer, 0, count, buffer, 0);
                    await output.WriteAsync(buffer, 0, count, timeout.Token);
                }
                sha.TransformFinalBlock(new byte[0], 0, 0);
                var digest = BitConverter.ToString(sha.Hash).Replace("-", "");
                if (written != asset.size || !digest.Equals(asset.digest.Substring(7), StringComparison.OrdinalIgnoreCase))
                    throw new IOException("Güncelleme dosyasının SHA-256 doğrulaması başarısız.");
            }
        }
    }
}
