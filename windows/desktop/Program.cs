using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Net.Http;
using System.Threading.Tasks;
using System.Windows.Forms;

internal sealed partial class ServerWindow : Form
{
    private static readonly Color Ink = Color.FromArgb(20, 35, 50);
    private static readonly Color Muted = Color.FromArgb(73, 91, 109);
    private static readonly Color Accent = Color.FromArgb(124, 58, 237);
    private static readonly Color Canvas = Color.FromArgb(239, 244, 248);
    private static readonly string Package = AppDomain.CurrentDomain.BaseDirectory;
    private const int DefaultPort = 8090;
    private const string InstanceMutex = @"Local\RustWebServerAdvanced-7A2902EE-1F0D-450C-B42E-69B474ED622A";
    private readonly TextBox site = new TextBox { Name = "SiteFolder" };
    private readonly NumericUpDown port = new NumericUpDown { Name = "Port", Minimum = 1024, Maximum = 65535, Value = DefaultPort };
    private readonly Button browse = new Button();
    private readonly Button toggle = new Button { Name = "ServerToggle" };
    private readonly Button open = new Button { Name = "OpenBrowser" };
    private readonly Label status = new Label { Name = "ServerStatus" };
    private readonly Label address = new Label();
    private readonly Timer monitor = new Timer { Interval = 400 };
    private readonly HttpClient http = new HttpClient(new HttpClientHandler { UseProxy = false, AllowAutoRedirect = false })
        { Timeout = TimeSpan.FromMilliseconds(600) };
    private Process server;
    private volatile string lastLog;
    private bool changing;
    private bool ready;
    private bool probing;
    private DateTime startupDeadline;

    [STAThread]
    private static void Main()
    {
        bool createdNew;
        using (var instance = new System.Threading.Mutex(false, InstanceMutex, out createdNew))
        {
            if (!createdNew) return;
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);
            Application.Run(new ServerWindow());
        }
    }

    private ServerWindow()
    {
        Text = "Rust Web Server Advanced";
        Icon = System.Drawing.Icon.ExtractAssociatedIcon(Application.ExecutablePath);
        StartPosition = FormStartPosition.CenterScreen;
        AutoScaleMode = AutoScaleMode.Dpi;
        Font = new Font("Segoe UI", 10);
        ForeColor = Ink;
        BackColor = Canvas;
        ClientSize = new Size(640, 420);
        MinimumSize = new Size(580, 430);

        var header = new Panel { Top = 24, Width = 640, Height = 102, BackColor = Ink,
            Anchor = AnchorStyles.Top | AnchorStyles.Left | AnchorStyles.Right };
        header.Controls.Add(MakeLabel("Rust Web Server Advanced", 28, 16, 540, 43, 25, Color.White, true));
        header.Controls.Add(MakeLabel("Yerel PHP sunucusu", 30, 64, 540, 25, 10, Color.FromArgb(188, 211, 222), false));

        var card = new Panel { Left = 28, Top = 148, Width = 584, Height = 236, BackColor = Color.White,
            Anchor = AnchorStyles.Top | AnchorStyles.Left | AnchorStyles.Right };
        card.Controls.Add(MakeLabel("Site klasörü", 20, 16, 260, 25, 10, Ink, true));
        site.SetBounds(20, 48, 412, 29);
        site.Anchor = AnchorStyles.Top | AnchorStyles.Left | AnchorStyles.Right;
        StyleButton(browse, "Klasör seç", new Rectangle(444, 44, 120, 34), false);
        browse.Anchor = AnchorStyles.Top | AnchorStyles.Right;
        browse.Click += delegate {
            using (var dialog = new FolderBrowserDialog { Description = "PHP sitenizin klasörünü seçin", ShowNewFolderButton = false })
            {
                if (Directory.Exists(site.Text)) dialog.SelectedPath = site.Text;
                if (dialog.ShowDialog(this) == DialogResult.OK) site.Text = dialog.SelectedPath;
            }
        };
        card.Controls.Add(MakeLabel("Bağlantı noktası", 20, 91, 150, 25, 10, Ink, true));
        port.SetBounds(20, 121, 110, 29);
        port.AccessibleName = "Bağlantı noktası";
        status.SetBounds(155, 91, 409, 24);
        status.Font = new Font("Segoe UI Semibold", 10);
        address.SetBounds(155, 119, 409, 27);
        address.ForeColor = Muted;
        address.Anchor |= AnchorStyles.Right;
        port.ValueChanged += delegate { UpdateControls(); };
        StyleButton(toggle, "Sunucuyu başlat", new Rectangle(20, 173, 170, 40), true);
        StyleButton(open, "Tarayıcıda aç", new Rectangle(204, 173, 154, 40), false);
        toggle.Click += async delegate {
            if (restartPending && server == null) CancelRestart();
            else if (server == null) StartServer();
            else await StopServer();
        };
        open.Click += delegate {
            try { Process.Start(new ProcessStartInfo(Url) { UseShellExecute = true }); }
            catch (Exception error) { ShowError(error.Message); }
        };
        card.Controls.AddRange(new Control[] { site, browse, port, status, address, toggle, open });
        site.AccessibleName = "Site klasörü";
        Controls.Add(card);
        Controls.Add(header);

        monitor.Tick += async delegate { await CheckServer(); };
        FormClosing += CloseWindow;
        FormClosed += delegate { restartPending = false; SaveSettings(); };
        AddWorkspaceMenu();
        AddHostingMenu();
        AddSitesHooks();
        AddBackupHooks();
        AddPortableSettingsMenu();
        AddUpdateMenu();
        UpdateControls();
    }

    private string Url { get { return "http://127.0.0.1:" + port.Value + "/"; } }

    private static Label MakeLabel(string text, int x, int y, int width, int height, float size, Color color, bool bold)
    {
        var label = new Label { Text = text, ForeColor = color,
            Font = new Font(bold ? "Segoe UI Semibold" : "Segoe UI", size) };
        label.SetBounds(x, y, width, height);
        return label;
    }

    private static void StyleButton(Button button, string text, Rectangle bounds, bool primary)
    {
        button.Text = text;
        button.Bounds = bounds;
        button.FlatStyle = FlatStyle.Flat;
        button.FlatAppearance.BorderColor = primary ? Accent : Color.FromArgb(185, 200, 212);
        button.BackColor = primary ? Accent : Color.FromArgb(247, 250, 252);
        button.ForeColor = primary ? Color.White : Ink;
        button.UseVisualStyleBackColor = false;
        button.Font = new Font("Segoe UI Semibold", 10);
    }

    private void UpdateControls()
    {
        bool active = server != null || restartPending;
        toggle.Text = active ? "Sunucuyu durdur" : "Sunucuyu başlat";
        toggle.Enabled = !changing;
        browse.Enabled = site.Enabled = port.Enabled = !changing && !active;
        open.Enabled = ready && !changing;
        bool recovering = restartPending || (server != null && degraded);
        status.Text = changing || (server != null && runnerState == "STOPPING") ? "Sunucu durduruluyor…"
            : recovering ? "PHP yeniden başlatılıyor…" : ready ? "Sunucu hazır" :
            server == null ? "Sunucu kapalı" : "PHP başlatılıyor…";
        status.ForeColor = ready && !recovering ? Accent : Ink;
        address.Text = Url;
        if (tray != null) tray.Text = "Rust Web Server Advanced – " + ShortState();
    }

    // restart: bekçinin yeniden başlatması; bağlantı noktası değişmez (tünel aynı adrese bakar).
    private void StartServer(bool restart = false)
    {
        restartPending = false;
        stopRequested = false;
        var folder = site.Text.Trim();
        if (!Directory.Exists(folder))
        {
            ShowError("Önce geçerli bir site klasörü seçin.");
            return;
        }
        try
        {
            port.Value = AvailablePort((int)port.Value, port.Value == DefaultPort && !restart ? 10 : 1,
                useLan.Checked ? System.Net.IPAddress.Any : System.Net.IPAddress.Loopback);
            var root = new DirectoryInfo(folder).FullName;
            var php = Path.Combine(Package, "php", "php.exe");
            var router = Path.Combine(Package, "router.php");
            var start = new ProcessStartInfo(Path.Combine(Package, "web-server-advanced-windows.exe"),
                Quote(php) + " " + Quote(root) + " " + Quote(router) + " " + port.Value + (useLan.Checked ? " --lan" : ""))
            {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardInput = true, RedirectStandardError = true
            };
            // Keep PHP's default temporary/session storage apart from the stable edition.
            var runtimeTemp = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Rust Web Server Advanced", "runtime-temp");
            Directory.CreateDirectory(runtimeTemp);
            // P3: günlük + telemetri klasörü (site klasörünün dışında; çalıştırıcı site içindeyse reddeder).
            start.EnvironmentVariables["RWS_STATE_DIR"] = StateDirectory;
            // P4: SQLite klasörü (site dışında, kullanıcı verisi altında); PHP getenv('RWS_DB_DIR') ile okur.
            Directory.CreateDirectory(DatabaseDirectory);
            start.EnvironmentVariables["RWS_DB_DIR"] = DatabaseDirectory;
            start.EnvironmentVariables["TEMP"] = runtimeTemp;
            start.EnvironmentVariables["TMP"] = runtimeTemp;
            var started = Process.Start(start);
            server = started;
            lastLog = null;
            runnerState = null;
            degraded = false;
            server.ErrorDataReceived += delegate(object sender, DataReceivedEventArgs line) {
                if (line.Data == null || HandleStateLine(started, line.Data) || HandleBotLine(line.Data)) return;
                lastLog = line.Data; // son hata satırı (çıkış kodu 1'de gösterilir)
                var marker = line.Data.IndexOf("[AWS] ", StringComparison.Ordinal);
                if (marker >= 0) Record(line.Data.Substring(marker + 6));
            };
            server.BeginErrorReadLine();
            Record(restart ? "PHP yeniden başlatıldı" : "PHP başlatıldı");
            SaveSettings();
            startupDeadline = DateTime.UtcNow.AddSeconds(12);
            monitor.Start();
            UpdateControls();
        }
        catch (Exception error) { ShowError(error.Message); }
    }

    private static string Quote(string path)
    {
        return "\"" + path + new string('\\', path.Length - path.TrimEnd('\\').Length) + "\"";
    }

    private async Task CheckServer()
    {
        if (server == null || changing || probing) return;
        var current = server;
        if (current.HasExited)
        {
            // Durdur/çıkışta changing=true olduğundan buraya yalnız beklenmedik kapanışta gelinir.
            var message = lastLog;
            var code = current.ExitCode;
            var requested = stopRequested;
            ResetServer();
            if (!requested) HandleUnexpectedExit(code, message);
            return;
        }
        if (ready)
        {
            probing = true;
            try { await CheckTunnel(); }
            finally { probing = false; }
            return;
        }
        probing = true;
        try
        {
            using (var response = await http.GetAsync(Url + "_android_server_check"))
            {
                if (current != server || changing || current.HasExited) return;
                ready = response.IsSuccessStatusCode && response.Headers.Contains("X-Android-Web-Server");
                UpdateControls();
                if (ready) StartExtraSitesAsync(); // ek siteler (varsa); ana siteyi etkilemez
            }
        }
        catch (HttpRequestException) { }
        catch (TaskCanceledException) { }
        finally { probing = false; }
        if (current == server && !changing && !ready && DateTime.UtcNow > startupDeadline)
        {
            await StopServer();
            ShowError("PHP zamanında hazır olmadı. Bağlantı noktasını ve site klasörünü kontrol edin.");
        }
    }

    private async Task StopServer()
    {
        if (server == null || changing) return;
        changing = true;
        stopRequested = true;
        UpdateControls();
        StopTunnel();
        await StopExtraSitesAsync();
        var current = server;
        try
        {
            // Closing stdin requests orderly shutdown from the Rust runner.
            current.StandardInput.Close();
            if (!await Task.Run(() => current.WaitForExit(8000)))
            {
                ShowError("Sunucu henüz kapanmadı. Biraz sonra yeniden deneyin.");
                return;
            }
            ResetServer();
        }
        catch (Exception error) { ShowError(error.Message); }
        finally { changing = false; UpdateControls(); }
    }

    private void ResetServer()
    {
        StopTunnel();
        Record("PHP kapandı");
        try { extras.StopAll(); } catch (Exception) { } // ek siteler ana siteyle birlikte durur
        monitor.Stop();
        server.Dispose();
        server = null;
        lastLog = null;
        ready = false;
        runnerState = null;
        degraded = false;
        UpdateControls();
    }

    private async void CloseWindow(object sender, FormClosingEventArgs args)
    {
        // Closing the window must not interrupt a running or recovering server, even
        // for existing installations that previously stored Tray=0.
        if (!exiting && args.CloseReason == CloseReason.UserClosing
            && (server != null || restartPending || changing || useTray.Checked))
        {
            args.Cancel = true;
            HideToTray();
            return;
        }
        if (changing) { args.Cancel = true; return; }
        // Real exit (including an OS-requested shutdown or update). A follow-up
        // Close after the asynchronous stop must not be intercepted by the tray.
        exiting = true;
        CancelRestart();
        if (server == null) return;
        args.Cancel = true;
        await StopServer();
        if (server == null) BeginInvoke((Action)Close);
        else exiting = false;
    }

    private void ShowError(string text)
    {
        MessageBox.Show(this, string.IsNullOrWhiteSpace(text) ? "PHP işlemi sona erdi." : text,
            "Rust Web Server Advanced", MessageBoxButtons.OK, MessageBoxIcon.Warning);
    }
}
