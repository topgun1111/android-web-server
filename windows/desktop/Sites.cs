using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Net;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows.Forms;

// P5.3/P5.4 Siteler penceresi: birden çok web sitesini aynı anda yayınlar.
// Liste/ekleme/silme işini çalıştırıcının test edilmiş `--sites` komutu yapar; her ek site kendi sürecinde çalışır
// (ExtraSites.cs). Ana site (id `main`) eskisi gibi Hosting/Program.cs ile çalışır; burada yalnız listelenir.
internal sealed partial class ServerWindow
{
    private sealed class SiteInfo
    {
        public string Id, Name, Root, Host;
        public int Port;
        public bool Enabled;
    }

    private ExtraSites extras;
    private static readonly Regex SiteIdPattern = new Regex("^[a-z0-9-]{1,32}$");

    private static string SitesDataRoot
    {
        get
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Rust Web Server Advanced");
        }
    }

    private static string SitesConfigDirectory { get { return Path.Combine(SitesDataRoot, "sites-config"); } }

    // Kurucudan çağrılır: ek site yöneticisi ve uygulama kapanınca hepsini durdurma.
    private void AddSitesHooks()
    {
        extras = new ExtraSites(Record);
        FormClosed += delegate { try { extras.StopAll(); } catch (Exception) { } };
    }

    // Çalıştırıcının --sites komutu; hata varsa mesajıyla IOException. Arayüz iş parçacığında ÇAĞRILMAZ.
    private static string RunSites(params string[] arguments)
    {
        Directory.CreateDirectory(SitesConfigDirectory);
        var start = new ProcessStartInfo(RunnerPath) { UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true,
            StandardOutputEncoding = Encoding.UTF8 };
        var quoted = new StringBuilder("--sites " + Quote(SitesConfigDirectory));
        foreach (var argument in arguments) quoted.Append(' ').Append(Quote(argument));
        start.Arguments = quoted.ToString();
        using (var process = Process.Start(start))
        {
            process.StandardInput.Close();
            var errors = process.StandardError.ReadToEndAsync();
            var output = process.StandardOutput.ReadToEnd();
            process.WaitForExit();
            if (process.ExitCode != 0) throw new IOException(errors.Result.Trim());
            return output;
        }
    }

    private static List<SiteInfo> ParseSites(string text)
    {
        var list = new List<SiteInfo>();
        foreach (var line in text.Split('\n'))
        {
            var c = line.TrimEnd('\r').Split('\t');
            int sitePort;
            if (c.Length < 8 || c[0] != "site" || !int.TryParse(c[5], out sitePort)) continue;
            list.Add(new SiteInfo { Id = c[1], Name = c[2], Root = c[3], Host = c[4], Port = sitePort, Enabled = c[6] == "1" });
        }
        return list;
    }

    // ---- Ek site süreçleri ----

    // Ana sunucu hazır olunca çağrılır. Ek site yoksa hiçbir şey yapmaz (ana site davranışı değişmez).
    private async void StartExtraSitesAsync()
    {
        try { await Task.Run(() => StartAllExtra()); }
        catch (Exception error) { Record("Ek siteler başlatılamadı: " + error.GetType().Name); }
    }

    private void StartAllExtra()
    {
        if (extras == null || !File.Exists(Path.Combine(SitesConfigDirectory, "sites.tsv"))) return;
        foreach (var info in ParseSites(RunSites("list")))
            if (info.Id != "main" && info.Enabled && !extras.IsActive(info.Id)) StartExtra(info);
    }

    // Arka plan iş parçacığında çalışır; hata durum olarak görünür, istisna sızmaz.
    private void StartExtra(SiteInfo info)
    {
        try
        {
            if (!Directory.Exists(info.Root)) { extras.Fail(info.Id, "Site klasörü bulunamadı: " + info.Root); return; }
            try { AvailablePort(info.Port, 1, IPAddress.Loopback); }
            catch (IOException) { extras.Fail(info.Id, "Port " + info.Port + " dolu. Siteyi düzenleyip başka bir port seçin."); return; }
            string state = null, db = null, run = null;
            foreach (var line in RunSites("paths", SitesDataRoot, info.Id).Split('\n'))
            {
                var c = line.TrimEnd('\r').Split('\t');
                if (c.Length < 2) continue;
                if (c[0] == "state") state = c[1]; else if (c[0] == "db") db = c[1]; else if (c[0] == "run") run = c[1];
            }
            if (state == null || db == null || run == null) { extras.Fail(info.Id, "Site klasörleri hazırlanamadı."); return; }
            var sessions = Path.Combine(run, "sessions");
            Directory.CreateDirectory(sessions);
            var runtimeTemp = Path.Combine(SitesDataRoot, "runtime-temp");
            Directory.CreateDirectory(runtimeTemp);
            var php = Path.Combine(Package, "php", "php.exe");
            var router = Path.Combine(Package, "router.php");
            // Yalnız loopback (--lan yok). Ortam değişkenleri yalnızca bu alt sürece verilir.
            var start = new ProcessStartInfo(RunnerPath,
                Quote(php) + " " + Quote(new DirectoryInfo(info.Root).FullName) + " " + Quote(router) + " " + info.Port)
            {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardInput = true, RedirectStandardError = true
            };
            start.EnvironmentVariables["RWS_STATE_DIR"] = state;
            start.EnvironmentVariables["RWS_DB_DIR"] = db;
            start.EnvironmentVariables["RWS_SESSION_DIR"] = sessions;
            if (!string.IsNullOrEmpty(info.Host)) start.EnvironmentVariables["RWS_ALLOWED_HOST"] = info.Host;
            start.EnvironmentVariables["TEMP"] = runtimeTemp;
            start.EnvironmentVariables["TMP"] = runtimeTemp;
            extras.Start(info.Id, start);
        }
        catch (Exception error) { extras.Fail(info.Id, error.Message); }
    }

    // Ana sunucu durunca çağrılır (UI'yi kilitlememek için arka planda).
    private async Task StopExtraSitesAsync()
    {
        try { if (extras != null) await Task.Run(() => extras.StopAll()); }
        catch (Exception error) { Record("Ek siteler durdurulamadı: " + error.GetType().Name); }
    }

    private bool MainRunning { get { return server != null && ready && !changing; } }

    // ---- Pencere ----

    private string SiteStatus(SiteInfo info, out string detail)
    {
        detail = "";
        if (info.Id == "main")
            return MainRunning ? "Çalışıyor" : server != null ? "Başlıyor…" : "Durdu";
        if (!info.Enabled) return "Devre dışı";
        string error;
        var state = extras.Status(info.Id, out error);
        if (state == "ready") return "Çalışıyor";
        if (state == "starting") return "Başlıyor…";
        if (state == "degraded") return "PHP yeniden başlatılıyor…";
        if (state == "error") { detail = error; return "Hata"; }
        return MainRunning ? "Durdu" : "Ana sunucu kapalı";
    }

    private void ShowSites()
    {
        var mainFolder = site.Text.Trim();
        var mainPort = (int)port.Value;
        string firstList;
        try { firstList = RunSites("init", mainFolder, mainPort.ToString()); }
        catch (Exception error)
        {
            if (File.Exists(Path.Combine(SitesConfigDirectory, "sites.tsv"))) 
            {
                try { firstList = RunSites("list"); }
                catch (Exception second) { ShowError("Site listesi okunamadı: " + second.Message); return; }
            }
            else { ShowError("Önce ana pencerede geçerli bir site klasörü seçin. " + error.Message); return; }
        }
        var items = ParseSites(firstList);

        var form = new Form { Text = "Siteler", Width = 780, Height = 460, StartPosition = FormStartPosition.CenterParent,
            ShowInTaskbar = false };
        var list = new ListView { Dock = DockStyle.Fill, View = View.Details, FullRowSelect = true, MultiSelect = false, HideSelection = false };
        list.Columns.Add("Ad", 150);
        list.Columns.Add("Adres", 170);
        list.Columns.Add("Alan adı", 130);
        list.Columns.Add("Durum", 150);
        list.Columns.Add("Açık", 50);
        var detailLabel = new Label { Dock = DockStyle.Bottom, Height = 46, ForeColor = Muted,
            Text = "Her site ayrı bir süreçte çalışır; biri durunca diğerleri etkilenmez. Ek siteler yalnız bu bilgisayardan (127.0.0.1) açılır." };
        var bar = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 42, FlowDirection = FlowDirection.LeftToRight };
        var add = new Button { Text = "Ekle…", Width = 90, Height = 32 };
        var edit = new Button { Text = "Düzenle…", Width = 100, Height = 32 };
        var toggleSite = new Button { Text = "Aç/Kapat", Width = 110, Height = 32 };
        var remove = new Button { Text = "Sil…", Width = 80, Height = 32 };
        var browser = new Button { Text = "Tarayıcıda aç", Width = 120, Height = 32 };
        var close = new Button { Text = "Kapat", Width = 90, Height = 32 };
        bar.Controls.AddRange(new Control[] { add, edit, toggleSite, remove, browser, close });
        form.Controls.Add(list);
        form.Controls.Add(detailLabel);
        form.Controls.Add(bar);
        var timer = new Timer { Interval = 1000 };

        Func<SiteInfo> selected = delegate {
            if (list.SelectedItems.Count == 0) return null;
            var id = list.SelectedItems[0].Tag as string;
            return items.FirstOrDefault(i => i.Id == id);
        };
        Action fill = delegate {
            var keep = selected();
            list.BeginUpdate();
            list.Items.Clear();
            foreach (var info in items)
            {
                string detail;
                var status = SiteStatus(info, out detail);
                var row = new ListViewItem(new[] { info.Name, "http://127.0.0.1:" + info.Port + "/",
                    info.Host, status, info.Enabled ? "Evet" : "Hayır" }) { Tag = info.Id };
                list.Items.Add(row);
                if (keep != null && keep.Id == info.Id) row.Selected = true;
            }
            list.EndUpdate();
        };
        Action describe = delegate {
            var info = selected();
            string detail = "";
            if (info != null) SiteStatus(info, out detail);
            var current = info;
            var buttons = current != null && current.Id != "main";
            edit.Enabled = toggleSite.Enabled = remove.Enabled = buttons;
            browser.Enabled = current != null;
            if (!string.IsNullOrEmpty(detail)) detailLabel.Text = detail;
            else if (current != null && current.Id == "main") detailLabel.Text = "Ana site: klasör ve portu ana pencereden değiştirilir.";
            else if (current != null) detailLabel.Text = "Klasör: " + current.Root;
        };
        Func<Task> reload = async delegate {
            try
            {
                var text = await Task.Run(() => RunSites("list"));
                if (form.IsDisposed) return;
                items = ParseSites(text);
                fill();
                describe();
            }
            catch (Exception error) { if (!form.IsDisposed) MessageBox.Show(form, "Liste okunamadı: " + error.Message, "Siteler", MessageBoxButtons.OK, MessageBoxIcon.Warning); }
        };
        // İşi arka planda çalıştırır; hata olursa mesajı gösterir. true = başarılı.
        Func<Func<string>, Task<bool>> perform = async delegate(Func<string> work) {
            form.Enabled = false;
            try { await Task.Run(work); return true; }
            catch (Exception error)
            {
                MessageBox.Show(form, error.Message, "Siteler", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return false;
            }
            finally { if (!form.IsDisposed) form.Enabled = true; }
        };

        list.SelectedIndexChanged += delegate { describe(); };
        timer.Tick += delegate { fill(); describe(); };
        close.Click += delegate { form.Close(); };
        form.FormClosed += delegate { timer.Stop(); timer.Dispose(); };

        add.Click += async delegate {
            var created = EditSite(form, null, items, (int)port.Value);
            if (created == null) return;
            bool ok = await perform(delegate {
                RunSites("add", created.Id, created.Name, created.Root, string.IsNullOrEmpty(created.Host) ? "-" : created.Host,
                    created.Port.ToString(), SitesDataRoot);
                if (MainRunning) { var fresh = ParseSites(RunSites("list")).FirstOrDefault(i => i.Id == created.Id); if (fresh != null && fresh.Enabled) StartExtra(fresh); }
                return "";
            });
            if (ok) Record("Site eklendi: " + created.Id);
            await reload();
        };
        edit.Click += async delegate {
            var info = selected();
            if (info == null || info.Id == "main") return;
            var changed = EditSite(form, info, items, (int)port.Value);
            if (changed == null) return;
            bool ok = await perform(delegate {
                RunSites("edit", info.Id, changed.Name, changed.Root, string.IsNullOrEmpty(changed.Host) ? "-" : changed.Host, changed.Port.ToString());
                extras.Stop(info.Id); // yeni ayarlarla yeniden başlatılır
                if (info.Enabled && MainRunning) { var fresh = ParseSites(RunSites("list")).FirstOrDefault(i => i.Id == info.Id); if (fresh != null) StartExtra(fresh); }
                return "";
            });
            if (ok) Record("Site düzenlendi: " + info.Id);
            await reload();
        };
        toggleSite.Click += async delegate {
            var info = selected();
            if (info == null || info.Id == "main") return;
            bool ok = await perform(delegate {
                if (info.Enabled)
                {
                    RunSites("disable", info.Id);
                    extras.Stop(info.Id);
                }
                else
                {
                    RunSites("enable", info.Id);
                    if (MainRunning) { var fresh = ParseSites(RunSites("list")).FirstOrDefault(i => i.Id == info.Id); if (fresh != null) StartExtra(fresh); }
                }
                return "";
            });
            if (ok) Record((info.Enabled ? "Site kapatıldı: " : "Site açıldı: ") + info.Id);
            await reload();
        };
        remove.Click += async delegate {
            var info = selected();
            if (info == null || info.Id == "main") return;
            if (MessageBox.Show(form, "\"" + info.Name + "\" sitesi listeden kaldırılacak ve bu sitenin durum, veritabanı ve oturum verileri silinecek.\n\n"
                + "Web sitesi klasörü (" + info.Root + ") SİLİNMEZ.\n\nDevam edilsin mi?", "Siteyi sil",
                MessageBoxButtons.YesNo, MessageBoxIcon.Warning) != DialogResult.Yes) return;
            bool ok = await perform(delegate {
                extras.Stop(info.Id);
                RunSites("remove", info.Id, SitesDataRoot);
                return "";
            });
            if (ok) Record("Site silindi: " + info.Id);
            await reload();
        };
        browser.Click += delegate {
            var info = selected();
            if (info == null) return;
            try { Process.Start(new ProcessStartInfo("http://127.0.0.1:" + info.Port + "/") { UseShellExecute = true }); }
            catch (Exception error) { ShowError(error.Message); }
        };

        fill();
        describe();
        timer.Start();
        form.ShowDialog(this);
    }

    // ---- Ekle / düzenle penceresi ----

    // Kullanılan portlar dışında, `port` komutuyla boş olan ilk portu bulur (arka plan iş parçacığı).
    private static int NextFreePort(int from, ICollection<int> used)
    {
        for (int candidate = Math.Max(from + 1, 1024); candidate <= 65535 && candidate < from + 200; candidate++)
        {
            if (used.Contains(candidate)) continue;
            if (RunSites("port", candidate.ToString()).Trim() == "free") return candidate;
        }
        return 0;
    }

    // Hata metni ya da null (arka plan iş parçacığı).
    private static string ValidateSitePort(int chosen, int mainPort, SiteInfo existing, List<SiteInfo> all)
    {
        var used = new HashSet<int>(all.Where(i => existing == null || i.Id != existing.Id).Select(i => i.Port));
        used.Add(mainPort);
        string problem = null;
        if (chosen < 1024) problem = "1024'ten küçük portlar kullanılamaz.";
        else if (chosen == mainPort) problem = "Port " + chosen + " ana site tarafından kullanılıyor.";
        else if (used.Contains(chosen)) problem = "Port " + chosen + " başka bir sitede kayıtlı.";
        else if ((existing == null || existing.Port != chosen) && RunSites("port", chosen.ToString()).Trim() != "free")
            problem = "Port " + chosen + " başka bir program tarafından kullanılıyor.";
        if (problem == null) return null;
        int next = chosen < 65535 ? NextFreePort(Math.Max(chosen, 1023), used) : 0;
        return problem + (next > 0 ? " Boş bir port: " + next + "." : " Başka bir port seçin.");
    }

    private static string DeriveSiteId(string name)
    {
        var map = new Dictionary<char, char> { { 'ı', 'i' }, { 'ş', 's' }, { 'ç', 'c' }, { 'ğ', 'g' }, { 'ö', 'o' }, { 'ü', 'u' } };
        var text = new StringBuilder();
        foreach (var raw in name.ToLowerInvariant())
        {
            char ch;
            if (!map.TryGetValue(raw, out ch)) ch = raw;
            text.Append((ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9') ? ch : '-');
        }
        var id = Regex.Replace(text.ToString(), "-+", "-").Trim('-');
        if (id.Length > 32) id = id.Substring(0, 32).Trim('-');
        return id.Length == 0 || id == "main" ? "site" : id;
    }

    // Tamam'a basılırsa yeni/değişen bilgiyi, iptalde null döndürür. Doğrulama arka planda yapılır.
    private SiteInfo EditSite(Form owner, SiteInfo existing, List<SiteInfo> all, int mainPort)
    {
        SiteInfo result = null;
        using (var dialog = new Form { Text = existing == null ? "Site ekle" : "Siteyi düzenle", Width = 540, Height = 400,
            StartPosition = FormStartPosition.CenterParent, FormBorderStyle = FormBorderStyle.FixedDialog,
            ShowInTaskbar = false, MinimizeBox = false, MaximizeBox = false })
        {
            var name = new TextBox { Left = 16, Top = 32, Width = 487, Text = existing == null ? "" : existing.Name };
            var id = new TextBox { Left = 16, Top = 88, Width = 487, Text = existing == null ? "" : existing.Id, Enabled = existing == null };
            var folder = new TextBox { Left = 16, Top = 144, Width = 400, Text = existing == null ? "" : existing.Root };
            var pick = new Button { Left = 423, Top = 142, Width = 80, Text = "Seç…" };
            var host = new TextBox { Left = 16, Top = 200, Width = 240, Text = existing == null ? "" : existing.Host };
            var sitePort = new NumericUpDown { Left = 280, Top = 200, Width = 110, Minimum = 1, Maximum = 65535 };
            var message = new Label { Left = 16, Top = 240, Width = 487, Height = 50, ForeColor = Color.FromArgb(180, 40, 40) };
            var ok = new Button { Left = 290, Top = 310, Width = 100, Text = existing == null ? "Ekle" : "Kaydet" };
            var cancel = new Button { Left = 403, Top = 310, Width = 100, Text = "Vazgeç", DialogResult = DialogResult.Cancel };
            int suggested = Math.Max(mainPort + 1, 1024);
            while (all.Any(i => i.Port == suggested)) suggested++;
            sitePort.Value = existing != null ? existing.Port : Math.Min(suggested, 65535);
            bool idTouched = existing != null, settingId = false;
            name.TextChanged += delegate {
                if (idTouched) return;
                settingId = true; id.Text = name.Text.Trim().Length == 0 ? "" : DeriveSiteId(name.Text); settingId = false;
            };
            id.TextChanged += delegate { if (!settingId) idTouched = true; };
            pick.Click += delegate {
                using (var picker = new FolderBrowserDialog { Description = "Web sitesinin klasörünü seçin", ShowNewFolderButton = false })
                {
                    if (Directory.Exists(folder.Text)) picker.SelectedPath = folder.Text;
                    if (picker.ShowDialog(dialog) == DialogResult.OK) folder.Text = picker.SelectedPath;
                }
            };
            dialog.Controls.AddRange(new Control[] {
                MakeLabel("Site adı", 16, 6, 450, 23, 10, Ink, true), name,
                MakeLabel("Kimlik (küçük harf, rakam, tire)", 16, 62, 450, 23, 10, Ink, true), id,
                MakeLabel("Site klasörü", 16, 118, 450, 23, 10, Ink, true), folder, pick,
                MakeLabel("Alan adı (isteğe bağlı)", 16, 174, 250, 23, 10, Ink, true), host,
                MakeLabel("Port", 280, 174, 110, 23, 10, Ink, true), sitePort,
                message, ok, cancel
            });
            dialog.CancelButton = cancel;
            ok.Click += async delegate {
                var chosen = new SiteInfo { Name = name.Text.Trim(), Id = id.Text.Trim(), Root = folder.Text.Trim(),
                    Host = host.Text.Trim().ToLowerInvariant(), Port = (int)sitePort.Value, Enabled = true };
                string problem = null;
                if (chosen.Name.Length == 0) problem = "Site adını yazın.";
                else if (!SiteIdPattern.IsMatch(chosen.Id)) problem = "Kimlik 1-32 karakter olmalı: küçük harf, rakam ve tire.";
                else if (chosen.Id == "main") problem = "\"main\" kimliği ana site için ayrılmıştır.";
                else if (existing == null && all.Any(i => i.Id == chosen.Id)) problem = "Bu kimlik zaten var. Başka bir kimlik yazın.";
                else if (!Directory.Exists(chosen.Root)) problem = "Site klasörü bulunamadı. \"Seç…\" ile var olan bir klasör seçin.";
                if (problem != null) { message.Text = problem; return; }
                message.Text = "Kontrol ediliyor…";
                ok.Enabled = false;
                try { problem = await Task.Run(() => ValidateSitePort(chosen.Port, mainPort, existing, all)); }
                catch (Exception error) { problem = error.Message; }
                if (dialog.IsDisposed) return;
                ok.Enabled = true;
                if (problem != null) { message.Text = problem; return; }
                chosen.Root = new DirectoryInfo(chosen.Root).FullName;
                result = chosen;
                dialog.DialogResult = DialogResult.OK;
            };
            dialog.AcceptButton = ok;
            if (dialog.ShowDialog(owner) != DialogResult.OK) return null;
        }
        return result;
    }
}
