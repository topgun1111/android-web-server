using System;
using System.Collections.Generic;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows.Forms;

// Motorun `AWS_BOT=<ad> <ip> <site> <kod> <yol>` satırı ve ziyaretin gerçekten Google'dan gelip gelmediği.
// Google'ın önerdiği yol: IP'nin adı *.googlebot.com olmalı ve o ad aynı IP'ye çözülmeli.
internal sealed class GoogleVisit
{
    internal const int Keep = 200;
    internal string Bot, Site, Page;
    internal int Status;
    internal IPAddress Address; // kaydedilmez
    internal DateTime At = DateTime.UtcNow;

    internal static GoogleVisit Parse(string line)
    {
        var match = Regex.Match(line, @"AWS_BOT=(Googlebot|Google-InspectionTool) ([0-9a-fA-F.:]{3,45}) ([A-Za-z0-9.-]{1,253}) ([0-9]{3}) (/[!-~]{0,200})\s*\z");
        IPAddress address;
        if (!match.Success || !IPAddress.TryParse(match.Groups[2].Value, out address)) return null;
        return new GoogleVisit { Bot = match.Groups[1].Value, Address = address, Site = match.Groups[3].Value,
            Status = int.Parse(match.Groups[4].Value, CultureInfo.InvariantCulture), Page = match.Groups[5].Value };
    }

    // Dosya satırı: tarih, bot, site, kod, sayfa (sekmeyle ayrılır; IP yok).
    internal string Save()
    {
        return string.Join("\t", At.ToString("o", CultureInfo.InvariantCulture), Bot, Site, Status.ToString(CultureInfo.InvariantCulture), Page);
    }

    internal static GoogleVisit Load(string line)
    {
        var parts = line.Split('\t');
        DateTime at;
        int status;
        if (parts.Length != 5 || !int.TryParse(parts[3], NumberStyles.None, CultureInfo.InvariantCulture, out status)
            || !DateTime.TryParse(parts[0], CultureInfo.InvariantCulture, DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out at)) return null;
        return new GoogleVisit { At = at, Bot = parts[1], Site = parts[2], Status = status, Page = parts[4] };
    }

    internal static List<GoogleVisit> Read(string file)
    {
        try { return File.ReadAllLines(file, Encoding.UTF8).Select(Load).Where(v => v != null).ToList(); }
        catch (IOException) { return new List<GoogleVisit>(); }
        catch (UnauthorizedAccessException) { return new List<GoogleVisit>(); }
    }

    internal static void Append(string file, GoogleVisit visit)
    {
        var all = Read(file);
        all.Add(visit);
        Directory.CreateDirectory(Path.GetDirectoryName(file));
        File.WriteAllLines(file, all.Skip(Math.Max(0, all.Count - Keep)).Select(v => v.Save()), new UTF8Encoding(false));
    }

    internal static string Purpose(string bot)
    {
        return bot == "Googlebot" ? "Google Arama için sayfaları okuyan bot"
            : "Search Console'da elle istenen canlı deneme";
    }

    internal static string Result(int status)
    {
        if (status == 304 || status >= 200 && status < 300) return "Açıldı";
        if (status >= 300 && status < 400) return "Yönlendirildi";
        if (status == 404) return "Sayfa yok";
        return status >= 500 ? "Sunucu hatası" : "Açılmadı";
    }

    internal static string Describe(IList<GoogleVisit> visits, DateTime now)
    {
        if (visits.Count == 0) return "Google botu henüz görülmedi. Yeni bir sitede ilk ziyaret günler sürebilir.";
        var last = visits[visits.Count - 1];
        var day = visits.Where(v => now - v.At < TimeSpan.FromHours(24)).ToList();
        return "Son ziyaret: " + last.At.ToLocalTime().ToString("dd.MM.yyyy HH:mm", CultureInfo.InvariantCulture)
            + Environment.NewLine + "Site: " + (last.Site == "-" ? "bilinmiyor" : last.Site)
            + Environment.NewLine + "Bot: " + last.Bot + " (" + Purpose(last.Bot) + ")"
            + Environment.NewLine + "Son 24 saatte " + day.Count + " istek, " + day.Count(v => v.Status >= 400) + " tanesi açılamadı."
            + Environment.NewLine + "Adres Google'a ait mi diye denetlendi. Ziyaret, sitenin Google'da çıkacağını tek başına göstermez.";
    }

    internal static bool GoogleName(string host)
    {
        return host != null && Regex.IsMatch(host, @"\A[a-z0-9.-]+\.googlebot\.com\.?\z", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
    }

    // Ağ kullanır; arayüz iş parçacığında çağrılmaz.
    internal bool Verified()
    {
        try
        {
            var host = Dns.GetHostEntry(Address).HostName;
            return GoogleName(host) && Dns.GetHostAddresses(host).Any(back => back.Equals(Address));
        }
        catch (SocketException) { return false; }
        catch (ArgumentException) { return false; }
    }
}

// Kendiliğinden açılırken odağı (ör. derste açık olan oyunu) almaz.
internal sealed class GoogleVisitWindow : Form
{
    private readonly TextBox summary = new TextBox { Multiline = true, ReadOnly = true, Dock = DockStyle.Top, Height = 118, TabStop = false };
    private readonly ListView pages = new ListView { View = View.Details, FullRowSelect = true, Dock = DockStyle.Fill };
    private readonly string file;

    internal GoogleVisitWindow(string file, Icon icon)
    {
        this.file = file;
        Text = "Google botu";
        Icon = icon;
        Font = new Font("Segoe UI", 10);
        StartPosition = FormStartPosition.CenterScreen;
        ClientSize = new Size(720, 440);
        MinimumSize = new Size(480, 320);
        pages.Columns.Add("Saat", 120);
        pages.Columns.Add("Site", 170);
        pages.Columns.Add("Sayfa", 270);
        pages.Columns.Add("Sonuç", 130);
        Controls.Add(pages);
        Controls.Add(summary);
        Reload();
    }

    protected override bool ShowWithoutActivation { get { return true; } }

    internal void Reload()
    {
        var visits = GoogleVisit.Read(file);
        summary.Text = GoogleVisit.Describe(visits, DateTime.UtcNow);
        pages.BeginUpdate();
        pages.Items.Clear();
        foreach (var visit in Enumerable.Reverse(visits))
            pages.Items.Add(new ListViewItem(new[] { visit.At.ToLocalTime().ToString("dd.MM HH:mm:ss", CultureInfo.InvariantCulture),
                visit.Site, visit.Page, GoogleVisit.Result(visit.Status) + " (" + visit.Status + ")" }));
        pages.EndUpdate();
    }
}

internal sealed partial class ServerWindow
{
    // Yalnız arayüz iş parçacığında kullanılır.
    private readonly Queue<GoogleVisit> visitQueue = new Queue<GoogleVisit>();
    private readonly Dictionary<IPAddress, KeyValuePair<bool, DateTime>> visitAddresses = new Dictionary<IPAddress, KeyValuePair<bool, DateTime>>();
    private bool checkingVisits;
    private GoogleVisitWindow visitWindow;

    private static string GoogleVisitFile { get { return Path.Combine(StateDirectory, "google-visits.txt"); } }

    // Arka plan iş parçacığından gelir; true dönerse satır işlendi demektir.
    private bool HandleBotLine(string line)
    {
        if (line.IndexOf("AWS_BOT=", StringComparison.Ordinal) < 0) return false;
        var visit = GoogleVisit.Parse(line);
        if (visit == null || IsDisposed || !IsHandleCreated) return true;
        try
        {
            BeginInvoke((Action)(() => {
                if (visitQueue.Count >= 200) return; // sahte bot seli belleği doldurmasın
                visitQueue.Enqueue(visit);
                CheckGoogleVisits();
            }));
        }
        catch (InvalidOperationException) { } // pencere kapanıyor
        return true;
    }

    private async void CheckGoogleVisits()
    {
        if (checkingVisits) return;
        checkingVisits = true;
        try
        {
            while (visitQueue.Count > 0 && !IsDisposed)
            {
                var visit = visitQueue.Dequeue();
                KeyValuePair<bool, DateTime> known;
                if (!visitAddresses.TryGetValue(visit.Address, out known) || DateTime.UtcNow - known.Value > TimeSpan.FromHours(1))
                {
                    var real = await Task.Run(() => visit.Verified());
                    if (visitAddresses.Count >= 256) visitAddresses.Clear();
                    known = new KeyValuePair<bool, DateTime>(real, DateTime.UtcNow);
                    visitAddresses[visit.Address] = known;
                }
                if (!known.Key || IsDisposed) continue;
                try { SaveGoogleVisit(visit); }
                catch (IOException) { }
                catch (UnauthorizedAccessException) { }
                catch (System.Security.SecurityException) { }
            }
        }
        finally { checkingVisits = false; }
    }

    private void SaveGoogleVisit(GoogleVisit visit)
    {
        // Her site için günde en çok bir kez pencere açılır; açık pencere her istekte yenilenir.
        var first = !GoogleVisit.Read(GoogleVisitFile).Any(v => v.Site == visit.Site && v.At <= visit.At && visit.At - v.At < TimeSpan.FromHours(24));
        GoogleVisit.Append(GoogleVisitFile, visit);
        if (visitWindow != null && !visitWindow.IsDisposed) visitWindow.Reload();
        if (!first) return;
        var site = visit.Site == "-" ? "siteniz" : visit.Site;
        Record("Google botu siteyi ziyaret etti: " + site);
        ShowNotice("Google botu geldi: " + site + " taranıyor.");
        ShowGoogleVisits();
    }

    private void ShowGoogleVisits()
    {
        if (visitWindow == null || visitWindow.IsDisposed) visitWindow = new GoogleVisitWindow(GoogleVisitFile, Icon);
        else visitWindow.Reload();
        if (visitWindow.WindowState == FormWindowState.Minimized) visitWindow.WindowState = FormWindowState.Normal;
        visitWindow.Show();
        visitWindow.BringToFront();
    }

    // Bildirim balonu için tepsi simgesi görünür olmalı; ana pencere açıksa simge kısa süre gösterilir.
    private async void ShowNotice(string text)
    {
        if (tray == null) return;
        tray.Visible = true;
        tray.ShowBalloonTip(10000, "Rust Web Server Advanced", text, ToolTipIcon.Info);
        await Task.Delay(15000);
        if (!IsDisposed && Visible) tray.Visible = false;
    }
}
