using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Text;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;

// P3.4 İzleme penceresi. Sayılar çalıştırıcının yazdığı telemetry.json dosyasından gelir (ağ uç noktası yok);
// günlük sorgusu ve dışa aktarma çalıştırıcının test edilmiş `--logs` komutuyla yapılır (maskeleme orada).
// Pencere kapalıyken ya da küçültülmüşken yoklama durur; sistem tepsisi bu pencereden bağımsız çalışmaya devam eder.
internal sealed partial class ServerWindow
{
    private const int StaleSeconds = 15;
    private const int LogPage = 100;
    private const int MaxLogOutput = 512 * 1024;

    private static string StateDirectory
    {
        get
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Rust Web Server Advanced", "monitor");
        }
    }

    private static string RunnerPath { get { return Path.Combine(Package, "web-server-advanced-windows.exe"); } }

    private static string MonitorNumber(Dictionary<string, object> map, string key)
    {
        object value;
        return map.TryGetValue(key, out value) && value != null
            ? Convert.ToInt64(value, CultureInfo.InvariantCulture).ToString(CultureInfo.InvariantCulture) : null;
    }

    private static long MonitorLong(Dictionary<string, object> map, string key)
    {
        object value;
        return map.TryGetValue(key, out value) && value != null ? Convert.ToInt64(value, CultureInfo.InvariantCulture) : 0;
    }

    // null = "veri yok"; sıfır ile karıştırılmaz.
    private static string MonitorMs(Dictionary<string, object> stats, string key)
    {
        var number = MonitorNumber(stats, key);
        return number == null ? "veri yok" : number + " ms";
    }

    private static string MonitorDuration(long secs)
    {
        if (secs >= 3600) return string.Format(CultureInfo.InvariantCulture, "{0} sa {1:00} dk", secs / 3600, secs % 3600 / 60);
        if (secs >= 60) return string.Format(CultureInfo.InvariantCulture, "{0} dk {1:00} sn", secs / 60, secs % 60);
        return secs + " sn";
    }

    private static string MonitorBytes(long n)
    {
        if (n >= 1L << 30) return (n / (double)(1L << 30)).ToString("0.0", CultureInfo.InvariantCulture) + " GB";
        if (n >= 1L << 20) return (n / (double)(1L << 20)).ToString("0.0", CultureInfo.InvariantCulture) + " MB";
        if (n >= 1L << 10) return (n / (double)(1L << 10)).ToString("0.0", CultureInfo.InvariantCulture) + " KB";
        return n + " B";
    }

    internal static string DescribeTelemetry(string json)
    {
        var root = (Dictionary<string, object>)new JavaScriptSerializer { MaxJsonLength = 65536, RecursionLimit = 10 }.DeserializeObject(json);
        var stats = (Dictionary<string, object>)root["stats"];
        var status = (Dictionary<string, object>)stats["status"];
        var kind = (Dictionary<string, object>)stats["kind"];
        long age = (long)(DateTime.UtcNow - new DateTime(1970, 1, 1, 0, 0, 0, DateTimeKind.Utc)).TotalSeconds - MonitorLong(root, "written_unix");
        bool running = root.ContainsKey("running") && root["running"] is bool && (bool)root["running"];
        var text = new StringBuilder();
        if (!running) text.AppendLine("Sunucu durdu; son değerler gösteriliyor.").AppendLine();
        else if (age > StaleSeconds) text.AppendLine("Veri eski (" + age + " sn): sunucu yanıt vermiyor olabilir.").AppendLine();
        var reason = root.ContainsKey("state_reason") ? Convert.ToString(root["state_reason"]) : "";
        text.Append("Durum: ").Append(root.ContainsKey("state") ? Convert.ToString(root["state"]) : "?");
        if (!string.IsNullOrEmpty(reason)) text.Append(" (").Append(reason).Append(')');
        text.AppendLine();
        text.AppendLine("Çalışma süresi: " + MonitorDuration(MonitorLong(stats, "uptime_secs")));
        text.AppendLine("Aktif istek: " + MonitorLong(stats, "active_requests") + " · Toplam: " + MonitorLong(stats, "requests_finished"));
        text.AppendLine("Yanıt: 2xx " + MonitorLong(status, "2xx") + " · 3xx " + MonitorLong(status, "3xx")
            + " · 4xx " + MonitorLong(status, "4xx") + " · 5xx " + MonitorLong(status, "5xx"));
        text.AppendLine("Tür: statik " + MonitorLong(kind, "static") + " · php " + MonitorLong(kind, "php")
            + " · portal " + MonitorLong(kind, "portal") + " · diğer " + MonitorLong(kind, "other"));
        text.AppendLine("İptal edilen: " + MonitorLong(stats, "aborted") + " · Yavaş (≥1 sn): " + MonitorLong(stats, "slow"));
        text.AppendLine("Gecikme (son " + MonitorLong(stats, "window_secs") + " sn, " + MonitorLong(stats, "window_requests")
            + " istek): p50 " + MonitorMs(stats, "p50_ms") + " · p95 " + MonitorMs(stats, "p95_ms"));
        text.AppendLine("Gövde (sıkıştırma sonrası, motorun teslim ettiği): " + MonitorBytes(MonitorLong(stats, "body_bytes_handed")));
        if (MonitorLong(stats, "dropped_samples") > 0) text.AppendLine("Atlanan ölçüm: " + MonitorLong(stats, "dropped_samples"));
        var logs = root.ContainsKey("logs") ? root["logs"] as Dictionary<string, object> : null;
        text.AppendLine("Son Google botu: " + LastGoogleVisit());
        if (logs == null) text.AppendLine("Günlük: kapalı");
        else if (logs.ContainsKey("degraded") && logs["degraded"] is bool && (bool)logs["degraded"])
            text.AppendLine("Günlük: YAZILAMIYOR (disk dolu ya da klasör erişilemiyor), hata sayısı " + MonitorLong(logs, "write_errors"));
        else
            text.AppendLine("Günlük: çalışıyor" + (MonitorLong(logs, "dropped") > 0 ? " · atlanan satır " + MonitorLong(logs, "dropped") : ""));
        text.AppendLine().Append("İstek sayıları gerçek yol, çerez ya da IP içermez. Pencere kapanınca yenileme durur.");
        return text.ToString();
    }

    private static string ReadTelemetryText()
    {
        try
        {
            var path = Path.Combine(StateDirectory, "telemetry.json");
            if (!File.Exists(path)) return "Veri yok: sunucu henüz başlatılmadı ya da izleme kapalı.";
            string json;
            using (var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
            using (var reader = new StreamReader(stream, Encoding.UTF8))
                json = reader.ReadToEnd();
            return DescribeTelemetry(json);
        }
        catch (Exception) { return "Veri okunamadı."; }
    }

    // Çalıştırıcının --logs komutu; çıktıyı en çok MaxLogOutput bayt okur. Arayüz iş parçacığında ÇAĞRILMAZ.
    private static string RunLogs(params string[] arguments)
    {
        var start = new ProcessStartInfo(RunnerPath) { UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardInput = true, StandardOutputEncoding = Encoding.UTF8 };
        start.Arguments = "--logs " + Quote(StateDirectory) + " " + string.Join(" ", arguments);
        using (var process = Process.Start(start))
        {
            process.StandardInput.Close();
            var buffer = new char[8192];
            var text = new StringBuilder();
            int read;
            while ((read = process.StandardOutput.Read(buffer, 0, buffer.Length)) > 0)
                if (text.Length < MaxLogOutput) text.Append(buffer, 0, Math.Min(read, MaxLogOutput - text.Length));
            process.WaitForExit();
            if (process.ExitCode != 0) throw new IOException("Günlük komutu başarısız.");
            return text.ToString();
        }
    }

    private void ShowMonitor()
    {
        var form = new Form { Text = "İzleme", Width = 700, Height = 470, StartPosition = FormStartPosition.CenterParent,
            ShowInTaskbar = false, MinimizeBox = true };
        var body = new TextBox { Multiline = true, ReadOnly = true, Dock = DockStyle.Fill, ScrollBars = ScrollBars.Vertical,
            Font = new Font("Consolas", 10), Text = "Yükleniyor…" };
        var bar = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 42, FlowDirection = FlowDirection.LeftToRight };
        var logs = new Button { Text = "Günlükler…", Width = 120, Height = 32 };
        var export = new Button { Text = "Dışa aktar…", Width = 120, Height = 32 };
        var close = new Button { Text = "Kapat", Width = 100, Height = 32 };
        bar.Controls.Add(logs);
        bar.Controls.Add(export);
        bar.Controls.Add(close);
        form.Controls.Add(body);
        form.Controls.Add(bar);
        var refreshing = false;
        var timer = new Timer { Interval = 2000 };
        Action refresh = async delegate
        {
            if (refreshing || form.IsDisposed || form.WindowState == FormWindowState.Minimized) return;
            refreshing = true;
            try
            {
                var text = await Task.Run(() => ReadTelemetryText());
                if (!form.IsDisposed) body.Text = text;
            }
            finally { refreshing = false; }
        };
        timer.Tick += delegate { refresh(); };
        close.Click += delegate { form.Close(); };
        logs.Click += delegate { ShowMonitorLogs(form); };
        export.Click += async delegate { await ExportMonitorLogs(form); };
        form.FormClosed += delegate { timer.Stop(); timer.Dispose(); };
        refresh();
        timer.Start();
        form.ShowDialog(this);
    }

    private async Task ExportMonitorLogs(IWin32Window owner)
    {
        using (var dialog = new SaveFileDialog { FileName = "rust-web-server-gunlukler.txt", Filter = "Metin dosyası|*.txt" })
        {
            if (dialog.ShowDialog(owner) != DialogResult.OK) return;
            var target = dialog.FileName;
            try
            {
                await Task.Run(() =>
                {
                    var start = new ProcessStartInfo(RunnerPath) { UseShellExecute = false, CreateNoWindow = true,
                        RedirectStandardOutput = true, RedirectStandardInput = true };
                    start.Arguments = "--logs " + Quote(StateDirectory) + " export both";
                    using (var process = Process.Start(start))
                    using (var output = new FileStream(target, FileMode.Create, FileAccess.Write))
                    {
                        process.StandardInput.Close();
                        process.StandardOutput.BaseStream.CopyTo(output);
                        process.WaitForExit();
                        if (process.ExitCode != 0) throw new IOException("Dışa aktarma başarısız.");
                    }
                });
                MessageBox.Show(owner, "Günlükler kaydedildi (gizli değerler maskelendi).", "İzleme");
            }
            catch (Exception) { MessageBox.Show(owner, "Günlükler dışa aktarılamadı.", "İzleme", MessageBoxButtons.OK, MessageBoxIcon.Warning); }
        }
    }

    private void ShowMonitorLogs(IWin32Window owner)
    {
        using (var form = new Form { Text = "Günlükler (en yeni " + LogPage + ")", Width = 820, Height = 480,
            StartPosition = FormStartPosition.CenterParent, ShowInTaskbar = false })
        {
            var body = new TextBox { Multiline = true, ReadOnly = true, Dock = DockStyle.Fill, ScrollBars = ScrollBars.Both,
                WordWrap = false, Font = new Font("Consolas", 9) };
            var bar = new FlowLayoutPanel { Dock = DockStyle.Top, Height = 40, FlowDirection = FlowDirection.LeftToRight };
            var category = "access";
            var status = "0";
            var skip = 0;
            Func<Task> reload = async delegate
            {
                body.Text = "Yükleniyor…";
                var c = category;
                var s = status;
                var offset = skip;
                try
                {
                    var text = await Task.Run(() => RunLogs("tail", c, "--skip", offset.ToString(CultureInfo.InvariantCulture),
                        "--limit", LogPage.ToString(CultureInfo.InvariantCulture), "--min-status", s));
                    body.Text = text.Length == 0 ? "Kayıt yok."
                        : (c == "access" ? "UTC zaman\tkimlik\työntem\ttür\tdurum\tbayt\tms\tsonuç\r\n" : "") + text.Replace("\n", "\r\n");
                }
                catch (Exception) { body.Text = "Günlükler okunamadı."; }
            };
            Action<string, string, string> filter = (name, cat, minStatus) =>
            {
                var button = new Button { Text = name, Width = 90, Height = 30 };
                button.Click += async delegate { category = cat; status = minStatus; skip = 0; await reload(); };
                bar.Controls.Add(button);
            };
            filter("Tümü", "access", "0");
            filter("Hatalar", "access", "400");
            filter("5xx", "access", "500");
            filter("Servis", "service", "0");
            var older = new Button { Text = "Daha eski", Width = 90, Height = 30 };
            older.Click += async delegate { skip += LogPage; await reload(); };
            var clear = new Button { Text = "Sil…", Width = 70, Height = 30 };
            clear.Click += async delegate
            {
                if (MessageBox.Show(form, "Tüm istek ve servis günlükleri silinir. Bu geri alınamaz. FTP işlem günlüğü etkilenmez.",
                        "Günlükleri sil", MessageBoxButtons.OKCancel, MessageBoxIcon.Warning) != DialogResult.OK) return;
                try { await Task.Run(() => RunLogs("clear")); }
                catch (Exception) { MessageBox.Show(form, "Günlükler silinemedi.", "İzleme"); }
                skip = 0;
                await reload();
            };
            bar.Controls.Add(older);
            bar.Controls.Add(clear);
            form.Controls.Add(body);
            form.Controls.Add(bar);
            bar.SendToBack();
            body.BringToFront();
            form.Shown += async delegate { await reload(); };
            form.ShowDialog(owner);
        }
    }
}
