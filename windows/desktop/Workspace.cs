using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Windows.Forms;
using Microsoft.Win32;

internal sealed partial class ServerWindow
{
    private static readonly string ManagedSite = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Rust Web Server Advanced", "site");
    private const string RegistryPath = @"Software\Rust Web Server Advanced";
    private readonly Queue<string> history = new Queue<string>();
    private MenuStrip actions;

    private void AddWorkspaceMenu()
    {
        actions = new MenuStrip { BackColor = Canvas };
        var siteMenu = new ToolStripMenuItem("Site");
        siteMenu.DropDownItems.Add("Kalıcı site klasörünü seç…", null, delegate { SelectPermanentSite(); });
        siteMenu.DropDownItems.Add("Site ZIP’i aktar…", null, delegate { ImportSite(true); });
        siteMenu.DropDownItems.Add("GitHub’dan siteyi çek…", null, delegate { PullGitHubSite(); });
        AddGameSyncMenu(siteMenu);
        siteMenu.DropDownItems.Add("ZIP yedeği al…", null, delegate { BackupSite(); });
        siteMenu.DropDownItems.Add("ZIP yedeğini geri yükle…", null, delegate { ImportSite(false); });
        siteMenu.DropDownItems.Add("FTP’den site al…", null, delegate { OpenFtpSite(); });
        siteMenu.DropDownItems.Add("Google botu ziyaretleri…", null, delegate { ShowGoogleVisits(); });
        actions.Items.Add(siteMenu);
        actions.Items.Add("Tanılama", null, delegate { ShowDiagnostics(); });
        actions.Items.Add("İzleme", null, delegate { ShowMonitor(); });
        actions.Items.Add("Veritabanı", null, delegate { ShowDatabases(); });
        actions.Items.Add("Siteler", null, delegate { ShowSites(); });
        actions.Items.Add("Yedekleme", null, delegate { ShowBackup(); });
        actions.Items.Add("Bağlantıyı test et", null, async delegate {
            try
            {
                using (var result = await http.GetAsync(Url + "_android_server_check"))
                    Record("PHP bağlantı testi: HTTP " + (int)result.StatusCode);
            }
            catch (Exception error) { Record("PHP bağlantı testi: " + error.GetType().Name); }
            ShowDiagnostics();
        });
        MainMenuStrip = actions;
        Controls.Add(actions);
        actions.BringToFront();
        using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
        {
            if (key == null) return;
            site.Text = key.GetValue("Site", "") as string ?? "";
            var savedPort = key.GetValue("Port", DefaultPort);
            if (savedPort is int && (int)savedPort >= port.Minimum && (int)savedPort <= port.Maximum)
                port.Value = (int)savedPort;
        }
    }

    private void SaveSettings()
    {
        if (applyingPortableSettings) return;
        try
        {
            using (var key = Registry.CurrentUser.CreateSubKey(RegistryPath))
            {
                key.SetValue("Site", site.Text);
                key.SetValue("Port", (int)port.Value);
                if (useLan != null) key.SetValue("Lan", useLan.Checked ? 1 : 0);
                if (useTray != null) key.SetValue("Tray", useTray.Checked ? 1 : 0);
            }
        }
        catch (Exception error) { Record("Ayarlar kaydedilemedi: " + error.GetType().Name); }
    }

    private bool RequireStopped()
    {
        if (server == null && !changing && !restartPending) return true;
        ShowError("Önce sunucuyu durdurun.");
        return false;
    }

    private void SelectPermanentSite()
    {
        if (!RequireStopped()) return;
        using (var dialog = new FolderBrowserDialog { Description = "Web sitesinin kalıcı klasörünü seçin.",
            SelectedPath = Directory.Exists(site.Text) ? site.Text : "", ShowNewFolderButton = true })
        {
            if (dialog.ShowDialog(this) != DialogResult.OK) return;
            var selected = new DirectoryInfo(dialog.SelectedPath);
            if (selected.Parent == null) { ShowError("Sürücü kökü yerine bir site klasörü seçin."); return; }
            site.Text = selected.FullName;
            SaveSettings();
            UpdateControls();
        }
    }

    private async void ImportSite(bool preserve)
    {
        if (!RequireStopped()) return;
        using (var dialog = new OpenFileDialog { Filter = "ZIP dosyası (*.zip)|*.zip", CheckFileExists = true })
        {
            if (dialog.ShowDialog(this) != DialogResult.OK) return;
            var previous = site.Text.Trim();
            if (Directory.Exists(previous) && MessageBox.Show(this,
                preserve ? "Yönetilen site güncellenecek. Mevcut kayıtlar korunur." :
                "Yönetilen site yedekten geri yüklenecek. Mevcut site içeriği değiştirilecek.",
                "Site aktarımı", MessageBoxButtons.OKCancel, MessageBoxIcon.Question) != DialogResult.OK) return;
            var archive = dialog.FileName;
            changing = true;
            UpdateControls();
            try
            {
                await System.Threading.Tasks.Task.Run(() => SiteArchive.Import(archive, Directory.Exists(previous) ? previous : ManagedSite, preserve ? previous : null));
                site.Text = Directory.Exists(previous) ? previous : ManagedSite;
                SaveSettings();
                using (var key = Registry.CurrentUser.CreateSubKey(RegistryPath))
                    key.DeleteValue("GitHubSiteCommit", false);
                Record("Site ZIP’i aktarıldı");
            }
            catch (Exception error) { ShowError(error.Message); }
            finally { changing = false; UpdateControls(); }
        }
    }

    private async void BackupSite()
    {
        if (!RequireStopped()) return;
        var folder = site.Text.Trim();
        if (!Directory.Exists(folder)) { ShowError("Önce site klasörünü seçin."); return; }
        using (var dialog = new SaveFileDialog { Filter = "ZIP dosyası (*.zip)|*.zip", FileName = "site-backup.zip" })
        {
            if (dialog.ShowDialog(this) != DialogResult.OK) return;
            var archive = dialog.FileName;
            changing = true;
            UpdateControls();
            try
            {
                await System.Threading.Tasks.Task.Run(() => SiteArchive.Backup(folder, archive));
                Record("Site ZIP yedeği oluşturuldu");
            }
            catch (Exception error) { ShowError(error.Message); }
            finally { changing = false; UpdateControls(); }
        }
    }

    private void Record(string text)
    {
        lock (history)
        {
            if (history.Count >= 150) history.Dequeue();
            history.Enqueue(DateTime.Now.ToString("HH:mm:ss") + "  " + text);
        }
    }

    private void ShowDiagnostics()
    {
        string[] lines;
        lock (history) lines = history.ToArray();
        using (var report = new Form { Text = "Tanılama", Width = 670, Height = 415,
            StartPosition = FormStartPosition.CenterParent, ShowInTaskbar = false, MinimizeBox = false })
        {
            var body = new TextBox { Multiline = true, ReadOnly = true, Dock = DockStyle.Fill, ScrollBars = ScrollBars.Both,
                Text = status.Text + " • " + Url + Environment.NewLine + string.Join(Environment.NewLine, lines) };
            var copy = new Button { Dock = DockStyle.Bottom, Height = 38, Text = "Kopyala" };
            copy.Click += delegate { Clipboard.SetText(body.Text); };
            report.Controls.Add(body);
            report.Controls.Add(copy);
            report.ShowDialog(this);
        }
    }
}

internal static class SiteArchive
{
    private static readonly string[] Records = { "data", "disiplin/data", "chat/msgs.json" };

    internal static void Import(string archive, string destination, string previous)
    {
        var parent = Path.GetDirectoryName(destination);
        Directory.CreateDirectory(parent);
        var stage = Path.Combine(parent, Guid.NewGuid().ToString("N"));
        var rollback = destination + ".previous";
        if (!Directory.Exists(destination) && Directory.Exists(rollback)) Directory.Move(rollback, destination);
        Directory.CreateDirectory(stage);
        try
        {
            using (var zip = ZipFile.OpenRead(archive))
            {
                long size = 0;
                long extracted = 0;
                var buffer = new byte[65536];
                if (zip.Entries.Count > 30000) throw new IOException("ZIP içinde çok fazla dosya var.");
                foreach (var entry in zip.Entries)
                {
                    size = checked(size + entry.Length);
                    if (size > 2L * 1024 * 1024 * 1024) throw new IOException("Açılmış ZIP 2 GB sınırını aşıyor.");
                    var name = entry.FullName.Replace('\\', '/');
                    var parts = name.TrimEnd('/').Split('/');
                    if (parts.Any(p => p.Length == 0 || p == "." || p == ".." || p.EndsWith(".") || p.EndsWith(" ")
                            || p.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0 || IsDeviceName(p)))
                        throw new IOException("ZIP içinde geçersiz dosya yolu var.");
                    var target = parts.Aggregate(stage, (path, part) => Path.Combine(path, part));
                    if (name.EndsWith("/")) Directory.CreateDirectory(target);
                    else
                    {
                        Directory.CreateDirectory(Path.GetDirectoryName(target));
                        using (var input = entry.Open())
                        using (var output = new FileStream(target, FileMode.CreateNew, FileAccess.Write))
                        {
                            int count;
                            while ((count = input.Read(buffer, 0, buffer.Length)) != 0)
                            {
                                extracted = checked(extracted + count);
                                if (extracted > 2L * 1024 * 1024 * 1024)
                                    throw new IOException("Açılmış ZIP 2 GB sınırını aşıyor.");
                                output.Write(buffer, 0, count);
                            }
                        }
                    }
                }
            }
            var candidate = stage;
            var contents = Directory.GetFileSystemEntries(stage);
            if (contents.Length == 1 && Directory.Exists(contents[0])) candidate = contents[0];
            if (!File.Exists(Path.Combine(candidate, "index.php")) && !File.Exists(Path.Combine(candidate, "portal.php"))
                    && !File.Exists(Path.Combine(candidate, "index.html")))
                throw new IOException("ZIP kökünde index.php, portal.php veya index.html bulunamadı.");
            if (Directory.Exists(previous))
                foreach (var item in Records)
                    CopyRecord(Path.Combine(previous, item), Path.Combine(candidate, item));
            if (Directory.Exists(rollback)) Directory.Delete(rollback, true);
            if (Directory.Exists(destination)) Directory.Move(destination, rollback);
            try { Directory.Move(candidate, destination); }
            catch
            {
                if (Directory.Exists(rollback)) Directory.Move(rollback, destination);
                throw;
            }
            if (Directory.Exists(rollback)) Directory.Delete(rollback, true);
        }
        finally { if (Directory.Exists(stage)) Directory.Delete(stage, true); }
    }

    private static bool IsDeviceName(string part)
    {
        var stem = part.Split('.')[0].TrimEnd(' ').ToUpperInvariant();
        return stem == "CON" || stem == "PRN" || stem == "AUX" || stem == "NUL" || stem == "CONIN$" || stem == "CONOUT$"
            || ((stem.StartsWith("COM") || stem.StartsWith("LPT")) && stem.Length == 4
                && "0123456789¹²³".IndexOf(stem[3]) >= 0);
    }

    private static void CopyRecord(string source, string destination)
    {
        if (!Directory.Exists(source) && !File.Exists(source)) return;
        if ((File.GetAttributes(source) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("Site kayıtlarında bağlantı veya yönlendirme var.");
        if (Directory.Exists(source))
        {
            Directory.CreateDirectory(destination);
            foreach (var child in Directory.EnumerateFileSystemEntries(source))
                CopyRecord(child, Path.Combine(destination, Path.GetFileName(child)));
        }
        else
        {
            Directory.CreateDirectory(Path.GetDirectoryName(destination));
            File.Copy(source, destination, true);
        }
    }

    internal static void Backup(string folder, string output)
    {
        var root = Path.GetFullPath(folder).TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar;
        if (Path.GetFullPath(output).StartsWith(root, StringComparison.OrdinalIgnoreCase))
            throw new IOException("Yedeği site klasörü dışında kaydedin.");
        var stage = output + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            using (var zip = ZipFile.Open(stage, ZipArchiveMode.Create)) AddFiles(zip, root, root);
            if (File.Exists(output)) File.Replace(stage, output, null);
            else File.Move(stage, output);
        }
        finally { if (File.Exists(stage)) File.Delete(stage); }
    }

    private static void AddFiles(ZipArchive zip, string root, string directory)
    {
        foreach (var path in Directory.EnumerateFileSystemEntries(directory))
        {
            var attrs = File.GetAttributes(path);
            var name = path.Substring(root.Length).Replace('\\', '/');
            if ((attrs & FileAttributes.ReparsePoint) != 0
                || name.Equals("data/sessions", StringComparison.OrdinalIgnoreCase)
                || name.Equals("data/qr_tokens.json", StringComparison.OrdinalIgnoreCase)) continue;
            if ((attrs & FileAttributes.Directory) != 0) AddFiles(zip, root, path);
            else zip.CreateEntryFromFile(path, name);
        }
    }
}
