using System;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows.Forms;

// Motorun `AWS_BOT=<ad> <ip> <site>` satırı ve ziyaretin gerçekten Google'dan gelip gelmediği.
// Google'ın önerdiği yol: IP'nin adı *.googlebot.com olmalı ve o ad aynı IP'ye çözülmeli.
internal sealed class GoogleVisit
{
    internal string Bot, Site;
    internal IPAddress Address;

    internal static GoogleVisit Parse(string line)
    {
        var match = Regex.Match(line, @"AWS_BOT=(Googlebot|Google-InspectionTool) ([0-9a-fA-F.:]{3,45}) ([A-Za-z0-9.-]{1,253})\s*\z");
        IPAddress address;
        if (!match.Success || !IPAddress.TryParse(match.Groups[2].Value, out address)) return null;
        return new GoogleVisit { Bot = match.Groups[1].Value, Address = address, Site = match.Groups[3].Value };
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

internal sealed partial class ServerWindow
{
    private bool checkingVisit;

    private static string GoogleVisitFile { get { return Path.Combine(StateDirectory, "google-visit.txt"); } }

    // İzleme penceresi için son gerçek ziyaret; dosyada yalnız tarih, bot ve site adı durur (IP yok).
    internal static string LastGoogleVisit()
    {
        try
        {
            var parts = File.ReadAllText(GoogleVisitFile, Encoding.UTF8).Trim().Split('|');
            DateTime at;
            if (parts.Length == 3 && DateTime.TryParse(parts[0], CultureInfo.InvariantCulture,
                DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out at))
                return at.ToLocalTime().ToString("dd.MM.yyyy HH:mm", CultureInfo.InvariantCulture) + " · " + parts[2] + " · " + parts[1];
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
        return "henüz görülmedi";
    }

    // Arka plan iş parçacığından gelir; true dönerse satır işlendi demektir.
    private bool HandleBotLine(string line)
    {
        if (line.IndexOf("AWS_BOT=", StringComparison.Ordinal) < 0) return false;
        var visit = GoogleVisit.Parse(line);
        if (visit == null || IsDisposed || !IsHandleCreated) return true;
        try { BeginInvoke((Action)(() => CheckGoogleVisit(visit))); }
        catch (InvalidOperationException) { } // pencere kapanıyor
        return true;
    }

    private async void CheckGoogleVisit(GoogleVisit visit)
    {
        if (checkingVisit) return; // sahte bot seli birden çok sorgu açmasın
        checkingVisit = true;
        try
        {
            if (!await Task.Run(() => visit.Verified()) || IsDisposed) return;
            var now = DateTime.UtcNow;
            DateTime last;
            var known = false;
            using (var key = Microsoft.Win32.Registry.CurrentUser.CreateSubKey(RegistryPath))
            {
                // Her site için günde en çok bir uyarı.
                var name = "GoogleVisit:" + visit.Site.ToLowerInvariant();
                known = DateTime.TryParse(key.GetValue(name) as string, CultureInfo.InvariantCulture,
                    DateTimeStyles.AdjustToUniversal | DateTimeStyles.AssumeUniversal, out last) && now - last < TimeSpan.FromHours(24) && last <= now;
                if (!known) key.SetValue(name, now.ToString("o", CultureInfo.InvariantCulture));
            }
            Directory.CreateDirectory(StateDirectory);
            File.WriteAllText(GoogleVisitFile, now.ToString("o", CultureInfo.InvariantCulture) + "|" + visit.Bot + "|" + visit.Site, Encoding.UTF8);
            if (known) return;
            Record("Google botu siteyi ziyaret etti: " + visit.Site);
            ShowNotice("Google botu geldi: " + (visit.Site == "-" ? "siteniz" : visit.Site) + " taranıyor.");
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
        catch (System.Security.SecurityException) { }
        finally { checkingVisit = false; }
    }

    // Bildirim balonu için tepsi simgesi görünür olmalı; pencere açıksa simge kısa süre gösterilir.
    private async void ShowNotice(string text)
    {
        if (tray == null) return;
        tray.Visible = true;
        tray.ShowBalloonTip(10000, "Rust Web Server Advanced", text, ToolTipIcon.Info);
        await Task.Delay(15000);
        if (!IsDisposed && Visible) tray.Visible = false;
    }
}
