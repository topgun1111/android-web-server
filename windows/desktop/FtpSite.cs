using System.Security.Cryptography;
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;

internal sealed partial class ServerWindow
{
    private void OpenFtpSite()
    {
        if (!RequireStopped()) return;
        using (var dialog = new FtpSiteWindow(Package, Directory.Exists(site.Text) ? site.Text : ManagedSite))
        {
            changing = true;
            UpdateControls();
            try
            {
                dialog.ShowDialog(this);
                if (dialog.SiteCopied)
                {
                    site.Text = dialog.SitePath;
                    SaveSettings();
                    Record("FTP dosyaları yerel siteye kopyalandı");
                }
            }
            finally { changing = false; UpdateControls(); }
        }
    }
}

internal sealed class FtpSiteWindow : Form
{
    private readonly string package;
    private readonly string workspace = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "Rust Web Server", "ftp-work");
    private string ProfilePath { get { return Path.Combine(Path.GetDirectoryName(workspace), "ftp-profile.bin"); } }
    private readonly TextBox host = new TextBox { Text = "ftpupload.net" };
    private readonly NumericUpDown port = new NumericUpDown { Minimum = 1, Maximum = 65535, Value = 21 };
    private readonly TextBox user = new TextBox();
    private readonly TextBox password = new TextBox { UseSystemPasswordChar = true };
    private readonly TextBox path = new TextBox { Text = "/" };
    private readonly CheckBox tls = new CheckBox { Text = "Açık TLS (FTPS)", Checked = true };
    private readonly CheckedListBox items = new CheckedListBox { CheckOnClick = true };
    private readonly CheckBox changesOnly = new CheckBox { Text = "Yalnız değişen dosyaları kopyala" };
    private readonly Label targetLabel = new Label { AutoEllipsis = true };
    private readonly Label result = new Label { Text = "FTP hesabınıza bağlanın." };
    private readonly List<Entry> entries = new List<Entry>();
    private readonly ProgressBar activityBar = new ProgressBar { Style = ProgressBarStyle.Marquee, Visible = false };
    private readonly Button pause = new Button { Text = "Duraklat", Enabled = false };
    private readonly Button resume = new Button { Text = "Devam et", Enabled = false };
    private Func<Task> pausedOperation;
    private string pauseMarker;
    private bool busy;
    private bool listed;
    private string displayedPath;
    private string connection;

    internal bool SiteCopied { get; private set; }
    internal string SitePath { get; private set; }

    public sealed class Entry
    {
        public string name { get; set; }
        public string kind { get; set; }
        public long? size { get; set; }
        public override string ToString() { return (kind == "dir" ? "▸ " : kind == "unsupported" ? "✕ " : "    ") + name + (kind == "file" && size.HasValue ? "   ·   " + size.Value.ToString("N0") + " bayt" : ""); }
    }

    internal FtpSiteWindow(string package, string destination)
    {
        this.package = package;
        SitePath = destination;
        Text = "FTP’den site al";
        StartPosition = FormStartPosition.CenterParent;
        ClientSize = new Size(705, 594);
        Font = new Font("Segoe UI", 10);
        MinimumSize = new Size(720, 634);
        AddField("Sunucu", host, 18, 18, 275);
        AddField("Port", port, 310, 18, 94);
        tls.SetBounds(425, 42, 210, 29);
        AddField("FTP kullanıcı adı", user, 18, 77, 320);
        AddField("FTP parolası", password, 355, 77, 330);
        AddField("FTP klasörü", path, 18, 136, 366);
        ButtonAt("Listele", 397, 158, 104, async () => await ListFolder(path.Text));
        ButtonAt("Üst klasör", 514, 158, 170, async () => {
            var current = (displayedPath ?? "/").TrimEnd('/');
            int split = current.LastIndexOf('/');
            await ListFolder(split <= 0 ? "/" : current.Substring(0, split));
        });
        items.SetBounds(18, 204, 666, 235);
        items.Anchor = AnchorStyles.Top | AnchorStyles.Left | AnchorStyles.Right | AnchorStyles.Bottom;
        items.DoubleClick += async delegate {
            var entry = items.SelectedItem as Entry;
            if (listed && entry != null && entry.kind == "dir")
                await ListFolder((displayedPath == "/" ? "" : displayedPath) + "/" + entry.name);
        };
        ButtonAt("ZIP oluştur", 18, 452, 140, async () => await Transfer("zip"));
        ButtonAt("Yerel siteye kopyala", 170, 452, 210, async () => await Transfer("copy"));
        ButtonAt("Tümünü seç", 395, 452, 130, () => {
            for (int i = 0; i < entries.Count; i++) items.SetItemChecked(i, entries[i].kind != "unsupported");
            return Task.FromResult(0);
        });
        ButtonAt("Bilgileri kaydet", 537, 452, 147, () => {
            try {
                Directory.CreateDirectory(Path.GetDirectoryName(ProfilePath));
                var payload = Encoding.UTF8.GetBytes(new JavaScriptSerializer().Serialize(Request("list", path.Text.Trim())));
                var encrypted = ProtectedData.Protect(payload, null, DataProtectionScope.CurrentUser);
                var temp = ProfilePath + "." + Guid.NewGuid().ToString("N");
                try {
                    File.WriteAllBytes(temp, encrypted);
                    if (File.Exists(ProfilePath)) File.Replace(temp, ProfilePath, null);
                    else File.Move(temp, ProfilePath);
                } finally { if (File.Exists(temp)) File.Delete(temp); }
                result.Text = "FTP bilgileri kaydedildi.";
            } catch (Exception) { result.Text = "FTP bilgileri kaydedilemedi."; }
            return Task.FromResult(0);
        });
        result.AutoEllipsis = true;
        targetLabel.Text = "Yerel hedef: " + SitePath;
        targetLabel.SetBounds(18, 490, 665, 22);
        targetLabel.Anchor = AnchorStyles.Left | AnchorStyles.Right | AnchorStyles.Bottom;
        changesOnly.SetBounds(288, 519, 220, 25);
        changesOnly.Anchor = AnchorStyles.Left | AnchorStyles.Bottom;
        ButtonAt("Karşıdan eşitle", 510, 516, 174, SyncFromFtp);
        pause.SetBounds(18, 516, 128, 32);
        resume.SetBounds(156, 516, 128, 32);
        pause.Anchor = resume.Anchor = AnchorStyles.Left | AnchorStyles.Bottom;
        pause.Click += delegate {
            if (!busy || pauseMarker == null) return;
            try {
                File.WriteAllBytes(pauseMarker, new byte[0]);
                pause.Enabled = false;
                result.Text = "Duraklatılıyor…";
            } catch (IOException) { result.Text = "Duraklatma isteği gönderilemedi."; }
            catch (UnauthorizedAccessException) { result.Text = "Duraklatma isteği gönderilemedi."; }
        };
        resume.Click += async delegate { if (!busy && pausedOperation != null) await pausedOperation(); };
        result.SetBounds(18, 555, 660, 24);
        activityBar.SetBounds(18, 582, 660, 5);
        activityBar.Anchor = AnchorStyles.Left | AnchorStyles.Bottom | AnchorStyles.Right;
        result.Anchor = AnchorStyles.Left | AnchorStyles.Bottom | AnchorStyles.Right;
        Controls.AddRange(new Control[] { tls, items, result, activityBar, pause, resume, changesOnly, targetLabel });
        try {
            if (File.Exists(ProfilePath)) {
                var payload = ProtectedData.Unprotect(File.ReadAllBytes(ProfilePath), null, DataProtectionScope.CurrentUser);
                var profile = new JavaScriptSerializer().Deserialize<Dictionary<string, object>>(Encoding.UTF8.GetString(payload));
                host.Text = (string)profile["host"];
                port.Value = (int)profile["port"];
                user.Text = (string)profile["user"];
                password.Text = (string)profile["password"];
                path.Text = (string)profile["folder"];
                tls.Checked = (bool)profile["tls"];
                result.Text = "Kayıtlı FTP bilgileri yüklendi.";
            }
        } catch (Exception) { result.Text = "Kayıtlı FTP bilgileri okunamadı."; }
        FormClosing += delegate(object sender, FormClosingEventArgs args) { args.Cancel = busy; };
    }

    private void AddField(string caption, Control field, int x, int y, int width)
    {
        var label = new Label { Text = caption };
        label.SetBounds(x, y, width, 23);
        field.SetBounds(x, y + 23, width, 28);
        field.AccessibleName = caption;
        Controls.Add(label);
        Controls.Add(field);
    }

    private void ButtonAt(string caption, int x, int y, int width, Func<Task> action)
    {
        var button = new Button { Text = caption };
        button.SetBounds(x, y, width, 32);
        if (y > 420) button.Anchor = AnchorStyles.Left | AnchorStyles.Bottom;
        button.Click += async delegate { if (!busy) await action(); };
        Controls.Add(button);
    }

    private Dictionary<string, object> Request(string mode, string folder)
    {
        return new Dictionary<string, object> {
            { "mode", mode }, { "folder", folder }, { "host", host.Text.Trim() },
            { "port", (int)port.Value }, { "user", user.Text.Trim() }, { "password", password.Text }, { "tls", tls.Checked }
        };
    }

    private string ConnectionStamp()
    {
        return host.Text.Trim() + ":" + port.Value + "/" + user.Text.Trim() + "/" + tls.Checked;
    }

    private async Task ListFolder(string folder)
    {
        if (busy) return;
        if (!tls.Checked && connection != ConnectionStamp() && MessageBox.Show(this,
                "FTP parolası bu bağlantıda ağdan şifrelenmeden geçer.", "Şifresiz FTP",
                MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
        var input = Request("list", folder.Trim());
        var stamp = ConnectionStamp();
        await Work(input, reply => {
            var serializer = new JavaScriptSerializer { MaxJsonLength = 32 * 1024 * 1024 };
            entries.Clear();
            entries.AddRange(serializer.ConvertToType<Entry[]>(reply["items"]));
            items.Items.Clear();
            items.Items.AddRange(entries.ToArray());
            displayedPath = (string)reply["folder"];
            path.Text = displayedPath;
            connection = stamp;
            listed = true;
            result.Text = entries.Count + " öğe · Klasörü açmak için çift tıklayın.";
        });
    }

    private Task SyncFromFtp()
    {
        if (!tls.Checked && connection != ConnectionStamp() && MessageBox.Show(this,
                "FTP parolası bu bağlantıda ağdan şifrelenmeden geçer.", "Şifresiz FTP",
                MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK)
            return Task.FromResult(0);
        var input = Request("copy", path.Text.Trim());
        input["changes"] = true;
        input["scan"] = true;
        input["selected"] = new string[0];
        input["sync"] = true;
        input["conflict"] = "replace";
        input["work"] = workspace;
        input["target"] = SitePath;
        return CopyOrArchive(input);
    }

    private async Task Transfer(string mode)
    {
        if (!listed || displayedPath != path.Text || connection != ConnectionStamp())
        {
            result.Text = "Önce bu klasörü listeleyin.";
            return;
        }
        var selected = items.CheckedItems.Cast<Entry>().ToArray();
        if ((selected.Length == 0 && (mode != "copy" || !changesOnly.Checked)) || selected.Any(x => x.kind == "unsupported"))
        {
            result.Text = "Normal dosya veya klasör seçin.";
            return;
        }
        string destination = SitePath;
        if (mode == "zip")
        {
            using (var picker = new SaveFileDialog { Filter = "ZIP dosyası (*.zip)|*.zip", FileName = "ftp-yedek.zip" })
            {
                if (picker.ShowDialog(this) != DialogResult.OK) return;
                destination = picker.FileName;
            }
        }

        if (mode == "copy")
        {
            bool flatten = selected.Length == 1 && selected[0].kind == "dir";
            string[] mapped = selected.Take(8).Select(x => (displayedPath == "/" ? "" : displayedPath) + "/" + x.name
                + "  →  " + (flatten ? destination : Path.Combine(destination, x.name))).ToArray();
            var message = (changesOnly.Checked ? "Yalnız değişen dosyalar" : "Tam kopya") + Environment.NewLine
                + (mapped.Length == 0 ? "Geçerli FTP klasörü otomatik taranacak." : string.Join(Environment.NewLine, mapped))
                + (selected.Length > mapped.Length ? Environment.NewLine + "… +" + (selected.Length - mapped.Length) : "");
            if (MessageBox.Show(this, message, "FTP kaynak ve hedef", MessageBoxButtons.OKCancel) != DialogResult.OK) return;
        }
        var input = Request(mode, displayedPath);
        input["changes"] = mode == "copy" && changesOnly.Checked;
        input["scan"] = input["changes"];
        input["selected"] = selected.Select(x => x.name).ToArray();
        input["work"] = workspace;
        input["target"] = destination;
        await CopyOrArchive(input);
    }

    private Task CopyOrArchive(Dictionary<string, object> input)
    {
        return Work(input, reply => {
            if (reply.ContainsKey("review"))
            {
                BeginInvoke((Action)(async () => {
                    bool pending = Convert.ToInt32(reply["changed"]) > 0;
                    bool approved = ShowReview(this, "FTP karşılaştırması", (string)reply["summary"], pending);
                    if (!pending || !approved) { result.Text = "FTP taraması tamamlandı."; return; }
                    input["scan"] = false;
                    input["review"] = reply["review"];
                    await CopyOrArchive(input);
                }));
                return;
            }
            if (reply.ContainsKey("conflicts"))
            {
                BeginInvoke((Action)(async () => {
                    using (var dialog = new Form { Text = "Aynı adlı dosyalar", ClientSize = new Size(575, 115),
                        FormBorderStyle = FormBorderStyle.FixedDialog, StartPosition = FormStartPosition.CenterParent,
                        MaximizeBox = false, MinimizeBox = false })
                    {
                        dialog.Controls.Add(new Label { Left = 12, Top = 14, Width = 548, Height = 25,
                            Text = reply["conflicts"] + " aynı adlı dosya • " + reply["identical"] + " aynı içerik" });
                        string[] labels = { "Mevcutları koru", "Üzerine yaz", "İki kopyayı sakla", "İptal" };
                        string[] policies = { "skip", "replace", "both" };
                        string policy = null;
                        for (int i = 0; i < labels.Length; i++)
                        {
                            int choice = i;
                            var button = new Button { Text = labels[i], Left = 12 + i * 138, Top = 53,
                                Width = 132, Height = 38, DialogResult = i == 3 ? DialogResult.Cancel : DialogResult.OK };
                            button.Click += delegate { if (choice < policies.Length) policy = policies[choice]; };
                            dialog.Controls.Add(button);
                            if (i == 3) dialog.CancelButton = button;
                        }
                        if (dialog.ShowDialog(this) != DialogResult.OK || policy == null) {
                            result.Text = "Yerel kopya iptal edildi.";
                            return;
                        }
                        input["conflict"] = policy;
                    }
                    await CopyOrArchive(input);
                }));
                return;
            }
            bool copy = (string)input["mode"] == "copy";
            if (copy) SiteCopied = true;
            result.Text = copy ? reply["files"] + " dosya kopyalandı, " + reply["unchanged"] + " değişmemiş dosya atlandı." : "ZIP yedeği kaydedildi.";
            string totals = reply.ContainsKey("totals") ? Environment.NewLine + Environment.NewLine + reply["totals"] : "";
            MessageBox.Show(this, result.Text + totals, "FTP");
        });
    }

    internal static bool ShowReview(IWin32Window owner, string title, string details, bool pending)
    {
        using (var dialog = new Form { Text = title, ClientSize = new Size(750, 470),
            MinimumSize = new Size(520, 340), StartPosition = FormStartPosition.CenterParent })
        {
            var report = new TextBox { Dock = DockStyle.Fill, Multiline = true, ReadOnly = true,
                ScrollBars = ScrollBars.Both, WordWrap = false, Text = details.Replace("\n", Environment.NewLine) };
            var actions = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 48,
                FlowDirection = FlowDirection.RightToLeft, Padding = new Padding(8) };
            var close = new Button { Text = "Kapat", Width = 100, DialogResult = DialogResult.Cancel };
            actions.Controls.Add(close);
            dialog.CancelButton = close;
            if (pending)
            {
                var apply = new Button { Text = "Değişiklikleri uygula", Width = 165, DialogResult = DialogResult.OK };
                actions.Controls.Add(apply);
            }
            dialog.Controls.Add(report);
            dialog.Controls.Add(actions);
            return dialog.ShowDialog(owner) == DialogResult.OK;
        }
    }

    private async Task Work(Dictionary<string, object> input, Action<Dictionary<string, object>> done)
    {
        try { Directory.CreateDirectory(workspace); }
        catch (Exception error) { result.Text = "FTP çalışma klasörü açılamadı: " + error.GetType().Name; return; }
        pauseMarker = Path.Combine(workspace, "pause-" + Guid.NewGuid().ToString("N"));
        input["pause"] = pauseMarker;
        pausedOperation = null;
        busy = true;
        activityBar.Visible = true;
        result.Text = "FTP işlemi sürüyor…";
        foreach (Control control in Controls) if (control != result) control.Enabled = false;
        pause.Enabled = true;
        try
        {
            while (true)
            {
                try {
                    var reply = await Task.Run(() => Execute(input));
                    if (reply.ContainsKey("paused")) {
                        result.Text = "FTP işlemi duraklatıldı.";
                        pausedOperation = () => Work(input, done);
                    }
                    else done(reply);
                    break;
                }
                catch (Exception error)
                {
                    result.Text = "FTP işlemi tamamlanamadı.";
                    if (MessageBox.Show(this, error.Message + "\n\nYeniden denendiğinde indirilen dosyalar kullanılabilir.",
                            "FTP", MessageBoxButtons.RetryCancel, MessageBoxIcon.Warning) != DialogResult.Retry) break;
                    // A previous pause request must never accidentally cancel the retry.
                    try { File.Delete(pauseMarker); } catch (IOException) {} catch (UnauthorizedAccessException) {}
                    pauseMarker = Path.Combine(workspace, "pause-" + Guid.NewGuid().ToString("N"));
                    input["pause"] = pauseMarker;
                    pause.Enabled = true;
                    result.Text = "FTP işlemi yeniden deneniyor…";
                }
            }
        }
        finally
        {
            foreach (Control control in Controls) control.Enabled = true;
            pause.Enabled = false;
            resume.Enabled = pausedOperation != null;
            activityBar.Visible = false;
            try { File.Delete(pauseMarker); } catch (IOException) {} catch (UnauthorizedAccessException) {}
            pauseMarker = null;
            busy = false;
        }
    }

    private Dictionary<string, object> Execute(Dictionary<string, object> input)
    {
        return ExecuteTransfer(package, input, status => {
            if (IsHandleCreated) BeginInvoke((Action)(() => result.Text = status));
        });
    }

    internal static Dictionary<string, object> ExecuteTransfer(string package, Dictionary<string, object> input, Action<string> progress)
    {
        var php = Path.Combine(package, "php", "php.exe");
        var config = Path.Combine(package, "php", "rust-web-server.ini");
        string arguments = "-c " + Q(config) + " -d " + Q("extension_dir=" + Path.Combine(package, "php", "ext"))
            + " " + Q(Path.Combine(package, "ftp-transfer.php"));
        var start = new ProcessStartInfo(php, arguments) { UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8 };
        var serializer = new JavaScriptSerializer { MaxJsonLength = 32 * 1024 * 1024 };
        using (var process = Process.Start(start))
        {
            try
            {
                var errors = process.StandardError.ReadToEndAsync();
                using (var writer = new StreamWriter(process.StandardInput.BaseStream, new UTF8Encoding(false)))
                    writer.WriteLine(serializer.Serialize(input));
                Dictionary<string, object> reply = null;
                string line;
                var clock = Stopwatch.StartNew();
                long lastUpdate = -150;
                while ((line = process.StandardOutput.ReadLine()) != null)
                {
                    if (!line.StartsWith("{", StringComparison.Ordinal)) continue;
                    var message = serializer.Deserialize<Dictionary<string, object>>(line);
                    if (message.ContainsKey("status"))
                    {
                        long now = clock.ElapsedMilliseconds;
                        if (now - lastUpdate >= 150)
                        {
                            lastUpdate = now;
                            progress((string)message["status"]);
                        }
                    }
                    else reply = message;
                }
                process.WaitForExit();
                errors.GetAwaiter().GetResult();
                if (reply != null && reply.ContainsKey("error")) throw new IOException((string)reply["error"]);
                if (reply == null || process.ExitCode != 0) throw new IOException("FTP istemcisi tamamlanamadı.");
                return reply;
            }
            finally
            {
                // Disposing a Process doesn't terminate it if streaming/parsing failed.
                try
                {
                    if (!process.HasExited) { process.Kill(); process.WaitForExit(5000); }
                }
                catch (InvalidOperationException) {} catch (System.ComponentModel.Win32Exception) {}
            }
        }
    }

    private static string Q(string text) { return "\"" + text + "\""; }
}
