using System.Security.Cryptography;
using System.Text;
using System.Web.Script.Serialization;
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Threading.Tasks;
using System.Windows.Forms;
using Microsoft.Win32;

internal sealed partial class ServerWindow
{
    private const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string RunValue = "RustWebServerAdvanced";
    private NotifyIcon tray;
    private ToolStripMenuItem useTray, launchAtSignIn, useLan, tunnelToggle;
    private bool exiting;
    private Process tunnel;
    private int tunnelPort;
    private string tunnelAddress;
    private bool tunnelReady;

    private void AddHostingMenu()
    {
        var hosting = new ToolStripMenuItem("Ağ ve çalışma");
        useLan = new ToolStripMenuItem("Yerel ağ erişimi") { CheckOnClick = false };
        useLan.Click += delegate {
            if (!RequireStopped()) return;
            // P2.2: her açılışta düz HTTP uyarısı; varsayılan kapalı kalır.
            if (!useLan.Checked && MessageBox.Show(this,
                    "Yerel ağ erişimi açılınca aynı Wi-Fi/ağdaki herkes bu siteyi açabilir.\n\n"
                    + "Yerel ağdaki trafik şifrelenmez (HTTP). Parola veya öğrenci bilgisi gibi gizli verileri bu yolla paylaşmayın. "
                    + "İnternetten erişim için Cloudflare tüneli (HTTPS) kullanın.\n\n"
                    + "Sunucu başlarken Windows Güvenlik Duvarı \"web-server-advanced-windows.exe\" için izin isteyebilir. "
                    + "Yalnızca özel (ev/okul) ağlara izin verin.\n\nYerel ağ erişimi açılsın mı?",
                    "Yerel ağ erişimi", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
            useLan.Checked = !useLan.Checked;
            SaveSettings();
        };
        hosting.DropDownItems.Add(useLan);
        hosting.DropDownItems.Add("Yerel ağ adreslerini göster", null, delegate { ShowLanAddresses(); });
        tunnelToggle = new ToolStripMenuItem("Cloudflare tünelini aç…");
        tunnelToggle.Click += delegate { if (tunnel == null) ConfigureTunnel(); else StopTunnel(); };
        hosting.DropDownItems.Add(tunnelToggle);
        hosting.DropDownItems.Add("Cloudflare tünel ayarları…", null, delegate { ConfigureTunnel(true); });
        hosting.DropDownItems.Add("HTTPS adresini kopyala", null, delegate {
            if (tunnelReady && !string.IsNullOrEmpty(tunnelAddress)) Clipboard.SetText(tunnelAddress);
            else ShowError("Önce tüneli bağlayın.");
        });
        useTray = new ToolStripMenuItem("Sunucu kapalıyken de sistem tepsisine küçült")
            { CheckOnClick = true, Checked = true };
        useTray.CheckedChanged += delegate { SaveSettings(); };
        hosting.DropDownItems.Add(useTray);
        launchAtSignIn = new ToolStripMenuItem("Windows açılışında çalıştır");
        launchAtSignIn.Click += delegate { SetLaunchAtSignIn(); };
        hosting.DropDownItems.Add(launchAtSignIn);
        hosting.DropDownItems.Add(new ToolStripSeparator());
        hosting.DropDownItems.Add("Çıkış (sunucuyu durdur)", null, delegate { RequestExit(); });
        actions.Items.Add(hosting);

        using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
        {
            if (key != null)
            {
                useLan.Checked = Equals(key.GetValue("Lan"), 1);
                useTray.Checked = Equals(key.GetValue("Tray", 1), 1);
            }
        }
        using (var key = Registry.CurrentUser.OpenSubKey(RunKey))
            launchAtSignIn.Checked = key != null && key.GetValue(RunValue) != null;

        var menu = new ContextMenuStrip();
        menu.Items.Add("Pencereyi aç", null, delegate { RestoreWindow(); });
        menu.Items.Add("Çıkış (sunucuyu durdur)", null, delegate { RequestExit(); });
        tray = new NotifyIcon { Icon = Icon ?? SystemIcons.Application, Text = "Rust Web Server Advanced", ContextMenuStrip = menu };
        tray.DoubleClick += delegate { RestoreWindow(); };
        FormClosed += delegate { StopTunnel(); tray.Dispose(); };
        // Windows açılışı (--tray): yalnızca yerel sunucu başlar; Cloudflare tüneli (internet) asla otomatik açılmaz.
        if (Environment.GetCommandLineArgs().Skip(1).Contains("--tray"))
            Shown += delegate { HideToTray(); if (Directory.Exists(site.Text)) StartServer(); };
    }

    private void SetLaunchAtSignIn()
    {
        try
        {
            using (var key = Registry.CurrentUser.CreateSubKey(RunKey))
            {
                if (launchAtSignIn.Checked) key.DeleteValue(RunValue, false);
                else key.SetValue(RunValue, Quote(Application.ExecutablePath) + " --tray");
                launchAtSignIn.Checked = !launchAtSignIn.Checked;
            }
        }
        catch (Exception error) { ShowError(error.Message); }
    }

    private void RequestExit()
    {
        if (changing)
        {
            ShowError("Sunucu durduruluyor. İşlem bitince tekrar çıkın.");
            return;
        }
        exiting = true;
        Close();
    }

    private void HideToTray()
    {
        tray.Visible = true;
        Hide();
    }

    private void RestoreWindow()
    {
        Show();
        WindowState = FormWindowState.Normal;
        Activate();
        tray.Visible = false;
    }

    private static int AvailablePort(int first, int count, IPAddress address)
    {
        for (int candidate = first; candidate < first + count; candidate++)
        {
            var listener = new TcpListener(address, candidate);
            try
            {
                listener.ExclusiveAddressUse = true;
                listener.Start();
                return ((IPEndPoint)listener.LocalEndpoint).Port;
            }
            catch (SocketException) { }
            finally { listener.Stop(); }
        }
        throw new IOException("Kullanılabilir bağlantı noktası bulunamadı.");
    }

    private void ShowLanAddresses()
    {
        var urls = NetworkInterface.GetAllNetworkInterfaces()
            .Where(n => n.OperationalStatus == OperationalStatus.Up)
            .SelectMany(n => n.GetIPProperties().UnicastAddresses)
            .Select(n => n.Address)
            .Where(a => a.AddressFamily == AddressFamily.InterNetwork && !IPAddress.IsLoopback(a))
            .Distinct().Select(a => "http://" + a + ":" + port.Value + "/").ToArray();
        var message = urls.Length == 0 ? "Etkin IPv4 ağ adresi bulunamadı." : string.Join(Environment.NewLine, urls);
        MessageBox.Show(this, message, useLan.Checked ? "Yerel ağ adresleri" : "Yerel ağ erişimi kapalı");
    }

    private const string TunnelProfileValue = "CloudflareTunnelProfile";

    private void ConfigureTunnel(bool settingsOnly = false)
    {
        if (!settingsOnly && (!ready || changing)) { ShowError("Önce yerel sunucuyu başlatın."); return; }
        using (var dialog = new Form { Text = "Cloudflare tüneli", Width = 540, Height = 285,
            StartPosition = FormStartPosition.CenterParent, FormBorderStyle = FormBorderStyle.FixedDialog,
            ShowInTaskbar = false, MinimizeBox = false })
        {
            string bundled = Path.Combine(Package, "cloudflared.exe");
            var binary = new TextBox { Left = 16, Top = 47, Width = 400, Text = bundled };
            var select = new Button { Left = 423, Top = 45, Width = 80, Text = "Seç…" };
            var address = new TextBox { Left = 16, Top = 104, Width = 487 };
            var token = new TextBox { Left = 16, Top = 160, Width = 487, UseSystemPasswordChar = true };
            var ok = new Button { Left = 385, Top = 197, Width = 118, Text = settingsOnly ? "Kaydet" : "Bağlan", DialogResult = DialogResult.OK };
            var serializer = new JavaScriptSerializer();
            try
            {
                using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
                {
                    var encrypted = key == null ? null : key.GetValue(TunnelProfileValue) as byte[];
                    if (encrypted != null)
                    {
                        var payload = ProtectedData.Unprotect(encrypted, null, DataProtectionScope.CurrentUser);
                        var profile = serializer.Deserialize<string[]>(Encoding.UTF8.GetString(payload));
                        if (profile == null || profile.Length != 3) throw new InvalidDataException();
                        if (!string.IsNullOrEmpty(profile[0])) binary.Text = profile[0];
                        address.Text = profile[1];
                        token.Text = profile[2];
                    }
                }
            }
            catch (Exception error)
            {
                Record("Cloudflare ayarları okunamadı: " + error.GetType().Name);
                ShowError("Kayıtlı Cloudflare ayarları okunamadı. Bilgileri tekrar girin.");
            }
            select.Click += delegate {
                using (var picker = new OpenFileDialog { Filter = "Cloudflared (cloudflared*.exe)|cloudflared*.exe" })
                    if (picker.ShowDialog(dialog) == DialogResult.OK) binary.Text = picker.FileName;
            };
            dialog.Controls.AddRange(new Control[] {
                MakeLabel("Cloudflared yürütülebilir dosyası", 16, 18, 450, 23, 10, Ink, true), binary, select,
                MakeLabel("HTTPS adresi · tünel hedefi " + Url, 16, 76, 480, 23, 10, Ink, true), address,
                MakeLabel("Uzak yönetimli tünel anahtarı", 16, 133, 450, 23, 10, Ink, true), token, ok
            });
            dialog.AcceptButton = ok;
            if (dialog.ShowDialog(this) != DialogResult.OK) return;
            Uri uri;
            if (!File.Exists(binary.Text.Trim()) || !Uri.TryCreate(address.Text.Trim(), UriKind.Absolute, out uri)
                    || uri.Scheme != "https" || !string.IsNullOrEmpty(uri.UserInfo) || string.IsNullOrWhiteSpace(token.Text))
            {
                ShowError("Cloudflared dosyası, HTTPS adresi ve tünel anahtarı gerekli.");
                return;
            }
            try
            {
                string chosenBinary = binary.Text.Trim();
                var profile = new[] { string.Equals(chosenBinary, bundled, StringComparison.OrdinalIgnoreCase)
                    ? "" : chosenBinary, uri.AbsoluteUri, token.Text.Trim() };
                var payload = Encoding.UTF8.GetBytes(serializer.Serialize(profile));
                var encrypted = ProtectedData.Protect(payload, null, DataProtectionScope.CurrentUser);
                using (var key = Registry.CurrentUser.CreateSubKey(RegistryPath))
                    key.SetValue(TunnelProfileValue, encrypted, RegistryValueKind.Binary);
                Record("Cloudflare tünel ayarları kaydedildi");
            }
            catch (Exception error)
            {
                Record("Cloudflare ayarları kaydedilemedi: " + error.GetType().Name);
                ShowError("Cloudflare tünel ayarları kaydedilemedi.");
                return;
            }
            if (settingsOnly) { MessageBox.Show(this, "Cloudflare tünel ayarları kaydedildi.", "Cloudflare"); return; }
            if (MessageBox.Show(this, "Tünel bu siteyi internete açar. Devam etmeden önce Cloudflare Access politikasının siteyi koruduğunu doğrulayın.",
                "İnternet erişimi", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
            try
            {
                tunnelPort = AvailablePort(0, 1, IPAddress.Loopback);
                var start = new ProcessStartInfo(binary.Text.Trim(), "tunnel --no-autoupdate --metrics 127.0.0.1:" + tunnelPort + " run")
                    { UseShellExecute = false, CreateNoWindow = true };
                start.EnvironmentVariables["TUNNEL_TOKEN"] = token.Text.Trim();
                tunnel = Process.Start(start);
                tunnelAddress = uri.AbsoluteUri;
                tunnelToggle.Text = "Cloudflare tünelini kapat";
                Record("Cloudflare tüneli başlatıldı");
            }
            catch (Exception error) { ShowError(error.Message); }
        }
    }

    private async Task CheckTunnel()
    {
        var current = tunnel;
        if (current == null) return;
        if (current.HasExited) { StopTunnel(); return; }
        bool online = false;
        try
        {
            using (var response = await http.GetAsync("http://127.0.0.1:" + tunnelPort + "/ready"))
                online = response.IsSuccessStatusCode;
        }
        catch (System.Net.Http.HttpRequestException) { }
        catch (TaskCanceledException) { }
        if (current != tunnel || online == tunnelReady) return;
        tunnelReady = online;
        Record(online ? "Cloudflare tüneli bağlı" : "Cloudflare tüneli bağlantı bekliyor");
        tunnelToggle.Text = online ? "Cloudflare tünelini kapat (bağlı)" : "Cloudflare tünelini kapat (bekliyor)";
    }

    private void StopTunnel()
    {
        if (tunnel == null) return;
        try
        {
            if (!tunnel.HasExited) tunnel.Kill();
            tunnel.WaitForExit(2000);
        }
        catch (InvalidOperationException) { }
        catch (System.ComponentModel.Win32Exception error) { Record("Tünel kapatılamadı: " + error.NativeErrorCode); }
        finally
        {
            tunnel.Dispose();
            tunnel = null;
            tunnelReady = false;
            tunnelToggle.Text = "Cloudflare tünelini aç…";
            Record("Cloudflare tüneli kapandı");
        }
    }
}
