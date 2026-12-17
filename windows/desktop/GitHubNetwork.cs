using System;
using System.IO;
using System.Net;
using System.Net.Http;
using System.Threading.Tasks;

internal static class GitHubNetwork
{
    internal static HttpClient Create(bool redirects, TimeSpan timeout)
    {
        var client = new HttpClient(new HttpClientHandler { AllowAutoRedirect = redirects })
            { Timeout = timeout };
        client.DefaultRequestHeaders.UserAgent.ParseAdd("Rust-Web-Server-Advanced");
        return client;
    }

    internal static string Failure(Exception error, string stage)
    {
        if (error is TaskCanceledException)
            return stage + ": bağlantı veya indirme zaman aşımına uğradı.";
        for (var current = error; current != null; current = current.InnerException)
        {
            var web = current as WebException;
            if (web == null) continue;
            switch (web.Status)
            {
                case WebExceptionStatus.NameResolutionFailure:
                case WebExceptionStatus.ProxyNameResolutionFailure:
                    return stage + ": GitHub veya ağ proxy adresi DNS üzerinden çözümlenemedi.";
                case WebExceptionStatus.TrustFailure:
                case WebExceptionStatus.SecureChannelFailure:
                    return stage + ": Windows güvenli HTTPS bağlantısı kuramadı (TLS veya sertifika).";
                case WebExceptionStatus.ConnectFailure:
                    return stage + ": ağ bağlantısı kurulamadı. Windows proxy ve ağ ayarlarını kontrol edin.";
                case WebExceptionStatus.Timeout:
                    return stage + ": bağlantı zaman aşımına uğradı.";
                default:
                    return stage + ": Windows ağ hatası (" + web.Status + ").";
            }
        }
        if (error is HttpRequestException)
            return stage + ": HTTPS isteği tamamlanamadı.";
        return error.Message;
    }

    internal static void CheckStatus(HttpResponseMessage response, string stage)
    {
        if (response.IsSuccessStatusCode) return;
        if ((int)response.StatusCode == 407)
            throw new IOException(stage + ": ağ proxy’si kimlik doğrulaması istiyor (HTTP 407).");
        throw new IOException(stage + ": GitHub HTTP " + (int)response.StatusCode + " döndürdü.");
    }
}
