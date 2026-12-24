using System;
using System.Collections.Generic;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Web.Script.Serialization;
using System.Windows.Forms;
using Microsoft.Win32;

// The game deployment root is separate from all ordinary FTP/GitHub/local sites.
// Immutable version directories plus a replaceable landing page allow updates while
// the existing server is running. Never replace a currently served directory.
internal sealed partial class ServerWindow
{
    private static readonly string GameSyncDirectory = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "Rust Web Server Advanced", "game-sync");
    private readonly System.Windows.Forms.Timer gameSyncTimer = new System.Windows.Forms.Timer { Interval = 60000 };
    private CancellationTokenSource currentGameSync;
    private bool gameSyncEnabled;
    // Anahtarsız API sınırı IP başına saatte 60 istek: otomatik kontrol 5 dakikada bir yapılır.
    private DateTime lastAnonymousSync = DateTime.MinValue;
    private string gameSyncStatus = "Kapalı";
    private ToolStripMenuItem gameSyncMenu;

    private void AddGameSyncMenu(ToolStripMenuItem siteMenu)
    {
        gameSyncMenu = new ToolStripMenuItem("ESL GitHub otomatik eşitleme…");
        gameSyncMenu.Click += delegate { ShowGameSync(); };
        siteMenu.DropDownItems.Add(gameSyncMenu);
        using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
            gameSyncEnabled = key != null && Equals(key.GetValue("GameSyncEnabled", 0), 1);
        gameSyncTimer.Tick += async delegate { await SynchronizeGame(false); };
        Shown += async delegate { gameSyncTimer.Start(); await SynchronizeGame(false); };
        FormClosed += delegate {
            gameSyncTimer.Stop();
            gameSyncTimer.Dispose();
            if (currentGameSync != null) currentGameSync.Cancel();
        };
    }

    private void SetGameSyncStatus(string message)
    {
        gameSyncStatus = message;
        if (gameSyncMenu != null && !gameSyncMenu.IsDisposed)
            gameSyncMenu.ToolTipText = message;
    }

    private static string ReadGameSyncToken()
    {
        using (var key = Registry.CurrentUser.OpenSubKey(RegistryPath))
        {
            var encrypted = key == null ? null : key.GetValue("GameSyncToken") as byte[];
            return encrypted == null ? "" : Encoding.UTF8.GetString(
                ProtectedData.Unprotect(encrypted, null, DataProtectionScope.CurrentUser));
        }
    }

    private void SaveGameSync(bool enabled, string token)
    {
        if (enabled && token.Length == 0) token = ReadGameSyncToken();
        if (enabled && token.Length != 0 && !Regex.IsMatch(token, @"\A[A-Za-z0-9_]{8,512}\z"))
            throw new ArgumentException("GitHub tokeni biçimi geçersiz. Depo herkese açık; alanı boş bırakabilirsiniz.");
        using (var key = Registry.CurrentUser.CreateSubKey(RegistryPath))
        {
            if (enabled && token.Length != 0)
                key.SetValue("GameSyncToken", ProtectedData.Protect(Encoding.UTF8.GetBytes(token),
                    null, DataProtectionScope.CurrentUser), RegistryValueKind.Binary);
            else key.DeleteValue("GameSyncToken", false);
            key.SetValue("GameSyncEnabled", enabled ? 1 : 0, RegistryValueKind.DWord);
        }
        if (currentGameSync != null) currentGameSync.Cancel();
        gameSyncEnabled = enabled;
        lastAnonymousSync = DateTime.MinValue;
        SetGameSyncStatus(enabled ? "Eşitleme etkin" : "Kapalı");
    }

    private void ShowGameSync()
    {
        using (var window = new Form { Text = "ESL GitHub otomatik eşitleme", ClientSize = new Size(540, 320),
            StartPosition = FormStartPosition.CenterParent, FormBorderStyle = FormBorderStyle.FixedDialog,
            MaximizeBox = false, MinimizeBox = false, ShowInTaskbar = false })
        using (var refresh = new System.Windows.Forms.Timer { Interval = 500 })
        {
            var enable = new CheckBox { Left = 18, Top = 62, Width = 490,
                Text = "Yeni oyun sürümünü otomatik kontrol et (5 dakikada bir)", Checked = gameSyncEnabled };
            var secret = new TextBox { Left = 18, Top = 112, Width = 500, UseSystemPasswordChar = true,
                AccessibleName = "GitHub token" };
            var info = MakeLabel("", 18, 170, 500, 64, 10, Ink, false);
            var save = new Button { Left = 18, Top = 260, Width = 126, Height = 33, Text = "Kaydet" };
            var pull = new Button { Left = 154, Top = 260, Width = 150, Height = 33, Text = "Şimdi eşitle" };
            var select = new Button { Left = 314, Top = 260, Width = 204, Height = 33, Text = "Oyun sitesini seç" };
            Action update = delegate {
                if (window.IsDisposed) return;
                info.Text = gameSyncStatus + Environment.NewLine + "Etkin sürüm: " +
                    (GameDeployment.Active(GameSyncDirectory) ?? "henüz yok");
                pull.Enabled = gameSyncEnabled && currentGameSync == null;
                select.Enabled = server == null && !changing && !restartPending &&
                    GameDeployment.Active(GameSyncDirectory) != null;
            };
            refresh.Tick += delegate { update(); };
            save.Click += async delegate {
                try
                {
                    SaveGameSync(enable.Checked, secret.Text.Trim());
                    secret.Clear();
                    update();
                    await SynchronizeGame(false);
                }
                catch (ArgumentException error) { ShowError(error.Message); }
                catch (Exception) { ShowError("GitHub eşitleme ayarları kaydedilemedi."); }
            };
            pull.Click += async delegate { await SynchronizeGame(true); update(); };
            select.Click += delegate {
                if (!RequireStopped() || GameDeployment.Active(GameSyncDirectory) == null) return;
                if (MessageBox.Show(window, "Sunucu yalnızca yönetilen ESL oyun klasörünü sunacak. Önceki site dosyaları değişmez.",
                    "ESL oyun sitesi", MessageBoxButtons.OKCancel, MessageBoxIcon.Question) != DialogResult.OK) return;
                site.Text = GameDeployment.SiteRoot(GameSyncDirectory);
                SaveSettings();
                UpdateControls();
                window.Close();
            };
            window.Controls.AddRange(new Control[] {
                MakeLabel("Kaynak: topgun1111/Ai-Games (yayın paketleri)",18,16,510,27,11,Ink,true),
                enable, MakeLabel("GitHub tokeni (isteğe bağlı; depo herkese açık)",18,87,500,22,10,Ink,true),
                secret, MakeLabel("Token Windows kullanıcı hesabıyla şifrelenir. Kapatmak tokeni siler.",18,140,500,24,9,Muted,false),
                info, MakeLabel("Yalnızca ayrı yönetilen oyun klasörü güncellenir.",18,235,500,20,9,Muted,false),
                save, pull, select
            });
            update();
            refresh.Start();
            window.ShowDialog(this);
            refresh.Stop();
        }
    }

    private async Task SynchronizeGame(bool force)
    {
        if (!gameSyncEnabled || currentGameSync != null || IsDisposed || exiting) return;
        var cancellation = new CancellationTokenSource(TimeSpan.FromMinutes(30));
        currentGameSync = cancellation;
        var previousStatus = gameSyncStatus;
        SetGameSyncStatus("GitHub kontrol ediliyor…");
        try
        {
            var token = ReadGameSyncToken();
            if (token.Length == 0)
            {
                if (!force && DateTime.UtcNow - lastAnonymousSync < TimeSpan.FromMinutes(5))
                {
                    SetGameSyncStatus(previousStatus);
                    return;
                }
                lastAnonymousSync = DateTime.UtcNow;
            }
            var result = await Task.Run(() => GameDeployment.Sync(GameSyncDirectory, token, force, cancellation.Token));
            if (gameSyncEnabled && !IsDisposed && !cancellation.IsCancellationRequested)
            {
                SetGameSyncStatus(result.Current ? "Güncel: " + result.Release.Substring(0, 12) :
                    "Hazır: " + result.Release.Substring(0, 12) + " · " + result.Downloaded + " dosya indirildi");
                if (!result.Current) Record("ESL oyun sürümü etkinleştirildi: " + result.Release.Substring(0, 12));
            }
        }
        catch (OperationCanceledException)
        {
            if (gameSyncEnabled && !IsDisposed) SetGameSyncStatus("Eşitleme iptal edildi veya zaman aşımına uğradı");
        }
        catch (Exception error)
        {
            // Do not include exception strings: URLs, redirect queries and access
            // credentials must never get into status/diagnostics.
            if (gameSyncEnabled && !IsDisposed)
                SetGameSyncStatus("Eşitleme başarısız, önceki sürüm korundu (" + error.GetType().Name + ")");
        }
        finally
        {
            currentGameSync = null;
            cancellation.Dispose();
        }
    }
}

internal static class GameDeployment
{
    private const string Api = "https://api.github.com/repos/topgun1111/Ai-Games/";
    // Depo herkese açık: token yoksa dosyalar API sınırına takılmayan bu adresten iner.
    private const string Downloads = "https://github.com/topgun1111/Ai-Games/releases/download/";
    private const string TagPrefix = "game-deploy-";
    // Şema 1: her oyun dosyası ayrı sürüm varlığıdır (file-*). Şema 2: dosyalar pack-* paketlerinin içinde
    // arka arkaya durur, manifest yerlerini söyler (Ai-Games docs/GAME_DEPLOYMENT.md).
    private const int MaxFiles = 20000;
    private const long MaxFile = 512L * 1024 * 1024;
    private const long MaxTotal = 4L * 1024 * 1024 * 1024;
    private const int MaxJson = 8 * 1024 * 1024;
    // İki eksik dosyanın arası bundan kısaysa yeni istek açmak yerine arası da okunup atılır.
    private const long PackGap = 256 * 1024;
    private const string ManifestName = "game-manifest.json";
    private static readonly HashSet<string> Extensions = new HashSet<string>(
        ("html htm js mjs css json wasm png jpg jpeg gif webp avif svg ico mp3 wav ogg oga opus m4a aac mp4 webm glb gltf bin ktx ktx2 basis woff woff2 ttf otf txt php").Split(' '),
        StringComparer.OrdinalIgnoreCase);

    public sealed class Release { public long id { get; set; } public string tag_name { get; set; } public bool draft { get; set; } public bool prerelease { get; set; } public string published_at { get; set; } }
    public sealed class Asset { public long id { get; set; } public string name { get; set; } public long size { get; set; } public string digest { get; set; } }
    public sealed class Manifest { public int schema { get; set; } public string releaseId { get; set; } public Entry[] files { get; set; } }
    public sealed class Entry { public string path { get; set; } public long size { get; set; } public string sha256 { get; set; } public string asset { get; set; } public long offset { get; set; } }
    internal sealed class Result { public string Release; public int Downloaded; public bool Current; }

    private static bool IsHex(string value, int length)
    {
        return value != null && value.Length == length && Regex.IsMatch(value, @"\A[0-9a-f]+\z");
    }
    internal static string SiteRoot(string baseDir) { return Path.Combine(baseDir, "site"); }
    private static string Versions(string baseDir) { return Path.Combine(SiteRoot(baseDir), "game", "releases"); }
    private static string Selector(string id)
    {
        // Version ID is validated lowercase hexadecimal, never untrusted HTML.
        var target = "game/releases/" + id + "/index.html";
        return "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0; url=" +
            target + "\"><title>ESL Games</title></head><body><a href=\"" + target + "\">ESL Games</a></body></html>";
    }

    internal static string Active(string baseDir)
    {
        try
        {
            // The atomically replaced selector is the only authoritative active marker.
            var index = new FileInfo(Path.Combine(SiteRoot(baseDir), "index.html"));
            if (!index.Exists || index.Length > 4096 || (index.Attributes & FileAttributes.ReparsePoint) != 0) return null;
            var body = File.ReadAllText(index.FullName);
            var match = Regex.Match(body, @"game/releases/([0-9a-f]{40})/index\.html");
            var id = match.Success ? match.Groups[1].Value : "";
            return IsHex(id, 40) && File.Exists(Path.Combine(Versions(baseDir), id, "index.html"))
                && body == Selector(id) ? id : null;
        }
        catch (IOException) { return null; }
        catch (UnauthorizedAccessException) { return null; }
    }

    internal static void ValidateManifest(Manifest manifest, string expected)
    {
        if (manifest == null || (manifest.schema != 1 && manifest.schema != 2) || !IsHex(manifest.releaseId, 40) ||
            manifest.releaseId != expected || manifest.files == null || manifest.files.Length == 0 ||
            manifest.files.Length > MaxFiles) throw new InvalidDataException("Invalid game manifest");
        var paths = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var directorySpellings = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        long total = 0;
        foreach (var f in manifest.files)
        {
            if (f == null || !IsHex(f.sha256, 64) || !ValidAsset(manifest.schema, f) ||
                f.size < 0 || f.size > MaxFile || !SafePath(f.path) || !paths.Add(f.path))
                throw new InvalidDataException("Invalid game entry");
            total += f.size;
            if (total > MaxTotal) throw new InvalidDataException("Game bundle exceeds limit");
        }
        if (!manifest.files.Any(f => f.path == "index.html"))
            throw new InvalidDataException("Missing game index");
        foreach (var path in paths)
        {
            int slash = path.IndexOf('/');
            while (slash >= 0)
            {
                var dir = path.Substring(0, slash);
                if (paths.Contains(dir)) throw new InvalidDataException("Path collision");
                string spelling;
                if (directorySpellings.TryGetValue(dir, out spelling) && dir != spelling)
                    throw new InvalidDataException("Directory case collision");
                directorySpellings[dir] = dir;
                slash = path.IndexOf('/', slash + 1);
            }
        }
    }

    private static bool ValidAsset(int schema, Entry file)
    {
        if (schema == 1) return file.asset == "file-" + file.sha256 && file.offset == 0;
        return file.asset != null && file.asset.StartsWith("pack-", StringComparison.Ordinal) &&
            IsHex(file.asset.Substring(5), 64) && file.offset >= 0;
    }

    private static bool SafePath(string path)
    {
        if (string.IsNullOrEmpty(path) || path.Length > 240) return false;
        foreach (var part in path.Split('/'))
        {
            if (part.Length > 100 || !Regex.IsMatch(part, @"\A[A-Za-z0-9][A-Za-z0-9._-]*\z") ||
                part.EndsWith(".", StringComparison.Ordinal) ||
                Regex.IsMatch(part, @"\A(data|sessions|node_modules|backup|backups)\z", RegexOptions.IgnoreCase) ||
                Regex.IsMatch(part.Split('.')[0], @"\A(CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9])\z", RegexOptions.IgnoreCase))
                return false;
        }
        return Extensions.Contains(Path.GetExtension(path).TrimStart('.'));
    }

    private static string CheckedDirectory(string directory)
    {
        Directory.CreateDirectory(directory);
        if ((File.GetAttributes(directory) & FileAttributes.ReparsePoint) != 0)
            throw new InvalidDataException("Linked game directory rejected");
        return directory;
    }

    private static string EntryPath(string directory, string path)
    {
        return Path.Combine(directory, path.Replace('/', Path.DirectorySeparatorChar));
    }

    private static bool Matches(string path, Entry entry, CancellationToken cancellation)
    {
        if (!File.Exists(path)) return false;
        var info = new FileInfo(path);
        if ((info.Attributes & FileAttributes.ReparsePoint) != 0 || info.Length != entry.size) return false;
        using (var stream = info.OpenRead())
        using (var sha = SHA256.Create())
        {
            var buffer = new byte[65536];
            int count;
            while ((count = stream.Read(buffer, 0, buffer.Length)) > 0)
            {
                cancellation.ThrowIfCancellationRequested();
                sha.TransformBlock(buffer, 0, count, buffer, 0);
            }
            sha.TransformFinalBlock(new byte[0], 0, 0);
            return BitConverter.ToString(sha.Hash).Replace("-", "").ToLowerInvariant() == entry.sha256;
        }
    }

    private static void VerifyTree(string root, Manifest manifest, CancellationToken cancellation)
    {
        // Enumerate without recursing into reparse points.
        var directories = new Stack<string>();
        directories.Push(root);
        var expected = new HashSet<string>(manifest.files.Select(f => EntryPath(root, f.path)), StringComparer.OrdinalIgnoreCase);
        while (directories.Count > 0)
        {
            var current = directories.Pop();
            if ((File.GetAttributes(current) & FileAttributes.ReparsePoint) != 0)
                throw new InvalidDataException("Linked version directory rejected");
            foreach (var child in Directory.EnumerateFileSystemEntries(current))
            {
                var flags = File.GetAttributes(child);
                if ((flags & FileAttributes.ReparsePoint) != 0)
                    throw new InvalidDataException("Linked version entry rejected");
                if ((flags & FileAttributes.Directory) != 0) directories.Push(child);
                else if (!expected.Remove(child)) throw new InvalidDataException("Unexpected version entry");
            }
        }
        if (expected.Count != 0) throw new InvalidDataException("Missing version entries");
        foreach (var file in manifest.files)
            if (!Matches(EntryPath(root, file.path), file, cancellation))
                throw new InvalidDataException("Corrupt version file");
    }

    private static void AtomicText(string path, string value)
    {
        var pending = path + "." + Guid.NewGuid().ToString("N") + ".pending";
        try
        {
            using (var stream = new FileStream(pending, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                var bytes = new UTF8Encoding(false).GetBytes(value);
                stream.Write(bytes, 0, bytes.Length);
                stream.Flush(true);
            }
            if (File.Exists(path)) File.Replace(pending, path, null);
            else File.Move(pending, path);
        }
        finally { if (File.Exists(pending)) File.Delete(pending); }
    }

    private static async Task<HttpResponseMessage> Request(HttpClient client, Uri url, string token,
        string accept, CancellationToken cancellation, RangeHeaderValue range = null)
    {
        bool allowToken = true;
        for (int hop = 0; hop <= 3; hop++)
        {
            if (!url.IsAbsoluteUri || url.Scheme != "https" || url.Port != 443 || url.UserInfo.Length != 0 ||
                !(url.Host.Equals("api.github.com", StringComparison.OrdinalIgnoreCase) ||
                    (token.Length == 0 && url.AbsoluteUri.StartsWith(Downloads, StringComparison.Ordinal)) ||
                    url.Host.EndsWith(".githubusercontent.com", StringComparison.OrdinalIgnoreCase)))
                throw new InvalidDataException("Unexpected GitHub download host");
            using (var request = new HttpRequestMessage(HttpMethod.Get, url))
            {
                request.Headers.Accept.ParseAdd(accept);
                if (range != null) request.Headers.Range = range;
                if (token.Length != 0 && allowToken && url.Host.Equals("api.github.com", StringComparison.OrdinalIgnoreCase))
                    request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
                var response = await client.SendAsync(request, HttpCompletionOption.ResponseHeadersRead, cancellation);
                var status = (int)response.StatusCode;
                if (status == 301 || status == 302 || status == 303 || status == 307 || status == 308)
                {
                    var location = response.Headers.Location;
                    response.Dispose();
                    if (location == null) throw new InvalidDataException("Missing redirect");
                    var next = new Uri(url, location);
                    if (!string.Equals(url.Host, next.Host, StringComparison.OrdinalIgnoreCase)) allowToken = false;
                    url = next;
                    continue;
                }
                if (!response.IsSuccessStatusCode)
                {
                    response.Dispose();
                    if (status == 404) throw new FileNotFoundException("GitHub HTTP 404");
                    throw new IOException("GitHub HTTP " + status);
                }
                return response;
            }
        }
        throw new InvalidDataException("Too many GitHub redirects");
    }

    private static async Task<byte[]> ReadJson(HttpClient client, string endpoint, string token,
        string accept, CancellationToken cancellation)
    {
        using (var response = await Request(client, new Uri(endpoint), token, accept, cancellation))
        using (var input = await response.Content.ReadAsStreamAsync())
        using (var output = new MemoryStream())
        {
            if (response.Content.Headers.ContentLength > MaxJson) throw new InvalidDataException("JSON limit");
            var buffer = new byte[32768];
            int count;
            while ((count = await input.ReadAsync(buffer, 0, buffer.Length, cancellation)) != 0)
            {
                if (output.Length + count > MaxJson) throw new InvalidDataException("JSON limit");
                output.Write(buffer, 0, count);
            }
            return output.ToArray();
        }
    }

    private static bool IsDeployment(Release r)
    {
        return r != null && !r.draft && !r.prerelease && r.id > 0 && !string.IsNullOrEmpty(r.published_at) &&
            r.tag_name != null && r.tag_name.StartsWith(TagPrefix, StringComparison.Ordinal) &&
            IsHex(r.tag_name.Substring(TagPrefix.Length), 40);
    }

    private static void CheckAssetDigest(Asset asset, string expected)
    {
        if (!string.IsNullOrEmpty(asset.digest) && !asset.digest.Equals("sha256:" + expected, StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("GitHub release asset digest mismatch");
    }

    private static T Parse<T>(byte[] raw)
    {
        return new JavaScriptSerializer { MaxJsonLength = MaxJson, RecursionLimit = 32 }
            .Deserialize<T>(new UTF8Encoding(false, true).GetString(raw));
    }

    private static string AssetUrl(string id, Asset asset, string token)
    {
        if (token.Length != 0) return Api + "releases/assets/" + asset.id.ToString(CultureInfo.InvariantCulture);
        if (!Regex.IsMatch(asset.name, @"\A(game-manifest\.json|(file|pack)-[0-9a-f]{64})\z"))
            throw new InvalidDataException("Unexpected release asset name");
        return Downloads + TagPrefix + id + "/" + asset.name;
    }

    // Bir pakette art arda duran eksik dosyalar: tek istekle [From, To) aralığı alınır.
    private sealed class Run
    {
        public long From, To;
        public readonly List<Entry> Files = new List<Entry>();
    }

    private static List<Run> Runs(IEnumerable<Entry> missing)
    {
        var runs = new List<Run>();
        Run last = null;
        foreach (var file in missing.OrderBy(f => f.offset))
        {
            if (last != null && file.offset < last.To) throw new InvalidDataException("Overlapping pack entries");
            if (last == null || file.offset - last.To > PackGap) runs.Add(last = new Run { From = file.offset });
            last.Files.Add(file);
            last.To = file.offset + file.size;
        }
        return runs;
    }

    // Akıştaki dosyaları ayırır. Doğrulanan dosya depoya girer; yarıda kesilirse öncekiler kalır.
    private static async Task Download(HttpClient client, string id, Asset asset, Run run, string cache,
        string token, CancellationToken cancellation)
    {
        var whole = run.From == 0 && run.To == asset.size;
        using (var response = await Request(client, new Uri(AssetUrl(id, asset, token)), token, "application/octet-stream",
            cancellation, whole ? null : new RangeHeaderValue(run.From, run.To - 1)))
        using (var input = await response.Content.ReadAsStreamAsync())
        {
            // Sunucu aralık yerine bütün paketi (200) gönderebilir; o zaman öndeki kısım okunup atılır.
            var partial = response.StatusCode == System.Net.HttpStatusCode.PartialContent;
            var sent = response.Content.Headers.ContentRange;
            if (partial && (whole || sent == null || sent.From != run.From || sent.To != run.To - 1))
                throw new InvalidDataException("Unexpected pack range");
            if (!partial && response.Content.Headers.ContentLength.HasValue && response.Content.Headers.ContentLength.Value != asset.size)
                throw new InvalidDataException("Asset length mismatch");
            long position = partial ? run.From : 0;
            var buffer = new byte[65536];
            foreach (var file in run.Files)
            {
                while (position < file.offset)
                    position += await ReadSome(input, buffer, file.offset - position, cancellation);
                var path = Path.Combine(cache, file.sha256);
                var pending = path + "." + Guid.NewGuid().ToString("N") + ".pending";
                try
                {
                    using (var output = new FileStream(pending, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    {
                        for (var left = file.size; left > 0; )
                        {
                            var count = await ReadSome(input, buffer, left, cancellation);
                            await output.WriteAsync(buffer, 0, count, cancellation);
                            left -= count;
                            position += count;
                        }
                        output.Flush(true);
                    }
                    if (!Matches(pending, file, cancellation)) throw new InvalidDataException("Digest mismatch");
                    if (File.Exists(path)) File.Replace(pending, path, null);
                    else File.Move(pending, path);
                }
                finally { if (File.Exists(pending)) File.Delete(pending); }
            }
        }
    }

    private static async Task<int> ReadSome(Stream input, byte[] buffer, long most, CancellationToken cancellation)
    {
        var count = await input.ReadAsync(buffer, 0, (int)Math.Min(buffer.Length, most), cancellation);
        if (count == 0) throw new InvalidDataException("Incomplete download");
        return count;
    }

    // Eski oyun sürümlerini siler: etkin sürüm ve en yeni iki sürüm daha kalır (o sırada oynayanların dosyası kaybolmasın).
    // Yalnız eşitlemenin kendi klasörlerine bakar; kelime bankasının kayıtları site\data içindedir, buraya girmez.
    // Kullanımdaki bir dosya silinemezse eşitleme yine geçerlidir; sonraki kontrolde yeniden denenir.
    private const int KeepVersions = 3;

    internal static void Clean(string baseDir, string active, Manifest current)
    {
        try
        {
            var versions = Versions(baseDir);
            var work = Path.Combine(baseDir, "staging");
            var cache = Path.Combine(baseDir, "cache");
            if (!IsHex(active, 40) || !PlainDirectory(Path.Combine(versions, active)) || !PlainDirectory(work)) return;
            // Önceki temizlikten ya da yarıda kapanan kurulumdan kalanlar.
            foreach (var left in new DirectoryInfo(work).GetDirectories())
                if (left.Name.StartsWith("trash-", StringComparison.Ordinal) ||
                    (IsHex(left.Name, 32) && left.CreationTimeUtc < DateTime.UtcNow.AddDays(-1)))
                    DeleteTree(left);
            var old = new DirectoryInfo(versions).GetDirectories()
                .Where(d => IsHex(d.Name, 40) && d.Name != active && PlainDirectory(d.FullName))
                .OrderByDescending(d => d.CreationTimeUtc).ThenBy(d => d.Name, StringComparer.Ordinal).Skip(KeepVersions - 1).ToArray();
            foreach (var version in old)
            {
                // Yayınlanan sürümde "data" klasörü olamaz; varsa sunucu sonradan kayıt yazmıştır, silinmez.
                if (Directory.Exists(Path.Combine(version.FullName, "data"))) continue;
                // Önce siteden çıkarılır: yarım silinmiş bir sürüm hiçbir zaman sunulmaz.
                var trash = Path.Combine(work, "trash-" + Guid.NewGuid().ToString("N"));
                Directory.Move(version.FullName, trash);
                DeleteTree(new DirectoryInfo(trash));
            }
            if (current == null || !PlainDirectory(cache)) return;
            var used = new HashSet<string>(current.files.Select(f => f.sha256), StringComparer.Ordinal);
            foreach (var blob in new DirectoryInfo(cache).GetFiles())
                if (Regex.IsMatch(blob.Name, @"\A[0-9a-f]{64}(\.[0-9a-f]{32}\.pending)?\z") && !used.Contains(blob.Name)) blob.Delete();
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
    }

    private static bool PlainDirectory(string path)
    {
        return Directory.Exists(path) && (File.GetAttributes(path) & FileAttributes.ReparsePoint) == 0;
    }

    // Bağlantının kendisi silinir, gösterdiği yer değil.
    private static void DeleteTree(DirectoryInfo directory)
    {
        if ((directory.Attributes & FileAttributes.ReparsePoint) == 0)
        {
            foreach (var child in directory.GetDirectories()) DeleteTree(child);
            foreach (var file in directory.GetFiles()) file.Delete();
        }
        directory.Delete(false);
    }

    internal static async Task<Result> Sync(string baseDir, string token, bool force, CancellationToken cancellation)
    {
        using (var client = GitHubNetwork.Create(false, TimeSpan.FromSeconds(45)))
            return await Sync(baseDir, token, force, cancellation, client);
    }

    // Injectable transport for deterministic smoke tests; production always creates GitHubNetwork without auto redirects.
    internal static async Task<Result> Sync(string baseDir, string token, bool force, CancellationToken cancellation, HttpClient client)
    {
        {
            const string json = "application/vnd.github+json";
            // Ai-Games her yayını "latest" işaretler. Yayın listesi yalnız yedektir: GitHub aynı gün oluşan yayınları
            // saatine göre sıralamaz, bu yüzden en yenisi ilk sayfada olmayabilir.
            Release release = null;
            try
            {
                release = Parse<Release>(await ReadJson(client, Api + "releases/latest", token, json, cancellation));
                if (!IsDeployment(release)) release = null;
            }
            catch (FileNotFoundException) { }
            if (release == null)
            {
                var found = new List<Release>();
                for (int page = 1; page <= 3; page++)
                {
                    var releases = Parse<Release[]>(await ReadJson(client, Api + "releases?per_page=5&page=" +
                        page.ToString(CultureInfo.InvariantCulture), token, json, cancellation));
                    found.AddRange(releases.Where(IsDeployment));
                    if (releases.Length < 5) break;
                }
                release = found.OrderByDescending(r => r.published_at, StringComparer.Ordinal).FirstOrDefault();
            }
            if (release == null) throw new InvalidDataException("No published game deployment");
            var id = release.tag_name.Substring(TagPrefix.Length);
            if (!force && Active(baseDir) == id)
            {
                Clean(baseDir, id, null);
                return new Result { Release = id, Current = true };
            }
            var releaseAssets = new Dictionary<string, Asset>(StringComparer.Ordinal);
            for (int page = 1; page <= 9; page++)
            {
                var assets = Parse<Asset[]>(await ReadJson(client, Api + "releases/" + release.id.ToString(CultureInfo.InvariantCulture)
                    + "/assets?per_page=100&page=" + page.ToString(CultureInfo.InvariantCulture), token, json, cancellation));
                foreach (var asset in assets)
                {
                    if (asset == null || asset.id <= 0 || asset.name == null || asset.size < 0 ||
                        releaseAssets.ContainsKey(asset.name)) throw new InvalidDataException("Invalid release asset");
                    releaseAssets.Add(asset.name, asset);
                }
                if (assets.Length < 100) break;
                if (page == 9) throw new InvalidDataException("Too many release assets");
            }
            Asset manifestAsset;
            if (!releaseAssets.TryGetValue(ManifestName, out manifestAsset) || manifestAsset.size > MaxJson)
                throw new InvalidDataException("Missing release manifest");
            var manifestBytes = await ReadJson(client, AssetUrl(id, manifestAsset, token), token, "application/octet-stream", cancellation);
            if (manifestBytes.LongLength != manifestAsset.size) throw new InvalidDataException("Manifest length mismatch");
            using (var sha = SHA256.Create())
            {
                var digest = BitConverter.ToString(sha.ComputeHash(manifestBytes)).Replace("-", "").ToLowerInvariant();
                CheckAssetDigest(manifestAsset, digest);
            }
            var manifest = Parse<Manifest>(manifestBytes);
            ValidateManifest(manifest, id);
            foreach (var file in manifest.files)
            {
                Asset asset;
                if (!releaseAssets.TryGetValue(file.asset, out asset) ||
                    (manifest.schema == 1 ? asset.size != file.size : file.offset > asset.size || file.size > asset.size - file.offset))
                    throw new InvalidDataException("Missing or mismatched release file");
                CheckAssetDigest(asset, file.asset.Substring(5));
            }
            CheckedDirectory(baseDir);
            var cache = CheckedDirectory(Path.Combine(baseDir, "cache"));
            var work = CheckedDirectory(Path.Combine(baseDir, "staging"));
            var site = CheckedDirectory(SiteRoot(baseDir));
            CheckedDirectory(Path.Combine(site, "game"));
            var releasesRoot = CheckedDirectory(Versions(baseDir));
            var version = Path.Combine(releasesRoot, id);
            var downloaded = 0;
            if (!Directory.Exists(version))
            {
                var stage = CheckedDirectory(Path.Combine(work, Guid.NewGuid().ToString("N")));
                try
                {
                    // Aynı içerik birkaç yolda olabilir; her içerik bir kez indirilir.
                    var missing = new List<Entry>();
                    foreach (var file in manifest.files.GroupBy(f => f.sha256).Select(g => g.First()))
                    {
                        cancellation.ThrowIfCancellationRequested();
                        var blob = Path.Combine(cache, file.sha256);
                        if (Matches(blob, file, cancellation)) continue;
                        if (file.size > 0) { missing.Add(file); continue; }
                        File.WriteAllBytes(blob, new byte[0]);
                        if (!Matches(blob, file, cancellation)) throw new InvalidDataException("Digest mismatch");
                    }
                    foreach (var pack in missing.GroupBy(f => f.asset))
                        foreach (var run in Runs(pack))
                        {
                            await Download(client, id, releaseAssets[pack.Key], run, cache, token, cancellation);
                            downloaded += run.Files.Count;
                        }
                    foreach (var file in manifest.files)
                    {
                        cancellation.ThrowIfCancellationRequested();
                        var blob = Path.Combine(cache, file.sha256);
                        var target = EntryPath(stage, file.path);
                        Directory.CreateDirectory(Path.GetDirectoryName(target));
                        File.Copy(blob, target, false);
                    }
                    VerifyTree(stage, manifest, cancellation);
                    cancellation.ThrowIfCancellationRequested();
                    Directory.Move(stage, version);
                }
                finally
                {
                    // Only our freshly created private staging directory.
                    if (Directory.Exists(stage)) Directory.Delete(stage, true);
                }
            }
            else VerifyTree(version, manifest, cancellation);

            cancellation.ThrowIfCancellationRequested();
            // Older versions are only removed by Clean, after this release is active; other sites are never touched.
            // Publish only when every file is present and SHA-256 verified.
            var current = Active(baseDir) == id;
            AtomicText(Path.Combine(site, "index.html"), Selector(id));
            Clean(baseDir, id, manifest);
            return new Result { Release = id, Downloaded = downloaded, Current = current };
        }
    }
}
