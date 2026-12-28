using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Threading.Tasks;

// P5.3: ek siteler. Her site KENDİ çalıştırıcı sürecidir (kendi portu, php-cgi işçileri, durum/veritabanı/oturum klasörleri);
// biri çökse ya da dursa diğerleri etkilenmez. Ana site (id `main`) buradan YÖNETİLMEZ, Hosting/Program.cs yönetir.
// Süreç ölürse (masaüstü uygulaması çökse bile) stdin kapanır ve çalıştırıcı düzenli kapanır; PHP işçilerini
// çalıştırıcının kendi Job Object'i temizler. Tek deneme yapılır; çalıştırıcının kendi bekçisi vardır.
internal sealed class ExtraSites
{
    private sealed class Entry
    {
        public Process Process;
        public string State = "starting"; // starting | ready | degraded | error | stopped
        public string Error = "";
        public string LastLog = "";
        public bool StopRequested;
    }

    private readonly object gate = new object();
    private readonly Dictionary<string, Entry> entries = new Dictionary<string, Entry>();
    private readonly Action<string> record;

    public ExtraSites(Action<string> record) { this.record = record; }

    public bool IsActive(string id)
    {
        lock (gate)
        {
            Entry entry;
            return entries.TryGetValue(id, out entry) && entry.Process != null;
        }
    }

    // Durum kodu ve hata metni (süreç hiç başlatılmadıysa "stopped").
    public string Status(string id, out string error)
    {
        lock (gate)
        {
            Entry entry;
            if (!entries.TryGetValue(id, out entry)) { error = ""; return "stopped"; }
            error = entry.Error;
            return entry.State;
        }
    }

    // Başlatma öncesi hata (port dolu vb.) durum olarak gösterilir.
    public void Fail(string id, string message)
    {
        lock (gate) entries[id] = new Entry { State = "error", Error = message };
    }

    // Tek deneme. Hata olursa durum "error" olur; istisna dışarı sızmaz.
    public void Start(string id, ProcessStartInfo start)
    {
        Stop(id);
        var entry = new Entry();
        lock (gate) entries[id] = entry;
        try
        {
            var process = Process.Start(start);
            lock (gate) entry.Process = process;
            process.EnableRaisingEvents = true;
            process.ErrorDataReceived += delegate(object sender, DataReceivedEventArgs line) {
                if (line.Data == null || line.Data.Contains("AWS_BOT=")) return; // Google uyarısı yalnız ana sitede
                var marker = line.Data.IndexOf("AWS_STATE=", StringComparison.Ordinal);
                lock (gate)
                {
                    if (marker < 0) { entry.LastLog = line.Data; return; }
                    var text = line.Data.Substring(marker + 10).Trim();
                    var state = text.Split(' ')[0];
                    if (entry.StopRequested || entry.State == "error") return;
                    if (state == "READY") entry.State = "ready";
                    else if (state == "DEGRADED") entry.State = "degraded";
                    else if (state == "STARTING") entry.State = "starting";
                }
            };
            process.Exited += delegate {
                int code = -1;
                try { code = process.ExitCode; } catch (Exception) { }
                lock (gate)
                {
                    if (entry.StopRequested) { entry.State = "stopped"; return; }
                    entry.State = "error";
                    entry.Error = "Site kapandı (çıkış kodu " + code + ")"
                        + (string.IsNullOrWhiteSpace(entry.LastLog) ? "" : ": " + entry.LastLog);
                }
                record("Ek site beklenmedik kapandı: " + id + " (kod " + code + ")");
            };
            process.BeginErrorReadLine();
            record("Ek site başlatıldı: " + id);
        }
        catch (Exception error)
        {
            lock (gate) { entry.State = "error"; entry.Error = error.Message; }
            record("Ek site başlatılamadı: " + id);
        }
    }

    public void Stop(string id)
    {
        Entry entry;
        lock (gate)
        {
            if (!entries.TryGetValue(id, out entry)) return;
            entries.Remove(id);
        }
        Terminate(new[] { entry });
        record("Ek site durduruldu: " + id);
    }

    public void StopAll()
    {
        List<Entry> all;
        lock (gate)
        {
            all = entries.Values.ToList();
            entries.Clear();
        }
        if (all.Count == 0) return;
        Terminate(all);
        record("Ek siteler durduruldu");
    }

    // stdin'i kapatmak çalıştırıcıdan düzenli kapanış ister (ana sitedeki gibi); olmazsa süreç öldürülür.
    // Süreç ölünce çalıştırıcının Job Object'i php-cgi işçilerini de kapatır.
    private void Terminate(IList<Entry> list)
    {
        var live = new List<Process>();
        foreach (var entry in list)
        {
            lock (gate) entry.StopRequested = true;
            if (entry.Process == null) continue;
            live.Add(entry.Process);
            try { entry.Process.StandardInput.Close(); } catch (Exception) { }
        }
        Task.WaitAll(live.Select(p => Task.Run(() => {
            try
            {
                if (!p.WaitForExit(5000)) { p.Kill(); p.WaitForExit(2000); }
            }
            catch (InvalidOperationException) { }
            catch (System.ComponentModel.Win32Exception) { }
            finally { try { p.Dispose(); } catch (Exception) { } }
        })).ToArray());
    }
}
