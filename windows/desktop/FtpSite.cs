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
        "Rust Web Server Advanced", "ftp-work");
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
    private readonly Label logTitle = new Label { Text = "FTP işlem günlüğü (son 5.000 satır)" };
    private readonly Button copyLog = new Button { Text = "Günlüğü kopyala" };
    private readonly Button expandLog = new Button { Text = "Günlüğü büyüt" };
    private Form logWindow;
    private readonly Dictionary<Control, Rectangle> layoutBounds = new Dictionary<Control, Rectangle>();
    private readonly Dictionary<Control, AnchorStyles> layoutAnchors = new Dictionary<Control, AnchorStyles>();
    private Size layoutSize;
    private RichTextBox expandedTerminal;
    private bool logTruncated;
    private bool pauseRequested;
    private readonly RichTextBox terminal = CreateTerminal();
    private readonly Timer progressTimer = new Timer { Interval = 100 };
    private readonly object progressLock = new object();
    private readonly Queue<string> pendingProgress = new Queue<string>();
    private const int RetainedLogLines = 5000;
    private const int PendingLogLines = 10000;
    private const int RetainedLogCharacters = 1024 * 1024;
    private string latestProgress;
    private int omittedProgress;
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
        // An owned modal dialog must not advertise an independent taskbar button.
        ShowInTaskbar = false;
        MinimizeBox = false;
        StartPosition = FormStartPosition.CenterParent;
        ClientSize = new Size(705, 758);
        Font = new Font("Segoe UI", 10);
        MinimumSize = new Size(720, 686);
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
                pauseRequested = true;
                FlushProgress();
                result.Text = "Duraklatılıyor…";
                Log(result.Text);
            } catch (IOException) { result.Text = "Duraklatma isteği gönderilemedi."; Log(result.Text); }
            catch (UnauthorizedAccessException) { result.Text = "Duraklatma isteği gönderilemedi."; Log(result.Text); }
        };
        resume.Click += async delegate { if (!busy && pausedOperation != null) await pausedOperation(); };
        result.SetBounds(18, 555, 660, 24);
        activityBar.SetBounds(18, 582, 660, 5);
        activityBar.Anchor = AnchorStyles.Left | AnchorStyles.Bottom | AnchorStyles.Right;
        result.Anchor = AnchorStyles.Left | AnchorStyles.Bottom | AnchorStyles.Right;
        logTitle.SetBounds(18, 596, 350, 22);
        logTitle.Anchor = AnchorStyles.Left | AnchorStyles.Bottom | AnchorStyles.Right;
        copyLog.SetBounds(538, 591, 146, 27);
        copyLog.Anchor = AnchorStyles.Right | AnchorStyles.Bottom;
        copyLog.Click += delegate {
            FlushProgress();
            if (terminal.TextLength == 0) return;
            try { Clipboard.SetText(terminal.Text); if (!busy) result.Text = "FTP günlüğü panoya kopyalandı."; }
            catch (System.Runtime.InteropServices.ExternalException) { if (!busy) result.Text = "FTP günlüğü kopyalanamadı."; }
        };
        expandLog.SetBounds(386, 591, 146, 27);
        expandLog.Anchor = AnchorStyles.Right | AnchorStyles.Bottom;
        expandLog.Click += delegate { ShowExpandedLog(); };
        terminal.SetBounds(18, 619, 666, 124);
        terminal.Anchor = AnchorStyles.Left | AnchorStyles.Right | AnchorStyles.Bottom;
        Controls.AddRange(new Control[] { tls, items, result, activityBar, pause, resume, changesOnly, targetLabel, logTitle, terminal, copyLog, expandLog });
        progressTimer.Tick += delegate { FlushProgress(); };
        FormClosed += delegate { progressTimer.Stop(); progressTimer.Dispose(); };
        // Keep the same live terminal; put it beside the FTP controls on wide windows.
        layoutSize = ClientSize;
        foreach (Control control in Controls)
        {
            layoutBounds.Add(control, control.Bounds);
            layoutAnchors.Add(control, control.Anchor);
            control.Anchor = AnchorStyles.Top | AnchorStyles.Left;
        }
        ClientSizeChanged += delegate { ArrangeFtpLayout(); };
        ArrangeFtpLayout();
        // Fit a smaller screen by giving up file-list height, not log space.
        int availableHeight = Screen.FromPoint(Cursor.Position).WorkingArea.Height - 42;
        if (Height > availableHeight) Height = Math.Max(MinimumSize.Height, availableHeight);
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

    private void ArrangeFtpLayout()
    {
        if (layoutBounds.Count == 0) return;
        bool side = ClientSize.Width >= layoutSize.Width + 310;
        int leftWidth = side ? Math.Max(layoutSize.Width, ClientSize.Width * 48 / 100) : ClientSize.Width;
        int leftExtraHeight = side ? layoutSize.Height - layoutBounds[logTitle].Top - 18 : 0;
        SuspendLayout();
        try
        {
            foreach (var pair in layoutBounds)
            {
                var control = pair.Key;
                if (side && (control == logTitle || control == copyLog || control == expandLog || control == terminal))
                    continue;
                Rectangle bounds = pair.Value;
                var anchor = layoutAnchors[control];
                int dx = leftWidth - layoutSize.Width;
                int dy = ClientSize.Height - layoutSize.Height + leftExtraHeight;
                if ((anchor & AnchorStyles.Right) != 0)
                {
                    if ((anchor & AnchorStyles.Left) != 0) bounds.Width += dx;
                    else bounds.X += dx;
                }
                if ((anchor & AnchorStyles.Bottom) != 0)
                {
                    if ((anchor & AnchorStyles.Top) != 0) bounds.Height += dy;
                    else bounds.Y += dy;
                }
                control.Bounds = bounds;
            }
            if (side)
            {
                int x = leftWidth + 8;
                int width = ClientSize.Width - x - 18;
                logTitle.SetBounds(x, 18, width, 24);
                int buttonWidth = Math.Min(146, (width - 8) / 2);
                copyLog.SetBounds(x, 46, buttonWidth, 28);
                expandLog.SetBounds(x + buttonWidth + 8, 46, buttonWidth, 28);
                terminal.SetBounds(x, 82, width, Math.Max(80, ClientSize.Height - 100));
            }
        }
        finally { ResumeLayout(false); }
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
            Log(result.Text);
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
                    bool approved = ShowReview(this, reply.ContainsKey("refreshed") && Convert.ToBoolean(reply["refreshed"])
                        ? "FTP güncel karşılaştırması" : "FTP karşılaştırması", (string)reply["summary"], pending);
                    if (!pending || !approved) { result.Text = "FTP taraması tamamlandı."; Log(result.Text); return; }
                    Log("FTP değişiklikleri onaylandı.");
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
                        MaximizeBox = false, MinimizeBox = false, ShowInTaskbar = false })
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
                            Log(result.Text);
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
            Log(result.Text + totals);
            MessageBox.Show(this, result.Text + totals, "FTP");
        });
    }

    internal static bool ShowReview(IWin32Window owner, string title, string details, bool pending)
    {
        using (var dialog = new Form { Text = title, ClientSize = new Size(750, 470),
            MinimumSize = new Size(520, 340), StartPosition = FormStartPosition.CenterParent,
            ShowInTaskbar = false, MinimizeBox = false })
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
        catch (Exception error) { result.Text = "FTP çalışma klasörü açılamadı: " + error.GetType().Name; Log(result.Text); return; }
        pauseMarker = Path.Combine(workspace, "pause-" + Guid.NewGuid().ToString("N"));
        input["pause"] = pauseMarker;
        bool resuming = pausedOperation != null;
        pausedOperation = null;
        busy = true;
        pauseRequested = false;
        activityBar.Visible = true;
        result.Text = "FTP işlemi sürüyor…";
        foreach (Control control in Controls)
            if (control != result && control != terminal && control != logTitle && control != copyLog && control != expandLog) control.Enabled = false;
        pause.Enabled = true;
        Log(resuming ? "FTP işlemine devam ediliyor…" : "FTP işlemi başlatıldı…");
        progressTimer.Start();
        try
        {
            while (true)
            {
                try {
                    var reply = await Task.Run(() => Execute(input));
                    FlushProgress();
                    if (reply.ContainsKey("paused")) {
                        result.Text = "FTP işlemi duraklatıldı.";
                        Log(result.Text);
                        pausedOperation = () => Work(input, done);
                    }
                    else done(reply);
                    break;
                }
                catch (Exception error)
                {
                    FlushProgress();
                    result.Text = "FTP işlemi tamamlanamadı.";
                    Log(result.Text + " " + error.Message);
                    if (MessageBox.Show(this, error.Message + "\n\nYeniden denendiğinde indirilen dosyalar kullanılabilir.",
                            "FTP", MessageBoxButtons.RetryCancel, MessageBoxIcon.Warning) != DialogResult.Retry) break;
                    // A previous pause request must never accidentally cancel the retry.
                    try { File.Delete(pauseMarker); } catch (IOException) {} catch (UnauthorizedAccessException) {}
                    pauseMarker = Path.Combine(workspace, "pause-" + Guid.NewGuid().ToString("N"));
                    input["pause"] = pauseMarker;
                    pause.Enabled = true;
                    pauseRequested = false;
                    result.Text = "FTP işlemi yeniden deneniyor…";
                    Log(result.Text);
                }
            }
        }
        finally
        {
            progressTimer.Stop();
            FlushProgress();
            foreach (Control control in Controls) control.Enabled = true;
            pause.Enabled = false;
            resume.Enabled = pausedOperation != null;
            activityBar.Visible = false;
            try { File.Delete(pauseMarker); } catch (IOException) {} catch (UnauthorizedAccessException) {}
            pauseMarker = null;
            pauseRequested = false;
            busy = false;
        }
    }

    private static string LogLine(string message)
    {
        return DateTime.Now.ToString("HH:mm:ss") + "  " + message;
    }

    private void Log(string message)
    {
        AppendLog(LogLine(message) + Environment.NewLine);
    }

    // The PHP worker delivers all status events; only UI rendering is batched.
    private void QueueProgress(string status)
    {
        lock (progressLock)
        {
            if (pendingProgress.Count >= PendingLogLines) { pendingProgress.Dequeue(); omittedProgress++; }
            pendingProgress.Enqueue(LogLine(status));
            latestProgress = status;
        }
    }

    private void FlushProgress()
    {
        string latest;
        string batch;
        lock (progressLock)
        {
            if (pendingProgress.Count == 0) return;
            var output = new StringBuilder();
            if (omittedProgress > 0)
                output.AppendLine(LogLine(omittedProgress + " eski günlük satırı sınır nedeniyle kaldırıldı."));
            while (pendingProgress.Count > 0) output.AppendLine(pendingProgress.Dequeue());
            omittedProgress = 0;
            batch = output.ToString();
            latest = latestProgress;
        }
        AppendLog(batch);
        if (!pauseRequested) result.Text = latest;
    }

    private static RichTextBox CreateTerminal()
    {
        return new RichTextBox {
            ReadOnly = true, WordWrap = false, ScrollBars = RichTextBoxScrollBars.Both,
            BackColor = Color.FromArgb(23, 28, 34), ForeColor = Color.FromArgb(219, 234, 223),
            Font = new Font("Consolas", 9), DetectUrls = false, HideSelection = false,
            AccessibleName = "FTP işlem günlüğü"
        };
    }

    private void ShowExpandedLog()
    {
        FlushProgress();
        if (logWindow != null)
        {
            if (logWindow.WindowState == FormWindowState.Minimized)
                logWindow.WindowState = FormWindowState.Normal;
            logWindow.Activate();
            return;
        }
        var area = Screen.FromControl(this).WorkingArea;
        logWindow = new Form { Text = logTitle.Text, StartPosition = FormStartPosition.CenterParent,
            ClientSize = new Size(Math.Min(950, area.Width - 60), Math.Min(560, area.Height - 60)),
            MinimumSize = new Size(480, 300), ShowInTaskbar = false, MinimizeBox = false };
        expandedTerminal = CreateTerminal();
        expandedTerminal.Dock = DockStyle.Fill;
        expandedTerminal.Text = terminal.Text;
        logWindow.Controls.Add(expandedTerminal);
        logWindow.FormClosed += delegate { expandedTerminal = null; logWindow = null; };
        logWindow.Show(this);
        expandedTerminal.SelectionStart = expandedTerminal.TextLength;
        expandedTerminal.ScrollToCaret();
    }

    private void AppendLog(string text)
    {
        if (AppendLogTo(terminal, text) && !logTruncated)
        {
            logTruncated = true;
            logTitle.Text = "FTP günlüğü · eski satırlar kaldırıldı";
            if (logWindow != null) logWindow.Text = logTitle.Text;
        }
        if (expandedTerminal != null) AppendLogTo(expandedTerminal, text);
    }

    private static bool AppendLogTo(RichTextBox terminal, string text)
    {
        terminal.AppendText(text);
        // Keep a useful tail, even for huge site inventories or long-running transfers.
        int remove = 0;
        int line = terminal.GetLineFromCharIndex(terminal.TextLength);
        if (line > RetainedLogLines)
            remove = terminal.GetFirstCharIndexFromLine(line - RetainedLogLines);
        if (terminal.TextLength - remove > RetainedLogCharacters)
        {
            int at = terminal.GetLineFromCharIndex(terminal.TextLength - RetainedLogCharacters);
            int next = terminal.GetFirstCharIndexFromLine(at + 1);
            remove = Math.Max(remove, next >= 0 ? next : terminal.TextLength - RetainedLogCharacters);
        }
        if (remove > 0)
        {
            terminal.Select(0, remove);
            terminal.SelectedText = "";
        }
        terminal.SelectionStart = terminal.TextLength;
        terminal.SelectionLength = 0;
        terminal.ScrollToCaret();
        return remove > 0;
    }

    private Dictionary<string, object> Execute(Dictionary<string, object> input)
    {
        return ExecuteTransfer(package, input, QueueProgress, true);
    }

    internal static Dictionary<string, object> ExecuteTransfer(string package, Dictionary<string, object> input, Action<string> progress, bool allStatuses = false)
    {
        var php = Path.Combine(package, "php", "php.exe");
        var config = Path.Combine(package, "php", "rust-web-server.ini");
        string arguments = "-c " + Q(config) + " -d " + Q("extension_dir=" + Path.Combine(package, "php", "ext"))
            + " " + Q(Path.Combine(package, "ftp-transfer.php"));
        var start = new ProcessStartInfo(php, arguments) { UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardInput = true, RedirectStandardOutput = true, RedirectStandardError = true,
            StandardOutputEncoding = Encoding.UTF8, StandardErrorEncoding = Encoding.UTF8 };
        var runtimeTemp = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "Rust Web Server Advanced", "runtime-temp");
        Directory.CreateDirectory(runtimeTemp);
        start.EnvironmentVariables["TEMP"] = runtimeTemp;
        start.EnvironmentVariables["TMP"] = runtimeTemp;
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
                        if (allStatuses || now - lastUpdate >= 150)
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

