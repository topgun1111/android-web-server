using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Threading.Tasks;
using System.Windows.Forms;

// P2.4: çalıştırıcı durum satırları (AWS_STATE=...) ve beklenmedik kapanışta sınırlı yeniden başlatma.
// Sözleşme: engine/src/status.rs (çıkış kodları 0/1/3/4/5).
internal sealed partial class ServerWindow
{
    private const int RestartDelayMs = 5000;
    private const int RestartLimit = 3;
    private static readonly TimeSpan RestartWindow = TimeSpan.FromMinutes(10);
    private readonly Queue<DateTime> restarts = new Queue<DateTime>();
    private string runnerState;
    private bool degraded;
    private bool restartPending;
    private bool stopRequested; // Durdur/çıkış istendi: bekçi yeniden başlatmaz

    // Arka plan iş parçacığından gelir; true dönerse satır işlendi demektir.
    private bool HandleStateLine(Process owner, string line)
    {
        var marker = line.IndexOf("AWS_STATE=", StringComparison.Ordinal);
        if (marker < 0) return false;
        var text = line.Substring(marker + 10).Trim();
        var space = text.IndexOf(' ');
        var state = space < 0 ? text : text.Substring(0, space);
        var reason = space < 0 ? "" : text.Substring(space + 1).Trim();
        if (state == "DEGRADED") Record(reason.Length == 0 ? "PHP sorunu" : "PHP sorunu: " + reason);
        if (IsDisposed || !IsHandleCreated) return true;
        try
        {
            BeginInvoke((Action)(() => {
                if (owner != server) return; // eski sürecin satırı
                runnerState = state;
                if (state == "READY") degraded = false;
                else if (state == "DEGRADED") degraded = true;
                UpdateControls();
            }));
        }
        catch (InvalidOperationException) { } // pencere kapanıyor
        return true;
    }

    // Kullanıcı Durdur'a basmadan süreç bitti (CheckServer çağırır).
    private void HandleUnexpectedExit(int code, string message)
    {
        Record("Sunucu beklenmedik şekilde kapandı (çıkış kodu " + code + ")");
        if (code == 4)
        {
            Alert("Bağlantı noktası kullanımda. Başka bir bağlantı noktası seçip yeniden başlatın.");
            return;
        }
        if (code == 1)
        {
            Alert(string.IsNullOrWhiteSpace(message) ? "Sunucu başlatılamadı. Ayarları kontrol edin." : message);
            return;
        }
        // 3, 5, istenmeden 0 ve öldürülme (-1 vb.): sınırlı sayıda yeniden dene.
        var now = DateTime.UtcNow;
        while (restarts.Count > 0 && now - restarts.Peek() > RestartWindow) restarts.Dequeue();
        if (restarts.Count >= RestartLimit)
        {
            Record("Yeniden başlatma sınırı aşıldı; sunucu kapalı kalıyor");
            Alert("Sunucu 10 dakika içinde " + RestartLimit + " kez yeniden başlatıldı ve yine kapandı. "
                + "Tanılama penceresine bakıp sunucuyu elle başlatın.");
            return;
        }
        restarts.Enqueue(now);
        restartPending = true;
        Record("Sunucu 5 saniye sonra yeniden başlatılıyor");
        UpdateControls();
        RestartLater();
    }

    private async void RestartLater()
    {
        await Task.Delay(RestartDelayMs);
        // Bu sırada Durdur'a basıldıysa, pencere kapandıysa ya da kullanıcı elle başlattıysa vazgeç.
        if (!restartPending || IsDisposed || server != null || changing) { restartPending = false; UpdateControlsSafe(); return; }
        restartPending = false;
        // Tünel burada açılmaz: internet erişimi yalnızca kullanıcı isteğiyle açılır.
        StartServer(true);
        UpdateControlsSafe();
    }

    // Bekleyen yeniden başlatmayı iptal eder (Durdur düğmesi / pencere kapanışı).
    private void CancelRestart()
    {
        if (!restartPending) return;
        restartPending = false;
        Record("Bekleyen yeniden başlatma iptal edildi");
        UpdateControlsSafe();
    }

    private void UpdateControlsSafe()
    {
        if (!IsDisposed) UpdateControls();
    }

    // Kısa durum metni (tepsi ipucu için; NotifyIcon.Text en fazla 63 karakter).
    private string ShortState()
    {
        if (changing || runnerState == "STOPPING") return server == null ? "Kapalı" : "Durduruluyor";
        if (restartPending || (server != null && degraded)) return "PHP yeniden başlatılıyor…";
        if (ready) return "Hazır";
        return server == null ? "Kapalı" : "Başlatılıyor…";
    }

    private void Alert(string text)
    {
        if (tray != null && tray.Visible)
            tray.ShowBalloonTip(10000, "Rust Web Server Advanced", text, ToolTipIcon.Warning);
        ShowError(text);
    }
}
