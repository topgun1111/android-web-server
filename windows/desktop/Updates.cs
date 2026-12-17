using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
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
    private const string ReleasePrefix = "rust-advanced-v";
    private const string ReleaseEndpoint = "https://api.github.com/repos/topgun1111/android-web-server/releases?per_page=100";
    private const string SetupFilename = "rust-web-server-advanced-windows-x64-setup.exe";
    private const string PartialFilename = "rust-web-server-advanced-windows-x64-partial-update.exe";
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

    private sealed class UpdateInfoWindow : Form
    {
        private readonly Label installed = new Label { AutoSize = true };
        private readonly Label latest = new Label { AutoSize = true };
        private readonly Label details = new Label { AutoSize = true, MaximumSize = new Size(490, 0) };
        private readonly Label stage = new Label { AutoSize = true, MaximumSize = new Size(490, 0) };
        private readonly Label transfer = new Label { AutoSize = true };
        private readonly ProgressBar progress = new ProgressBar { Dock = DockStyle.Fill, Maximum = 100 };
        private readonly Button close = new Button { Text = "Kapat", AutoSize = true, Anchor = AnchorStyles.Right };
        private bool busy = true;

        internal UpdateInfoWindow(Version current)
        {
            Text = "Rust Web Server Advanced — Güncelleme";
            StartPosition = FormStartPosition.CenterParent;
            AutoScaleMode = AutoScaleMode.Font;
            ClientSize = new Size(540, 310);
            MinimumSize = new Size(520, 300);
            ShowInTaskbar = false;
            MinimizeBox = false;
            MaximizeBox = false;
            installed.Text = "Yüklü sürüm: " + current.ToString(3);
            latest.Text = "Son sürüm: kontrol ediliyor…";
            var layout = new TableLayoutPanel { Dock = DockStyle.Fill, Padding = new Padding(20),
                ColumnCount = 1, RowCount = 8 };
            layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
            for (int i = 0; i < 4; i++) layout.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            layout.RowStyles.Add(new RowStyle(SizeType.Absolute, 24));
            layout.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            layout.RowStyles.Add(new RowStyle(SizeType.Percent, 100));
            layout.RowStyles.Add(new RowStyle(SizeType.AutoSize));
            layout.Controls.Add(installed, 0, 0);
            layout.Controls.Add(latest, 0, 1);
            layout.Controls.Add(details, 0, 2);
            layout.Controls.Add(stage, 0, 3);
            layout.Controls.Add(progress, 0, 4);
            layout.Controls.Add(transfer, 0, 5);
            layout.Controls.Add(close, 0, 7);
            foreach (Control control in layout.Controls) control.Margin = new Padding(0, 4, 0, 4);
            Controls.Add(layout);
            close.Enabled = false;
            close.Click += delegate { Close(); };
            FormClosing += delegate(object sender, FormClosingEventArgs args) { if (busy) args.Cancel = true; };
        }

        internal void SetLatest(string version) { latest.Text = "Son sürüm: " + version; }
        internal void SetDetails(string value) { details.Text = value; }

        internal void Stage(string value, bool indeterminate)
        {
            stage.Text = value;
            transfer.Text = "";
            progress.Style = indeterminate ? ProgressBarStyle.Marquee : ProgressBarStyle.Continuous;
            progress.Value = 0;
        }

        internal void Bytes(long bytes, long expected)
        {
            if (expected <= 0) return;
            progress.Style = ProgressBarStyle.Continuous;
            int percent = (int)Math.Min(100, 100L * bytes / expected);
            progress.Value = percent;
            transfer.Text = FormatBytes(bytes) + " / " + FormatBytes(expected) + "  •  %" + percent;
        }

        internal void Finish(string value, bool complete)
        {
            Stage(value, false);
            if (complete) progress.Value = 100;
            busy = false;
            close.Enabled = true;
        }
    }

    private Task CheckUpdates()
    {
        if (checkingUpdates || changing) return Task.FromResult(0);
        checkingUpdates = true;
        bool launched = false;
        try
        {
            var current = Assembly.GetExecutingAssembly().GetName().Version;
            using (var window = new UpdateInfoWindow(current))
            {
                window.Shown += async delegate
                {
                    launched = await PerformUpdate(window, current);
                    if (launched) window.Close();
                };
                window.ShowDialog(this);
            }
        }
        finally { checkingUpdates = false; }
        if (launched) { exiting = true; Close(); }
        return Task.FromResult(0);
    }

    private static string FormatBytes(long bytes)
    {
        return bytes.ToString("N0") + " B (" + (bytes / 1048576.0).ToString("F1") + " MiB)";
    }

    private static string PlanDetails(Asset full, Asset partial, long manifestBytes)
    {
        if (partial == null) return "İndirme türü: Tam güncelleme\nTam kurulum: " + FormatBytes(full.size)
            + "\nTahmini indirme: " + FormatBytes(full.size) + " • Tasarruf: %0";
        long total = partial.size + manifestBytes;
        return "İndirme türü: Kısmi güncelleme\nTam kurulum: " + FormatBytes(full.size)
            + "\nKısmi kurulum: " + FormatBytes(partial.size)
            + "\nUyumluluk bilgisi: " + FormatBytes(manifestBytes)
            + "\nTahmini toplam: " + FormatBytes(total) + " • Tasarruf: %"
            + (100.0 * (full.size - total) / full.size).ToString("F1");
    }

    private async Task<bool> PerformUpdate(UpdateInfoWindow window, Version current)
    {
        try
        {
            window.Stage("GitHub sürümleri kontrol ediliyor…", true);
            using (var client = GitHubNetwork.Create(true, TimeSpan.FromMinutes(2)))
            {
                var candidate = await FindLatestRelease(client);
                if (candidate == null)
                {
                    window.SetLatest("yayımlanmış Windows sürümü bulunamadı");
                    window.Finish("Güncelleme kontrolü tamamlandı.", false);
                    return false;
                }
                string version = candidate.tag_name.Substring(ReleasePrefix.Length);
                window.SetLatest(version);
                if (new Version(version + ".0") <= current)
                {
                    window.Finish("Daha yeni bir sürüm bulunamadı.", true);
                    return false;
                }

                window.Stage("Yeni sürüm bulundu. Kısmi güncelleme uygunluğu kontrol ediliyor…", true);
                var partial = await FindPartialInstaller(client, candidate, Package,
                    message => window.Stage(message, true), window.Bytes);
                var full = InstallerAsset(candidate);
                var selected = partial ?? full;
                long manifestBytes = partial == null ? 0 : candidate.assets.Single(a => a.name == PartialManifestFilename).size;
                window.SetDetails(PlanDetails(full, partial, manifestBytes)
                    + (partial == null ? "\nUygun kısmi güncelleme bulunamadı." : ""));
                window.Stage("Yeni sürüm hazır. İndirme onayı bekleniyor.", false);
                var answer = MessageBox.Show(window, "Güncelleme indirilsin mi? İndirme doğrulandıktan sonra sunucu güvenli biçimde durdurulacak.",
                    "Windows güncellemesi", MessageBoxButtons.OKCancel);
                if (answer != DialogResult.OK) { window.Finish("Güncelleme iptal edildi.", false); return false; }

                var directory = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "Rust Web Server Advanced", "updates", candidate.tag_name, Guid.NewGuid().ToString("N"));
                Directory.CreateDirectory(directory);
                var target = Path.Combine(directory, selected.name);
                bool launched = false;
                try
                {
                    bool fallback = false;
                    try
                    {
                        window.Stage(partial == null ? "Tam kurulum indiriliyor…" : "Kısmi kurulum indiriliyor…", false);
                        await DownloadAsset(client, candidate, selected, target, MaximumInstallerSize, window.Bytes,
                            () => window.Stage("İndirilen kurulumun SHA-256 doğrulaması yapılıyor…", true));
                    }
                    catch (Exception error)
                    {
                        if (partial == null) throw;
                        Record("Kısmi güncelleme başarısız: " + error.Message);
                        fallback = true;
                    }
                    if (fallback)
                    {
                        window.SetDetails(PlanDetails(full, null, 0));
                        window.Stage("Kısmi indirme başarısız. Tam kurulum onayı bekleniyor.", false);
                        if (MessageBox.Show(window, "Kısmi güncelleme indirilemedi veya doğrulanamadı. Tam kurulumu ("
                            + FormatBytes(full.size) + ") indirmek ister misiniz?",
                            "Windows güncellemesi", MessageBoxButtons.OKCancel) != DialogResult.OK)
                        { window.Finish("Güncelleme iptal edildi.", false); return false; }
                        if (File.Exists(target)) File.Delete(target);
                        target = Path.Combine(directory, SetupFilename);
                        window.Stage("Tam kurulum indiriliyor…", false);
                        await DownloadAsset(client, candidate, full, target, MaximumInstallerSize, window.Bytes,
                            () => window.Stage("İndirilen kurulumun SHA-256 doğrulaması yapılıyor…", true));
                    }
                    window.Stage("Kurulum doğrulandı. Sunucu güvenli biçimde durduruluyor…", true);
                    if (server != null) await StopServer();
                    if (server != null) throw new IOException("Sunucu kapanmadı. Güncelleme başlatılmadı.");
                    window.Stage("Doğrulanmış kurulum başlatılıyor…", true);
                    // Updating a portable or custom installation targets the running Advanced directory.
                    Process.Start(new ProcessStartInfo(target, "/DIR=" + Quote(Package.TrimEnd(Path.DirectorySeparatorChar)))
                        { UseShellExecute = true });
                    launched = true;
                    window.Finish("Kurulum başlatıldı.", true);
                    return true;
                }
                finally { if (!launched) Directory.Delete(directory, true); }
            }
        }
        catch (Exception error)
        {
            string message = GitHubNetwork.Failure(error, "GitHub güncelleme bağlantısı");
            Record(message);
            window.Finish("Güncelleme başarısız: " + message, false);
            return false;
        }
    }

    internal static async Task<Release> FindUpdate(HttpClient client, Version current)
    {
        var latest = await FindLatestRelease(client);
        return latest != null && new Version(latest.tag_name.Substring(ReleasePrefix.Length) + ".0") > current ? latest : null;
    }

    private static async Task<Release> FindLatestRelease(HttpClient client)
    {
        // Stable releases share this repository and must not push Advanced out of view.
        var releases = new List<Release>();
        for (int page = 1; page <= 20; page++)
        {
            using (var response = await client.GetAsync(ReleaseEndpoint + "&page=" + page))
            {
                GitHubNetwork.CheckStatus(response, "GitHub sürüm listesi");
                var body = await response.Content.ReadAsStringAsync();
                var batch = new JavaScriptSerializer { MaxJsonLength = 16 * 1024 * 1024 }.Deserialize<List<Release>>(body);
                if (batch == null) throw new IOException("GitHub sürüm listesi geçersiz.");
                releases.AddRange(batch);
                if (batch.Count < 100) break;
            }
        }
        return SelectLatestRelease(releases);
    }

    private static bool TryAdvancedVersion(string tag, out Version version)
    {
        version = null;
        return tag != null && Regex.IsMatch(tag, @"\Arust-advanced-v[0-9]+\.[0-9]+\.[0-9]+\z")
            && Version.TryParse(tag.Substring(ReleasePrefix.Length) + ".0", out version);
    }

    internal static Release SelectLatestRelease(IEnumerable<Release> releases)
    {
        if (releases == null) return null;
        Release selected = null;
        Version best = null;
        foreach (var release in releases)
        {
            Version version;
            if (release == null || release.draft || release.prerelease || !TryAdvancedVersion(release.tag_name, out version))
                continue;
            try { InstallerAsset(release); }
            catch (InvalidOperationException) { continue; }
            catch (IOException) { continue; }
            if (best == null || version > best) { best = version; selected = release; }
        }
        return selected;
    }

    internal static Asset InstallerAsset(Release release)
    {
        Version version;
        if (release == null || release.draft || release.prerelease || !TryAdvancedVersion(release.tag_name, out version)
                || release.assets == null)
            throw new IOException("Rust Web Server Advanced sürümü geçersiz.");
        var asset = release.assets.Single(a => a != null && a.name == SetupFilename);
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
                        || !Regex.IsMatch(entry.path, @"\A(?:php/[A-Za-z0-9 _./+()~-]+|cloudflared\.exe)\z")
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

    private static async Task<Asset> FindPartialInstaller(HttpClient client, Release release, string package, Action<string> status, Action<long, long> progress)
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
            var temp = Path.Combine(Path.GetTempPath(), "rust-advanced-runtime-" + Guid.NewGuid().ToString("N") + ".json");
            try
            {
                status("Kısmi güncelleme uyumluluk bilgisi indiriliyor…");
                await DownloadAsset(client, release, manifest, temp, MaximumManifestSize, progress);
                var runtime = new JavaScriptSerializer { MaxJsonLength = (int)MaximumManifestSize }
                    .Deserialize<RuntimeManifest>(File.ReadAllText(temp));
                status("Yüklü PHP ve Cloudflare dosyaları doğrulanıyor…");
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

    private static async Task DownloadAsset(HttpClient client, Release release, Asset asset, string target, long limit,
        Action<long, long> progress = null, Action verifying = null)
    {
        Version version;
        if (release == null || !TryAdvancedVersion(release.tag_name, out version)
                || release.draft || release.prerelease || asset == null
                || (asset.name != SetupFilename && asset.name != PartialFilename && asset.name != PartialManifestFilename))
            throw new IOException("Rust Web Server Advanced güncelleme dosyası geçersiz.");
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
                var lastUpdate = Stopwatch.StartNew();
                if (progress != null) progress(0, asset.size);
                while ((count = await input.ReadAsync(buffer, 0, buffer.Length, timeout.Token)) != 0)
                {
                    written += count;
                    if (written > asset.size) throw new IOException("Güncelleme dosyası beklenenden büyük.");
                    sha.TransformBlock(buffer, 0, count, buffer, 0);
                    await output.WriteAsync(buffer, 0, count, timeout.Token);
                    if (progress != null && (written == asset.size || lastUpdate.ElapsedMilliseconds >= 100))
                    {
                        progress(written, asset.size);
                        lastUpdate.Restart();
                    }
                }
                if (verifying != null) verifying();
                sha.TransformFinalBlock(new byte[0], 0, 0);
                var digest = BitConverter.ToString(sha.Hash).Replace("-", "");
                if (written != asset.size || !digest.Equals(asset.digest.Substring(7), StringComparison.OrdinalIgnoreCase))
                    throw new IOException("Güncelleme dosyasının SHA-256 doğrulaması başarısız.");
            }
        }
    }
}
