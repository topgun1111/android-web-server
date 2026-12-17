using System.Collections.Generic;
using System;
using System.Drawing;
using System.IO;
using System.Net;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;
using Microsoft.Win32;

internal sealed partial class ServerWindow
{
    private async void PullGitHubSite()
    {
        if (!RequireStopped()) return;
        string repository, branch, token;
        bool changes, sync;
        using (var dialog = new Form { Text = "GitHub’dan siteyi çek", ClientSize = new Size(510, 280),
            StartPosition = FormStartPosition.CenterParent, FormBorderStyle = FormBorderStyle.FixedDialog,
            MaximizeBox = false, MinimizeBox = false, ShowInTaskbar = false })
        {
            var source = new TextBox { Left = 18, Top = 43, Width = 470, AccessibleName = "GitHub deposu" };
            var reference = new TextBox { Left = 18, Top = 99, Width = 470, AccessibleName = "Dal veya etiket" };
            var secret = new TextBox { Left = 18, Top = 155, Width = 470, AccessibleName = "GitHub token", UseSystemPasswordChar = true };
            var pull = new Button { Left = 368, Top = 231, Width = 120, Height = 32,
                Text = "Siteyi çek", DialogResult = DialogResult.OK };
            var syncButton = new Button { Left = 18, Top = 231, Width = 155, Height = 32,
                Text = "Karşıdan eşitle", DialogResult = DialogResult.Yes };
            using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
            {
                if (key != null)
                {
                    source.Text = key.GetValue("GitHubRepository", "") as string ?? "";
                    reference.Text = key.GetValue("GitHubRef", "") as string ?? "";
                }
            }
            var method = new ComboBox { Left = 18, Top = 196, Width = 300, DropDownStyle = ComboBoxStyle.DropDownList };
            method.Items.AddRange(new object[] { "Tüm siteyi çek", "Son değişiklikleri çek" });
            method.SelectedIndex = 0;
            dialog.Controls.AddRange(new Control[] {
                MakeLabel("GitHub deposu (kullanıcı/depo)",18,18,465,22,10,Ink,true), source,
                MakeLabel("Dal veya etiket (boşsa varsayılan dal)",18,74,465,22,10,Ink,true), reference,
                MakeLabel("Özel depo için okuma tokeni (kaydedilmez)",18,130,465,22,10,Ink,true), secret,
                method, syncButton, pull
            });
            dialog.AcceptButton = pull;
            var decision = dialog.ShowDialog(this);
            if (decision != DialogResult.OK && decision != DialogResult.Yes) return;
            sync = decision == DialogResult.Yes;
            try { repository = GitHubSite.Repository(source.Text); }
            catch (ArgumentException error) { ShowError(error.Message); return; }
            changes = sync || method.SelectedIndex == 1;
            branch = reference.Text.Trim();
            token = secret.Text.Trim();
            if (token.Length != 0 && !Regex.IsMatch(token, @"\A[A-Za-z0-9_]+\z"))
            {
                ShowError("Geçerli bir GitHub tokeni girin.");
                return;
            }
        }

        var previous = site.Text.Trim();
        if (!Directory.Exists(previous)) previous = ManagedSite;
        if (new DirectoryInfo(previous).Parent == null) { ShowError("Sürücü kökü yerine bir site klasörü seçin."); return; }
        if (!changes && Directory.Exists(previous) &&
            MessageBox.Show(this, "Seçilen klasördeki site dosyaları değiştirilecek. Yerel kayıtlar korunur.",
                "GitHub", MessageBoxButtons.OKCancel, MessageBoxIcon.Question) != DialogResult.OK) return;
        var archive = Path.Combine(Path.GetTempPath(), "rust-advanced-site-" + Guid.NewGuid().ToString("N") + ".zip");
        changing = true;
        UpdateControls();
        status.Text = "Site GitHub’dan çekiliyor…";
        try
        {
            string last = "";
            using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
            {
                if (key != null && Equals(key.GetValue("GitHubRepository"), repository) &&
                    Equals(key.GetValue("GitHubRef"), branch) &&
                    Equals(key.GetValue("GitHubSiteDirectory"), previous))
                    last = key.GetValue("GitHubSiteCommit", "") as string ?? "";
            }
            var input = new Dictionary<string, object> {
                { "scan", changes }, { "sync", sync }, { "mode", changes ? "github-changes" : "github-head" }, { "repository", repository },
                { "ref", branch }, { "token", token }, { "previous", last }, { "target", previous },
                { "work", Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Rust Web Server Advanced", "github-work") }
            };
            var reply = await Task.Run(() => FtpSiteWindow.ExecuteTransfer(Package, input,
                message => BeginInvoke((Action)(() => { if (changing) status.Text = message; }))));
            if (changes)
            {
                bool pending = Convert.ToInt32(reply["changed"]) > 0;
                bool approved = FtpSiteWindow.ShowReview(this, "GitHub karşılaştırması", (string)reply["summary"], pending);
                if (pending && !approved) return;
                if (pending)
                {
                    input["scan"] = false;
                    input["review"] = reply["review"];
                    reply = await Task.Run(() => FtpSiteWindow.ExecuteTransfer(Package, input,
                        message => BeginInvoke((Action)(() => { if (changing) status.Text = message; }))));
                }
            }
            string revision = (string)reply["sha"];
            if (!changes)
            {
                await GitHubSite.Download(repository, revision, token, archive);
                await Task.Run(() => SiteArchive.Import(archive, previous, previous));
            }
            site.Text = previous;
            SaveSettings();
            if (!sync) using (var key = Registry.CurrentUser.CreateSubKey(RegistryPath))
            {
                key.SetValue("GitHubRepository", repository);
                key.SetValue("GitHubRef", branch);
                key.SetValue("GitHubSiteCommit", revision);
                key.SetValue("GitHubSiteDirectory", previous);
            }
            Record("GitHub sitesi güncellendi: " + repository);
            if (!changes || Convert.ToInt32(reply["changed"]) > 0)
                MessageBox.Show(this, changes ? "Uygulanan dosya değişikliği: " + reply["changed"]
                    + (reply.ContainsKey("totals") ? Environment.NewLine + Environment.NewLine + reply["totals"] : "")
                    : "Site güncellendi. Sunucuyu başlatabilirsiniz.", "GitHub");
        }
        catch (Exception error)
        {
            string message = GitHubNetwork.Failure(error, "GitHub site aktarımı");
            Record(message);
            ShowError(message);
        }
        finally
        {
            try { File.Delete(archive); }
            catch (IOException) { Record("Geçici GitHub arşivi silinemedi"); }
            catch (UnauthorizedAccessException) { Record("Geçici GitHub arşivi silinemedi"); }
            changing = false;
            UpdateControls();
        }
    }
}

internal static class GitHubSite
{
    private const long MaxArchive = 2L * 1024 * 1024 * 1024;

    internal static string Repository(string value)
    {
        var name = Regex.Replace(value.Trim(), @"\Ahttps://github\.com/", "", RegexOptions.IgnoreCase)
            .TrimEnd('/');
        if (name.EndsWith(".git", StringComparison.Ordinal)) name = name.Substring(0, name.Length - 4);
        if (!Regex.IsMatch(name, @"\A[A-Za-z0-9-]+/[A-Za-z0-9_.-]+\z") ||
                name.EndsWith("/.", StringComparison.Ordinal) || name.EndsWith("/..", StringComparison.Ordinal))
            throw new ArgumentException("Depoyu kullanıcı/depo biçiminde girin.");
        return name;
    }

    internal static async Task Download(string repository, string branch, string token, string file)
    {
        var endpoint = "https://api.github.com/repos/" + repository + "/zipball";
        if (branch.Length != 0) endpoint += "/" + Uri.EscapeDataString(branch);
        using (var timeout = new CancellationTokenSource(TimeSpan.FromMinutes(20)))
        using (var client = GitHubNetwork.Create(false, TimeSpan.FromSeconds(45)))
        {
            Uri archive;
            using (var request = new HttpRequestMessage(HttpMethod.Get, endpoint))
            {
                request.Headers.Accept.ParseAdd("application/vnd.github+json");
                if (token.Length != 0) request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
                using (var response = await SendArchiveRequest(client, request, "GitHub depo bağlantısı", timeout.Token))
                {
                    if (response.StatusCode != HttpStatusCode.Found)
                        throw new IOException("GitHub depo arşivini vermedi (HTTP " + (int)response.StatusCode + "). Depoyu, dalı ve erişim iznini kontrol edin.");
                    archive = response.Headers.Location;
                }
            }
            if (archive == null || !archive.IsAbsoluteUri || archive.Scheme != "https" ||
                !archive.Host.Equals("codeload.github.com", StringComparison.OrdinalIgnoreCase) ||
                archive.UserInfo.Length != 0 || archive.Port != 443)
                throw new IOException("GitHub arşiv adresi doğrulanamadı.");
            using (var request = new HttpRequestMessage(HttpMethod.Get, archive))
            using (var response = await SendArchiveRequest(client, request, "GitHub ZIP indirme", timeout.Token))
            {
                GitHubNetwork.CheckStatus(response, "GitHub ZIP indirme");
                if (response.Content.Headers.ContentLength > MaxArchive)
                    throw new IOException("GitHub ZIP dosyası 2 GB sınırını aşıyor.");
                using (var input = await response.Content.ReadAsStreamAsync())
                using (var output = new FileStream(file, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                {
                    var buffer = new byte[65536];
                    long total = 0;
                    int count;
                    while ((count = await input.ReadAsync(buffer, 0, buffer.Length, timeout.Token)) != 0)
                    {
                        total += count;
                        if (total > MaxArchive) throw new IOException("GitHub ZIP dosyası 2 GB sınırını aşıyor.");
                        await output.WriteAsync(buffer, 0, count, timeout.Token);
                    }
                }
            }
        }
    }
    private static async Task<HttpResponseMessage> SendArchiveRequest(HttpClient client,
        HttpRequestMessage request, string stage, CancellationToken token)
    {
        try { return await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, token); }
        catch (HttpRequestException error) { throw new IOException(GitHubNetwork.Failure(error, stage)); }
        catch (TaskCanceledException error) { throw new IOException(GitHubNetwork.Failure(error, stage)); }
    }
}
