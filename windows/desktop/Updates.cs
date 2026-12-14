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
    private const long MaximumInstallerSize = 250L * 1024 * 1024;
    private bool checkingUpdates;

    private sealed class Release
    {
        public string tag_name { get; set; }
        public bool draft { get; set; }
        public bool prerelease { get; set; }
        public List<Asset> assets { get; set; }
    }

    private sealed class Asset
    {
        public string name { get; set; }
        public string digest { get; set; }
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
            using (var client = new HttpClient(new HttpClientHandler { AllowAutoRedirect = true })
                { Timeout = TimeSpan.FromMinutes(2) })
            {
                client.DefaultRequestHeaders.UserAgent.ParseAdd("Rust-Web-Server-Windows");
                var body = await client.GetStringAsync(ReleaseEndpoint);
                var releases = new JavaScriptSerializer().Deserialize<List<Release>>(body);
                var current = Assembly.GetExecutingAssembly().GetName().Version;
                var candidate = releases.Where(r => !r.draft && !r.prerelease
                        && r.tag_name != null && Regex.IsMatch(r.tag_name, @"\Arust-v[0-9]+\.[0-9]+\.[0-9]+\z")
                        && r.assets != null && r.assets.Any(a => a.name == SetupFilename))
                    .OrderByDescending(r => new Version(r.tag_name.Substring(6) + ".0"))
                    .FirstOrDefault(r => new Version(r.tag_name.Substring(6) + ".0") > current);
                if (candidate == null)
                {
                    MessageBox.Show(this, "Daha yeni bir sürüm bulunamadı.", "Rust Web Server");
                    return;
                }
                var asset = candidate.assets.Single(a => a.name == SetupFilename);
                if (asset.size < 1 || asset.size > MaximumInstallerSize || asset.digest == null
                        || !Regex.IsMatch(asset.digest, @"\Asha256:[0-9a-fA-F]{64}\z"))
                    throw new IOException("Yayın dosyasının boyutu veya SHA-256 bilgisi geçersiz.");
                var answer = MessageBox.Show(this, "Yeni sürüm: " + candidate.tag_name.Substring(6)
                    + ". Kurulum dosyası indirilecek ve sunucu güvenli biçimde durdurulacak.",
                    "Windows güncellemesi", MessageBoxButtons.OKCancel);
                if (answer != DialogResult.OK) return;

                var download = "https://github.com/topgun1111/android-web-server/releases/download/"
                    + candidate.tag_name + "/" + SetupFilename;
                var directory = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "Rust Web Server", "updates", candidate.tag_name, Guid.NewGuid().ToString("N"));
                Directory.CreateDirectory(directory);
                var target = Path.Combine(directory, SetupFilename);
                bool launched = false;
                try
                {
                    await DownloadInstaller(client, download, asset, target);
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
        catch (Exception error) { ShowError(error.Message); }
        finally { checkingUpdates = false; }
    }

    private static async Task DownloadInstaller(HttpClient client, string url, Asset asset, string target)
    {
        using (var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(2)))
        using (var response = await client.GetAsync(url, HttpCompletionOption.ResponseHeadersRead, timeout.Token))
        {
            response.EnsureSuccessStatusCode();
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
