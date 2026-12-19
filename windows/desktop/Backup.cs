using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;

// P7 Yedekleme: zamanlanmış yedek. Tüm işi çalıştırıcının `--backup` komutu yapar (Sites.cs ile aynı yöntem).
// Otomatik yedek yalnızca masaüstü uygulaması açıkken çalışır (Windows hizmeti / Görev Zamanlayıcı kullanılmaz).
internal sealed partial class ServerWindow
{
    private Timer backupTimer;
    private bool backupTicking;
    private string backupAlerted = "";

    private static string BackupConfigDirectory { get { return Path.Combine(SitesDataRoot, "backup-config"); } }

    private static string DefaultBackupFolder
    {
        get
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments), "Rust Web Server Yedekleri");
        }
    }

    private static int UtcOffsetMinutes()
    {
        return (int)TimeZoneInfo.Local.GetUtcOffset(DateTime.Now).TotalMinutes;
    }

    // Çalıştırıcının --backup komutu; hata varsa mesajıyla IOException. Arayüz iş parçacığında ÇAĞRILMAZ.
    private static string RunBackupCmd(params string[] arguments)
    {
        Directory.CreateDirectory(BackupConfigDirectory);
        var start = new ProcessStartInfo(RunnerPath) { UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true,
            StandardOutputEncoding = Encoding.UTF8 };
        var quoted = new StringBuilder("--backup " + Quote(BackupConfigDirectory));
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

    private static DateTime BackupLocalTime(string unixSeconds)
    {
        long seconds;
        if (!long.TryParse(unixSeconds, out seconds)) return DateTime.MinValue;
        return new DateTime(1970, 1, 1, 0, 0, 0, DateTimeKind.Utc).AddSeconds(seconds).ToLocalTime();
    }

    private static string BackupTimeText(string unixSeconds)
    {
        var time = BackupLocalTime(unixSeconds);
        return time == DateTime.MinValue ? "-" : time.ToString("dd.MM.yyyy HH:mm");
    }

    private static string BackupSizeText(string bytesText)
    {
        long bytes;
        if (!long.TryParse(bytesText, out bytes)) return "-";
        if (bytes >= 1024L * 1024 * 1024) return (bytes / (1024.0 * 1024 * 1024)).ToString("0.0") + " GB";
        if (bytes >= 1024 * 1024) return (bytes / (1024.0 * 1024)).ToString("0.0") + " MB";
        if (bytes >= 1024) return (bytes / 1024.0).ToString("0") + " KB";
        return bytes + " B";
    }

    // Kurucudan çağrılır: 15 dakikada bir `tick` (ilki açılıştan kısa süre sonra). Ana siteyi etkilemez.
    private void AddBackupHooks()
    {
        try
        {
            backupTimer = new Timer { Interval = 60000 };
            backupTimer.Tick += delegate { BackupTickAsync(); };
            backupTimer.Start();
            FormClosed += delegate
            {
                try { backupTimer.Stop(); backupTimer.Dispose(); } catch (Exception) { }
            };
        }
        catch (Exception) { }
    }

    private async void BackupTickAsync()
    {
        try
        {
            if (backupTimer != null && backupTimer.Interval != 15 * 60 * 1000) backupTimer.Interval = 15 * 60 * 1000;
            if (backupTicking || IsDisposed) return;
            // Yedekleme hiç ayarlanmadıysa hiçbir şey yapma.
            if (!File.Exists(Path.Combine(BackupConfigDirectory, "backup.json")) && !Directory.Exists(BackupConfigDirectory)) return;
            backupTicking = true;
            var offset = UtcOffsetMinutes();
            var output = await Task.Run(() => RunBackupCmd("tick", offset.ToString()));
            foreach (var line in output.Split('\n'))
            {
                var c = line.TrimEnd('\r').Split('\t');
                if (c.Length < 3 || c[0] != "last" || c[1] != "error") continue;
                var message = c.Length > 5 ? c[5] : "";
                if (backupAlerted == c[2]) continue; // aynı hata için bir kez uyar
                backupAlerted = c[2];
                Record("Otomatik yedek başarısız: " + message);
                if (tray != null && tray.Visible)
                    tray.ShowBalloonTip(10000, "Rust Web Server Advanced", "Otomatik yedek başarısız: " + message, ToolTipIcon.Warning);
            }
        }
        catch (Exception) { }
        finally { backupTicking = false; }
    }

    private sealed class BackupState
    {
        public string Enabled = "0", Time = "03:00", Keep = "7", Dest = "";
        public string Next = "-", LastStatus = "none", LastTime = "", LastFile = "", LastBytes = "", LastMessage = "";
    }

    private static BackupState ParseBackupShow(string text)
    {
        var state = new BackupState();
        foreach (var line in text.Split('\n'))
        {
            var c = line.TrimEnd('\r').Split('\t');
            if (c.Length >= 3 && c[0] == "config")
            {
                if (c[1] == "enabled") state.Enabled = c[2];
                else if (c[1] == "time") state.Time = c[2];
                else if (c[1] == "keep") state.Keep = c[2];
                else if (c[1] == "dest") state.Dest = c[2];
            }
            else if (c.Length >= 2 && c[0] == "next") state.Next = c[1];
            else if (c.Length >= 2 && c[0] == "last")
            {
                state.LastStatus = c[1];
                if (c.Length > 2) state.LastTime = c[2];
                if (c.Length > 3) state.LastFile = c[3];
                if (c.Length > 4) state.LastBytes = c[4];
                if (c.Length > 5) state.LastMessage = c[5];
            }
        }
        return state;
    }

    private void ShowBackup()
    {
        var form = new Form { Text = "Yedekleme", Width = 640, Height = 690, StartPosition = FormStartPosition.CenterParent,
            FormBorderStyle = FormBorderStyle.FixedDialog, ShowInTaskbar = false, MinimizeBox = false, MaximizeBox = false };
        var enabled = new CheckBox { Left = 16, Top = 14, Width = 580, Height = 26, Text = "Otomatik yedekleme açık", Font = new Font("Segoe UI Semibold", 10) };
        var time = new DateTimePicker { Left = 16, Top = 70, Width = 90, Format = DateTimePickerFormat.Custom, CustomFormat = "HH:mm", ShowUpDown = true };
        var keep = new NumericUpDown { Left = 140, Top = 70, Width = 80, Minimum = 1, Maximum = 60, Value = 7 };
        var dest = new TextBox { Left = 16, Top = 128, Width = 500 };
        var pick = new Button { Left = 524, Top = 126, Width = 80, Text = "Seç…" };
        var save = new Button { Left = 16, Top = 164, Width = 130, Height = 32, Text = "Ayarları kaydet" };
        var status = new Label { Left = 16, Top = 210, Width = 588, Height = 120, ForeColor = Ink, BorderStyle = BorderStyle.FixedSingle, Padding = new Padding(6) };
        var runNow = new Button { Left = 16, Top = 340, Width = 130, Height = 32, Text = "Şimdi yedekle" };
        var showList = new Button { Left = 154, Top = 340, Width = 140, Height = 32, Text = "Yedekleri göster" };
        var history = new Button { Left = 302, Top = 340, Width = 90, Height = 32, Text = "Geçmiş" };
        var close = new Button { Left = 514, Top = 340, Width = 90, Height = 32, Text = "Kapat" };
        var info = new Label { Left = 16, Top = 390, Width = 588, Height = 220, ForeColor = Muted,
            Text = "Yedek şunları içerir: site dosyaları, veritabanları ve site listesi. Geçici, oturum ve günlük dosyaları yedeğe girmez.\n\n"
                + "Yedek varsayılan olarak bu bilgisayarda bir kopyadır. Bilgisayar bozulursa kaybolur; bu yüzden hedef klasör olarak "
                + "bir USB bellek ya da OneDrive klasörü seçmeniz önerilir.\n\n"
                + "Hedef klasör bir sitenin klasörünün içinde olamaz.\n\n"
                + "Otomatik yedek yalnızca bu uygulama açıkken çalışır (Windows hizmeti ya da Görev Zamanlayıcı kullanılmaz). "
                + "Bilgisayar kapalıyken kaçan yedek, uygulama açılınca yapılır. Eski yedekler, tutulacak sayıya göre kendiliğinden silinir." };
        form.Controls.AddRange(new Control[] {
            enabled,
            MakeLabel("Saat (yerel)", 16, 46, 120, 22, 10, Ink, true), time,
            MakeLabel("Kaç yedek tutulsun (1-60)", 140, 46, 250, 22, 10, Ink, true), keep,
            MakeLabel("Yedek klasörü", 16, 104, 300, 22, 10, Ink, true), dest, pick, save,
            status, runNow, showList, history, close, info });
        form.CancelButton = close;
        bool busy = false, loaded = false;
        form.FormClosing += delegate(object s, FormClosingEventArgs e) { if (busy) e.Cancel = true; };
        dest.Text = DefaultBackupFolder;
        time.Value = DateTime.Today.AddHours(3);

        Action<bool> setBusy = delegate(bool value) {
            busy = value;
            if (form.IsDisposed) return;
            foreach (Control control in form.Controls) if (control != info) control.Enabled = !value;
        };
        // İşi arka planda çalıştırır; hata olursa mesajı gösterir.
        Func<Func<string>, Task<string>> perform = async delegate(Func<string> work) {
            setBusy(true);
            try { return await Task.Run(work); }
            catch (Exception error)
            {
                if (!form.IsDisposed) MessageBox.Show(form, error.Message, "Yedekleme", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return null;
            }
            finally { setBusy(false); }
        };
        Func<Task> refresh = async delegate {
            try
            {
                var text = await Task.Run(() => RunBackupCmd("show", UtcOffsetMinutes().ToString()));
                if (form.IsDisposed) return;
                var state = ParseBackupShow(text);
                if (!loaded)
                {
                    loaded = true;
                    enabled.Checked = state.Enabled == "1";
                    DateTime parsed;
                    if (DateTime.TryParse(state.Time, out parsed)) time.Value = DateTime.Today.Add(parsed.TimeOfDay);
                    int count;
                    if (int.TryParse(state.Keep, out count) && count >= 1 && count <= 60) keep.Value = count;
                    if (!string.IsNullOrEmpty(state.Dest)) dest.Text = state.Dest;
                }
                var sb = new StringBuilder();
                sb.Append("Sonraki yedek: ").Append(state.Enabled != "1" ? "kapalı" : state.Next == "-" ? "-" : BackupTimeText(state.Next)).Append("\n");
                if (state.LastStatus == "ok")
                    sb.Append("Son yedek: ").Append(BackupTimeText(state.LastTime)).Append(" · ").Append(state.LastFile)
                      .Append(" · ").Append(BackupSizeText(state.LastBytes)).Append("\n");
                else if (state.LastStatus == "error")
                    sb.Append("Son deneme: ").Append(BackupTimeText(state.LastTime)).Append(" · BAŞARISIZ\nHata: ").Append(state.LastMessage).Append("\n");
                else sb.Append("Henüz yedek alınmadı.\n");
                status.Text = sb.ToString();
            }
            catch (Exception error) { if (!form.IsDisposed) status.Text = "Henüz ayar kaydedilmedi. " + error.Message; }
        };

        pick.Click += delegate {
            using (var picker = new FolderBrowserDialog { Description = "Yedek klasörünü seçin", ShowNewFolderButton = true })
            {
                if (Directory.Exists(dest.Text)) picker.SelectedPath = dest.Text;
                if (picker.ShowDialog(form) == DialogResult.OK) dest.Text = picker.SelectedPath;
            }
        };
        close.Click += delegate { form.Close(); };

        Func<Task<bool>> saveSettings = async delegate {
            var mainFolder = site.Text.Trim();
            var mainPort = ((int)port.Value).ToString();
            var on = enabled.Checked ? "1" : "0";
            var at = time.Value.ToString("HH:mm");
            var count = ((int)keep.Value).ToString();
            var target = dest.Text.Trim();
            if (target.Length == 0) { MessageBox.Show(form, "Yedek klasörünü seçin.", "Yedekleme", MessageBoxButtons.OK, MessageBoxIcon.Warning); return false; }
            var result = await perform(delegate {
                // `set` için sites.tsv gerekir: Siteler penceresindeki gibi önce `init`.
                try { RunSites("init", mainFolder, mainPort); }
                catch (Exception)
                {
                    if (!File.Exists(Path.Combine(SitesConfigDirectory, "sites.tsv"))) throw;
                }
                RunBackupCmd("set", on, at, count, target, SitesConfigDirectory, SitesDataRoot, DatabaseDirectory);
                return "ok";
            });
            await refresh();
            return result != null;
        };
        save.Click += async delegate {
            if (await saveSettings()) MessageBox.Show(form, "Ayarlar kaydedildi.", "Yedekleme", MessageBoxButtons.OK, MessageBoxIcon.Information);
        };
        runNow.Click += async delegate {
            if (!await saveSettings()) return;
            var offset = UtcOffsetMinutes().ToString();
            status.Text = "Yedek alınıyor… (bir dakika sürebilir)";
            var output = await perform(() => RunBackupCmd("run", offset));
            await refresh();
            if (output != null && !form.IsDisposed)
                Record("Elle yedek alındı");
        };
        history.Click += async delegate {
            var text = await perform(() => RunBackupCmd("history"));
            if (text == null) return;
            var sb = new StringBuilder();
            foreach (var line in text.Split('\n'))
            {
                var c = line.TrimEnd('\r').Split('\t');
                if (c.Length < 3) continue;
                sb.Append(BackupTimeText(c[0])).Append("  ").Append(c[1] == "ok" ? "Başarılı" : "HATA").Append("  ").Append(c[2]).Append("\r\n");
            }
            ShowBackupText(form, "Yedek geçmişi", sb.Length == 0 ? "Henüz kayıt yok." : sb.ToString());
        };
        showList.Click += async delegate {
            var text = await perform(() => RunBackupCmd("list"));
            if (text == null) return;
            ShowBackupList(form, text, perform);
        };

        form.Shown += async delegate { await refresh(); };
        form.ShowDialog(this);
    }

    private void ShowBackupText(Form owner, string title, string text)
    {
        using (var dialog = new Form { Text = title, Width = 640, Height = 420, StartPosition = FormStartPosition.CenterParent, ShowInTaskbar = false })
        {
            var box = new TextBox { Dock = DockStyle.Fill, Multiline = true, ReadOnly = true, ScrollBars = ScrollBars.Both, WordWrap = false, Text = text };
            dialog.Controls.Add(box);
            dialog.ShowDialog(owner);
        }
    }

    private void ShowBackupList(Form owner, string text, Func<Func<string>, Task<string>> perform)
    {
        using (var dialog = new Form { Text = "Yedekler", Width = 680, Height = 460, StartPosition = FormStartPosition.CenterParent, ShowInTaskbar = false })
        {
            var list = new ListView { Dock = DockStyle.Fill, View = View.Details, FullRowSelect = true, MultiSelect = false, HideSelection = false };
            list.Columns.Add("Dosya", 320);
            list.Columns.Add("Boyut", 100);
            list.Columns.Add("Tarih", 160);
            var note = new Label { Dock = DockStyle.Bottom, Height = 40, ForeColor = Muted,
                Text = "Deneme geri yükleme yalnızca yeni/boş bir klasöre açar; çalışan siteye DOKUNMAZ." };
            var bar = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 42 };
            var verify = new Button { Text = "Doğrula", Width = 100, Height = 32 };
            var restore = new Button { Text = "Deneme geri yükleme…", Width = 180, Height = 32 };
            var done = new Button { Text = "Kapat", Width = 90, Height = 32 };
            bar.Controls.AddRange(new Control[] { verify, restore, done });
            dialog.Controls.Add(list);
            dialog.Controls.Add(note);
            dialog.Controls.Add(bar);
            foreach (var line in text.Split('\n'))
            {
                var c = line.TrimEnd('\r').Split('\t');
                if (c.Length < 4 || c[0] != "backup") continue;
                list.Items.Add(new ListViewItem(new[] { c[1], BackupSizeText(c[2]), BackupTimeText(c[3]) }) { Tag = c[1] });
            }
            Func<string> chosen = delegate { return list.SelectedItems.Count == 0 ? null : list.SelectedItems[0].Tag as string; };
            done.Click += delegate { dialog.Close(); };
            dialog.CancelButton = done;
            verify.Click += async delegate {
                var name = chosen();
                if (name == null) return;
                dialog.Enabled = false;
                var result = await perform(() => RunBackupCmd("verify", name));
                if (!dialog.IsDisposed) dialog.Enabled = true;
                if (result != null && !dialog.IsDisposed)
                    MessageBox.Show(dialog, "Yedek sağlam: " + name, "Doğrula", MessageBoxButtons.OK, MessageBoxIcon.Information);
            };
            restore.Click += async delegate {
                var name = chosen();
                if (name == null) return;
                string target;
                using (var picker = new FolderBrowserDialog { Description = "Yedeğin açılacağı YENİ ya da boş bir klasör seçin", ShowNewFolderButton = true })
                {
                    if (picker.ShowDialog(dialog) != DialogResult.OK) return;
                    target = picker.SelectedPath;
                }
                dialog.Enabled = false;
                var result = await perform(() => RunBackupCmd("restore-to", name, target));
                if (!dialog.IsDisposed) dialog.Enabled = true;
                if (result != null && !dialog.IsDisposed)
                    MessageBox.Show(dialog, "Yedek şu klasöre açıldı: " + target + "\n" + result.Trim()
                        + "\n\nÇalışan siteye DOKUNULMADI.", "Deneme geri yükleme", MessageBoxButtons.OK, MessageBoxIcon.Information);
            };
            dialog.ShowDialog(owner);
        }
    }
}
