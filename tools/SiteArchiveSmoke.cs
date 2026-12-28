using System;
using System.IO;
using System.Linq;
using System.IO.Compression;
using System.Collections.Generic;
using System.Security.Cryptography;

internal static class SiteArchiveSmoke
{
    public static void Main(string[] args)
    {
        var root = Path.Combine(Path.GetTempPath(), "rust-site-smoke-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(root);
        try
        {
            TestPortableSettings(root);
            VerifyFtpDialog(root);
            TestPartialRuntime(root);
            TestGameDeployment(root);
            TestGamePacks(root);
            TestGoogleVisit(root);
            var incoming = Path.Combine(root, "incoming.zip");
            var malicious = Path.Combine(root, "invalid.zip");
            var backup = Path.Combine(root, "backup.zip");
            var site = Path.Combine(root, "site");
            var restored = Path.Combine(root, "restored");
            WriteZip(incoming, "web/index.php", "web/data/records.json");
            SiteArchive.Import(incoming, site, null);
            var records = Path.Combine(site, "data", "records.json");
            File.WriteAllText(records, "keep this record");
            var sessions = Path.Combine(site, "data", "sessions");
            Directory.CreateDirectory(sessions);
            File.WriteAllText(Path.Combine(sessions, "fixture"), "session");
            File.WriteAllText(Path.Combine(site, "data", "qr_tokens.json"), "private");
            SiteArchive.Import(incoming, site, site);
            Assert(File.ReadAllText(records) == "keep this record", "Site update lost records.");
            SiteArchive.Backup(site, backup);
            using (var zip = ZipFile.OpenRead(backup))
            {
                Assert(zip.GetEntry("data/records.json") != null, "ZIP backup lost records.");
                Assert(zip.GetEntry("data/sessions/fixture") == null, "ZIP backup included sessions.");
                Assert(zip.GetEntry("data/qr_tokens.json") == null, "ZIP backup included temporary tokens.");
            }
            SiteArchive.Import(backup, restored, null);
            Assert(File.ReadAllText(Path.Combine(restored, "data", "records.json")) == "keep this record",
                "Restored data differs from the original.");
            WriteZip(malicious, "../escaped.txt");
            bool rejected = false;
            try { SiteArchive.Import(malicious, site, null); }
            catch (IOException) { rejected = true; }
            Assert(rejected && !File.Exists(Path.Combine(root, "escaped.txt")) && File.Exists(records),
                "Invalid ZIP did not leave the previous site intact.");
            const string fixtureRepository = "octocat/Hello-World";
            Assert(GitHubSite.Repository("https://github.com/octocat/Hello-World.git/") == fixtureRepository,
                "GitHub URL did not normalize to a repository name.");
            var githubZip = Path.Combine(root, "github.zip");
            GitHubSite.Download(fixtureRepository, "", "", githubZip).GetAwaiter().GetResult();
            using (var zip = ZipFile.OpenRead(githubZip))
                Assert(zip.Entries.Count > 0, "GitHub download returned an empty archive.");
            Console.WriteLine("GitHub public repository archive download passed.");
            TestAdvancedReleaseSelection();
            // The first Advanced release has no published predecessor; when one exists,
            // verify its real download too, without consulting or installing Stable assets.
            using (var client = GitHubNetwork.Create(true, TimeSpan.FromMinutes(2)))
            {
                var release = ServerWindow.FindUpdate(client, new Version(0, 0, 0, 0)).GetAwaiter().GetResult();
                if (release != null && Array.IndexOf(args, "--verify-release-download") >= 0)
                {
                    ServerWindow.DownloadInstaller(client, release, Path.Combine(root, "setup.exe")).GetAwaiter().GetResult();
                    Console.WriteLine("Advanced installer download and SHA-256 verification passed.");
                }
                else if (release == null)
                    Console.WriteLine("No published Advanced predecessor; synthetic channel tests passed.");
            }
            Console.WriteLine("ZIP import, record preservation, backup, restore and invalid ZIP protection passed.");
        }
        finally { Directory.Delete(root, true); }
    }


    private sealed class MockGameTransport : System.Net.Http.HttpMessageHandler
    {
        internal string Id = new string('a', 40);
        internal string Index = "<html>v1</html>";
        internal bool Corrupt;
        internal bool Anonymous;
        internal int Downloads;
        internal bool CrossHostWithoutToken;
        private const string Js = "console.log(1);";
        private static byte[] Bytes(string value) { return System.Text.Encoding.UTF8.GetBytes(value); }
        private static GameDeployment.Entry Entry(string path, string value)
        {
            using (var sha = SHA256.Create())
            {
                var payload = Bytes(value);
                var hash = BitConverter.ToString(sha.ComputeHash(payload)).Replace("-", "").ToLowerInvariant();
                return new GameDeployment.Entry { path = path, size = payload.Length, sha256 = hash, asset = "file-" + hash };
            }
        }
        private static System.Net.Http.HttpResponseMessage Response(byte[] body)
        {
            return new System.Net.Http.HttpResponseMessage(System.Net.HttpStatusCode.OK)
                { Content = new System.Net.Http.ByteArrayContent(body) };
        }
        protected override System.Threading.Tasks.Task<System.Net.Http.HttpResponseMessage> SendAsync(
            System.Net.Http.HttpRequestMessage request, System.Threading.CancellationToken cancellation)
        {
            var uri = request.RequestUri;
            var path = uri.AbsolutePath;
            var serializer = new System.Web.Script.Serialization.JavaScriptSerializer();
            var files = new[] { Entry("index.html", Index), Entry("assets/shared.js", Js) };
            var manifest = Bytes(serializer.Serialize(new GameDeployment.Manifest { schema = 1, releaseId = Id, files = files }));
            if (uri.Host == "release-assets.githubusercontent.com")
            {
                Assert(request.Headers.Authorization == null, "Private token forwarded on cross-host redirect.");
                CrossHostWithoutToken = true;
                return System.Threading.Tasks.Task.FromResult(Response(Bytes(Js)));
            }
            if (Anonymous)
            {
                // Herkese açık depo: hiçbir istekte anahtar olmamalı, dosyalar API dışından inmeli.
                Assert(request.Headers.Authorization == null, "Anonymous game sync sent a credential.");
                Assert(!path.Contains("/releases/assets/"), "Anonymous game sync used the rate-limited asset API.");
                var prefix = "/topgun1111/Ai-Games/releases/download/game-deploy-" + Id + "/";
                if (uri.Host == "github.com" && path.StartsWith(prefix))
                {
                    var name = path.Substring(prefix.Length);
                    if (name == "game-manifest.json") return System.Threading.Tasks.Task.FromResult(Response(manifest));
                    Downloads++;
                    if (name == files[0].asset) return System.Threading.Tasks.Task.FromResult(Response(Bytes(Index)));
                    Assert(name == files[1].asset, "Unexpected public asset name.");
                    var moved = new System.Net.Http.HttpResponseMessage(System.Net.HttpStatusCode.Found);
                    moved.Headers.Location = new Uri("https://release-assets.githubusercontent.com/test");
                    return System.Threading.Tasks.Task.FromResult(moved);
                }
                Assert(uri.Host == "api.github.com", "Unexpected anonymous host.");
            }
            else Assert(uri.Host == "api.github.com" && request.Headers.Authorization != null &&
                request.Headers.Authorization.Parameter == "fake_test_token", "Missing expected synthetic credential.");
            // İşaretli yayın yoksa listeye bakılır.
            if (path.EndsWith("/releases/latest"))
                return System.Threading.Tasks.Task.FromResult(new System.Net.Http.HttpResponseMessage(System.Net.HttpStatusCode.NotFound));
            if (path.EndsWith("/releases"))
            {
                return System.Threading.Tasks.Task.FromResult(Response(Bytes(serializer.Serialize(new[] {
                    new GameDeployment.Release { id = 10, tag_name = "game-deploy-" + Id, published_at = "2026-12-21T12:00:00Z" }
                }))));
            }
            if (path.EndsWith("/10/assets"))
            {
                return System.Threading.Tasks.Task.FromResult(Response(Bytes(serializer.Serialize(new[] {
                    new GameDeployment.Asset { id = 101, name = "game-manifest.json", size = manifest.Length, digest = GameDigest(manifest) },
                    new GameDeployment.Asset { id = 102, name = files[0].asset, size = files[0].size, digest = "sha256:" + files[0].sha256 },
                    new GameDeployment.Asset { id = 103, name = files[1].asset, size = files[1].size, digest = "sha256:" + files[1].sha256 }
                }))));
            }
            if (path.EndsWith("/101")) return System.Threading.Tasks.Task.FromResult(Response(manifest));
            if (path.EndsWith("/102"))
            {
                Downloads++;
                return System.Threading.Tasks.Task.FromResult(Response(Bytes(Corrupt ? new string('x', Index.Length) : Index)));
            }
            if (path.EndsWith("/103"))
            {
                Downloads++;
                var redirected = new System.Net.Http.HttpResponseMessage(System.Net.HttpStatusCode.Found);
                redirected.Headers.Location = new Uri("https://release-assets.githubusercontent.com/test");
                return System.Threading.Tasks.Task.FromResult(redirected);
            }
            throw new InvalidOperationException("Unexpected fixture request");
        }
    }

    // Paketli sürüm (şema 2): bütün dosyalar tek pakette; sunucu istenen aralığı ya da bütün paketi gönderir.
    private sealed class MockPackTransport : System.Net.Http.HttpMessageHandler
    {
        internal string Id = new string('a', 40), Index = "<html>v1</html>", Asset;
        internal bool IgnoreRange, Corrupt, WrongRange, Overlap;
        internal int Requests;
        internal long Sent;
        internal readonly byte[] Large = new byte[900000];
        internal MockPackTransport() { new Random(7).NextBytes(Large); }
        private static System.Threading.Tasks.Task<System.Net.Http.HttpResponseMessage> Reply(byte[] body)
        {
            return System.Threading.Tasks.Task.FromResult(new System.Net.Http.HttpResponseMessage(System.Net.HttpStatusCode.OK)
                { Content = new System.Net.Http.ByteArrayContent(body) });
        }
        protected override System.Threading.Tasks.Task<System.Net.Http.HttpResponseMessage> SendAsync(
            System.Net.Http.HttpRequestMessage request, System.Threading.CancellationToken cancellation)
        {
            var utf8 = System.Text.Encoding.UTF8;
            var serializer = new System.Web.Script.Serialization.JavaScriptSerializer();
            var contents = new[] { utf8.GetBytes("console.log(1);"), Large, utf8.GetBytes(Index), utf8.GetBytes(Overlap ? "<?php //2" : "<?php") };
            var names = new[] { "assets/shared.js", "games/a/big.webp", "index.html", "index.php" };
            var pack = new MemoryStream();
            var files = new System.Collections.Generic.List<GameDeployment.Entry>();
            for (int i = 0; i < names.Length; i++)
            {
                files.Add(new GameDeployment.Entry { path = names[i], size = contents[i].Length, sha256 = GameDigest(contents[i]).Substring(7), offset = pack.Length });
                pack.Write(contents[i], 0, contents[i].Length);
            }
            // Aynı içerik ikinci bir yolda: pakette bir kez durur.
            files.Add(new GameDeployment.Entry { path = "games/a/copy.js", size = files[0].size, sha256 = files[0].sha256, offset = files[0].offset });
            if (Overlap) files[3].offset -= 2;
            var bytes = pack.ToArray();
            Asset = "pack-" + GameDigest(bytes).Substring(7);
            foreach (var file in files) file.asset = Asset;
            var manifest = utf8.GetBytes(serializer.Serialize(new GameDeployment.Manifest { schema = 2, releaseId = Id, files = files.ToArray() }));
            var path = request.RequestUri.AbsolutePath;
            var published = new GameDeployment.Release { id = 10, tag_name = "game-deploy-" + Id, published_at = "2026-12-25T12:00:00Z" };
            if (path.EndsWith("/releases/latest")) return Reply(utf8.GetBytes(serializer.Serialize(published)));
            // Listede daha yeni görünen başka bir yayın olsa da işaretli yayın kurulmalı.
            if (path.EndsWith("/releases"))
                return Reply(utf8.GetBytes(serializer.Serialize(new[] { published, new GameDeployment.Release { id = 11, tag_name = "game-deploy-" + new string('9', 40), published_at = "2026-12-26T12:00:00Z" } })));
            if (path.EndsWith("/10/assets"))
                return Reply(utf8.GetBytes(serializer.Serialize(new[] {
                    new GameDeployment.Asset { id = 101, name = "game-manifest.json", size = manifest.Length, digest = GameDigest(manifest) },
                    new GameDeployment.Asset { id = 102, name = Asset, size = bytes.Length, digest = GameDigest(bytes) } })));
            if (path.EndsWith("/game-manifest.json")) return Reply(manifest);
            Assert(path.EndsWith("/" + Asset), "Unexpected pack request.");
            Requests++;
            if (Corrupt) bytes[bytes.Length - 8] ^= 1;
            var range = request.Headers.Range == null ? null : System.Linq.Enumerable.Single(request.Headers.Range.Ranges);
            if (range == null || IgnoreRange) { Sent += bytes.Length; return Reply(bytes); }
            int from = (int)range.From.Value, count = (int)(range.To.Value - range.From.Value + 1);
            Sent += count;
            var part = new System.Net.Http.HttpResponseMessage(System.Net.HttpStatusCode.PartialContent) { Content = new System.Net.Http.ByteArrayContent(bytes, from, count) };
            part.Content.Headers.ContentRange = new System.Net.Http.Headers.ContentRangeHeaderValue(from + (WrongRange ? 1 : 0), from + count - 1 + (WrongRange ? 1 : 0), bytes.Length);
            return System.Threading.Tasks.Task.FromResult(part);
        }
    }

    private static void TestGamePacks(string root)
    {
        var none = System.Threading.CancellationToken.None;
        foreach (var ignore in new[] { false, true })
        {
            var game = Path.Combine(root, "managed-packs-" + ignore);
            using (var handler = new MockPackTransport { IgnoreRange = ignore })
            using (var client = new System.Net.Http.HttpClient(handler))
            {
                var first = GameDeployment.Sync(game, "", false, none, client).GetAwaiter().GetResult();
                var folder = Path.Combine(GameDeployment.SiteRoot(game), "game", "releases");
                Assert(first.Downloaded == 4 && handler.Requests == 1 && GameDeployment.Active(game) == handler.Id &&
                    File.ReadAllText(Path.Combine(folder, handler.Id, "games", "a", "copy.js")) == "console.log(1);" &&
                    GameDigest(File.ReadAllBytes(Path.Combine(folder, handler.Id, "games", "a", "big.webp"))) == GameDigest(handler.Large),
                    "First packed game release was not installed with one request.");
                handler.Id = new string('b', 40);
                handler.Index = "<html>second</html>";
                handler.Sent = 0;
                var second = GameDeployment.Sync(game, "", false, none, client).GetAwaiter().GetResult();
                Assert(second.Downloaded == 1 && handler.Requests == 2 && (ignore || handler.Sent == handler.Index.Length) &&
                    File.ReadAllText(Path.Combine(folder, handler.Id, "index.html")) == handler.Index,
                    "Packed update did not fetch only the changed file.");
                var good = handler.Id;
                foreach (var fault in new[] { "corrupt", "range", "overlap" })
                {
                    if (ignore && fault == "range") continue;
                    handler.Id = new string(fault[0] == 'r' ? 'e' : fault[0] == 'o' ? 'f' : 'c', 40);
                    handler.Index = "<html>" + fault + "</html>";
                    handler.Corrupt = fault == "corrupt";
                    handler.WrongRange = fault == "range";
                    handler.Overlap = fault == "overlap";
                    bool rejected = false;
                    try { GameDeployment.Sync(game, "", false, none, client).GetAwaiter().GetResult(); }
                    catch (InvalidDataException) { rejected = true; }
                    Assert(rejected && GameDeployment.Active(game) == good, "Faulty game pack was accepted: " + fault);
                }
            }
        }
        TestGameCleanup(root);
        Console.WriteLine("Game packs: one-request install, changed file only, range fallback and faulty packs passed.");
    }

    // Yeni sürümler geldikçe yalnız etkin sürüm ve en yeni iki sürüm kalmalı; kayıtlar ve başka klasörler durmalı.
    private static void TestGoogleVisit(string root)
    {
        var visit = GoogleVisit.Parse("AWS_BOT=Googlebot 66.249.66.1 example.com 200 /games/taxi/");
        if (visit == null || visit.Site != "example.com" || visit.Page != "/games/taxi/" || visit.Status != 200
            || GoogleVisit.Parse("AWS_BOT=Google-InspectionTool 2001:4860:4801::1 - 404 /x") == null)
            throw new Exception("Google visit line was not read");
        foreach (var bad in new[] { "AWS_BOT=Googlebot evil.example a 200 /", "AWS_BOT=Other 1.2.3.4 a 200 /", "AWS_BOT=Googlebot 1.2.3.4 a 200", "AWS_BOT=Googlebot 1.2.3.4 a 200 /a b" })
            if (GoogleVisit.Parse(bad) != null) throw new Exception("Invalid visit accepted: " + bad);
        if (!GoogleVisit.GoogleName("crawl-66-249-66-1.googlebot.com") || GoogleVisit.GoogleName("googlebot.com.evil.example")
            || GoogleVisit.GoogleName("evilgooglebot.com")) throw new Exception("Google host names are not checked");
        if (GoogleVisit.Parse("AWS_BOT=Googlebot 127.0.0.1 a 200 /").Verified()) throw new Exception("A fake Google bot was accepted");
        var file = Path.Combine(root, "visits", "google-visits.txt");
        for (var i = 0; i < GoogleVisit.Keep + 5; i++) GoogleVisit.Append(file, visit);
        var saved = GoogleVisit.Read(file);
        if (saved.Count != GoogleVisit.Keep || saved[0].Page != visit.Page || File.ReadAllText(file).Contains("66.249"))
            throw new Exception("Google visits were not saved safely");
        if (!GoogleVisit.Describe(saved, DateTime.UtcNow).Contains("example.com")) throw new Exception("Visit summary is wrong");
        // Ayrı iş parçacığında: pencere, bu iş parçacığının sonraki eşzamansız testlerini kilitlerdi.
        Exception failure = null;
        var thread = new System.Threading.Thread(delegate()
        {
            try { using (var window = new GoogleVisitWindow(file, null)) window.Reload(); }
            catch (Exception error) { failure = error; }
        });
        thread.IsBackground = true;
        thread.SetApartmentState(System.Threading.ApartmentState.STA);
        thread.Start();
        if (!thread.Join(30000) || failure != null) throw new Exception("Google visit window did not open", failure);
        // DNS'e bağlı olduğu için yalnız bilgi verir; testi düşürmez.
        Console.WriteLine("Google visit: real address confirmed: " + visit.Verified());
    }

    private static void TestGameCleanup(string root)
    {
        var none = System.Threading.CancellationToken.None;
        var game = Path.Combine(root, "managed-cleanup");
        var folder = Path.Combine(GameDeployment.SiteRoot(game), "game", "releases");
        var record = Path.Combine(GameDeployment.SiteRoot(game), "data", "word-bank", "changes.json");
        using (var handler = new MockPackTransport())
        using (var client = new System.Net.Http.HttpClient(handler))
        {
            foreach (var letter in "abcdef")
            {
                handler.Id = new string(letter, 40);
                handler.Index = "<html>" + letter + "</html>";
                GameDeployment.Sync(game, "", false, none, client).GetAwaiter().GetResult();
                if (letter == 'a')
                {
                    Directory.CreateDirectory(Path.GetDirectoryName(record));
                    File.WriteAllText(record, "teacher");
                    Directory.CreateDirectory(Path.Combine(folder, "notes"));
                }
                if (letter == 'b')
                {
                    // Eski bir sunucunun sürüm klasörüne yazdığı kayıt: bu sürüm silinmez.
                    Directory.CreateDirectory(Path.Combine(folder, handler.Id, "data"));
                    File.WriteAllText(Path.Combine(folder, handler.Id, "data", "saved.json"), "keep");
                }
                System.Threading.Thread.Sleep(30);
            }
            var left = string.Join(",", new DirectoryInfo(folder).GetDirectories().Select(d => d.Name.Substring(0, 1)).OrderBy(n => n, StringComparer.Ordinal));
            Assert(left == "b,d,e,f,n", "Unexpected game versions after cleanup: " + left);
            Assert(GameDeployment.Active(game) == handler.Id && File.ReadAllText(record) == "teacher", "Cleanup touched the active site or its records.");
            Assert(Directory.GetFiles(Path.Combine(game, "cache")).Length == 4, "Cache keeps files that no release uses.");
            Assert(Directory.GetFileSystemEntries(Path.Combine(game, "staging")).Length == 0, "Cleanup left files behind.");
            // Sürüm adı geçersizse ya da etkin sürüm yoksa hiçbir şey silinmez.
            GameDeployment.Clean(game, new string('0', 40), null);
            Assert(new DirectoryInfo(folder).GetDirectories().Length == 5, "Cleanup ran without an active version.");
        }
    }

    private static string GameDigest(byte[] payload)
    {
        using (var sha = SHA256.Create())
            return "sha256:" + BitConverter.ToString(sha.ComputeHash(payload)).Replace("-", "").ToLowerInvariant();
    }

    private static void TestGameDeployment(string root)
    {
        var game = Path.Combine(root, "managed-game");
        var token = System.Threading.CancellationToken.None;
        using (var handler = new MockGameTransport())
        using (var client = new System.Net.Http.HttpClient(handler))
        {
            var a = handler.Id;
            var first = GameDeployment.Sync(game, "fake_test_token", false, token, client).GetAwaiter().GetResult();
            Assert(first.Downloaded == 2 && handler.CrossHostWithoutToken && GameDeployment.Active(game) == a,
                "Initial game deployment not activated or token redirect protection failed.");
            var downloads = handler.Downloads;
            var noChange = GameDeployment.Sync(game, "fake_test_token", false, token, client).GetAwaiter().GetResult();
            Assert(noChange.Current && handler.Downloads == downloads, "Current game release downloaded files again.");
            var b = handler.Id = new string('b', 40);
            handler.Index = "<html>v2</html>";
            var second = GameDeployment.Sync(game, "fake_test_token", false, token, client).GetAwaiter().GetResult();
            Assert(second.Downloaded == 1 && GameDeployment.Active(game) == b &&
                File.ReadAllText(Path.Combine(GameDeployment.SiteRoot(game), "game", "releases", a, "index.html")) == "<html>v1</html>",
                "Game sync did not reuse unchanged assets or preserve the old release.");
            handler.Id = new string('c', 40);
            handler.Index = "<html>v3</html>";
            handler.Corrupt = true;
            bool rejected = false;
            try { GameDeployment.Sync(game, "fake_test_token", false, token, client).GetAwaiter().GetResult(); }
            catch (InvalidDataException) { rejected = true; }
            Assert(rejected && GameDeployment.Active(game) == b, "Corrupt game download changed the live selector.");
        }
        var anonymousGame = Path.Combine(root, "managed-game-anonymous");
        using (var handler = new MockGameTransport { Anonymous = true })
        using (var client = new System.Net.Http.HttpClient(handler))
        {
            var open = GameDeployment.Sync(anonymousGame, "", false, token, client).GetAwaiter().GetResult();
            Assert(open.Downloaded == 2 && GameDeployment.Active(anonymousGame) == handler.Id, "Key-free game sync failed.");
        }
        var hash = new string('a', 64);
        var invalid = new GameDeployment.Manifest { schema = 1, releaseId = new string('a', 40),
            files = new[] { new GameDeployment.Entry { path = "../escaped.html", size = 0, sha256 = hash, asset = "file-" + hash } } };
        bool invalidRejected = false;
        try { GameDeployment.ValidateManifest(invalid, invalid.releaseId); }
        catch (InvalidDataException) { invalidRejected = true; }
        Assert(invalidRejected, "Game deployment accepted traversal.");
        invalid.files = new[] { new GameDeployment.Entry { path = "index.html", size = 0, sha256 = hash, asset = "file-" + hash },
            new GameDeployment.Entry { path = "data/students.json", size = 0, sha256 = hash, asset = "file-" + hash } };
        invalidRejected = false;
        try { GameDeployment.ValidateManifest(invalid, invalid.releaseId); }
        catch (InvalidDataException) { invalidRejected = true; }
        Assert(invalidRejected, "Game deployment accepted protected data path.");
        // .php kabul edilir (ana sayfa index.php); diğer çalıştırılabilir türler reddedilir.
        invalid.files = new[] { new GameDeployment.Entry { path = "index.html", size = 0, sha256 = hash, asset = "file-" + hash },
            new GameDeployment.Entry { path = "index.php", size = 0, sha256 = hash, asset = "file-" + hash },
            new GameDeployment.Entry { path = "games/a/index.php", size = 0, sha256 = hash, asset = "file-" + hash } };
        GameDeployment.ValidateManifest(invalid, invalid.releaseId);
        foreach (var bad in new[] { "x.phtml", "x.phar", "run.sh", "tool.exe", "shell.php5" })
        {
            invalid.files = new[] { new GameDeployment.Entry { path = "index.html", size = 0, sha256 = hash, asset = "file-" + hash },
                new GameDeployment.Entry { path = bad, size = 0, sha256 = hash, asset = "file-" + hash } };
            invalidRejected = false;
            try { GameDeployment.ValidateManifest(invalid, invalid.releaseId); }
            catch (InvalidDataException) { invalidRejected = true; }
            Assert(invalidRejected, "Game deployment accepted executable type " + bad + ".");
        }
        Console.WriteLine("Game sync fixture: first deploy, unchanged cache, changed file, cross-host credential protection, corruption and traversal passed.");
    }

    private static void TestPortableSettings(string root)
    {
        // Independent fixed fixture: PBKDF2-HMAC-SHA256 600,000, salt bytes 0..15, IV 16..31.
        // Generated using Python hashlib/HMAC and cryptography AES-CBC, not the implementation under test.
        var fixedFixture = Convert.FromBase64String(
            "UldTV0lOMDEAAQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eH9w7NYYOOWoChUtJdI63atzr/VnEgLEsI6hGrCZxp3nTXvz/M6V2pvfL5PfoyiQ6vXmeY+6U7mD98un4uUmbV/P7tj1zC/XyQTCrVqr6If9YKQ5A+VwKsgTNy7ZYCQ75HZAPy+h0cgSwulst5JXFt5BqT/AXGRswLfzVMit/MFe8yQxpaFln6EOHla30F2UjNM5wLAKD3Fcp9nqMYQea/PGJykj43zuYCJgSdMyKwwWvTvvn0V2SE0x/e9SJzraKdA==");
        var fixedDecoded = PortableSettings.Decrypt(fixedFixture, "known fixture password");
        Assert((int)fixedDecoded["port"] == 8091 && fixedDecoded["ftp"] == null && fixedDecoded["tunnel"] == null,
            "Settings encryption format did not decode the independent known-answer fixture.");
        const string backupPassword = "fake backup password only for tests";
        const string ftpPassword = "fake FTP password & Unicode şifre";
        const string cloudflareToken = "fake-cloudflare-token-for-testing";
        var settings = new Dictionary<string, object> {
            { "port", 8081 }, { "tray", true }, { "lan", false }, { "startup", false },
            { "site", @"C:\Test-Site" },
            { "ftp", new Dictionary<string, object> {
                { "host", "ftp.example.test" }, { "port", 21 }, { "user", "fixture" }, { "password", ftpPassword },
                { "tls", true }, { "folder", "/public" }, { "mode", "list" }
            } },
            { "github", new Dictionary<string, object> { { "repository", "example/site" }, { "ref", "main" } } },
            { "tunnel", new Dictionary<string, object> {
                { "binary", "" }, { "address", "https://test.example.test/" }, { "token", cloudflareToken }
            } }
        };
        var encrypted = PortableSettings.Encrypt(settings, backupPassword);
        var path = Path.Combine(root, "settings.rwsbak");
        PortableSettings.AtomicWrite(path, encrypted);
        var roundtrip = PortableSettings.Decrypt(PortableSettings.Read(path), backupPassword);
        Assert((int)roundtrip["port"] == 8081 && (bool)roundtrip["tray"] && !(bool)roundtrip["lan"] &&
            !(bool)roundtrip["startup"] && (string)roundtrip["site"] == @"C:\Test-Site",
            "Settings backup did not restore general settings.");
        var restoredGitHub = (Dictionary<string, object>)roundtrip["github"];
        Assert((string)restoredGitHub["repository"] == "example/site" && (string)restoredGitHub["ref"] == "main",
            "Settings backup did not restore GitHub settings.");
        var ftp = (Dictionary<string, object>)roundtrip["ftp"];
        var tunnel = (Dictionary<string, object>)roundtrip["tunnel"];
        Assert((string)ftp["password"] == ftpPassword && (string)ftp["host"] == "ftp.example.test" &&
            (int)ftp["port"] == 21 && (string)ftp["user"] == "fixture" && (bool)ftp["tls"] &&
            (string)ftp["folder"] == "/public" && (string)ftp["mode"] == "list" &&
            (string)tunnel["token"] == cloudflareToken && (string)tunnel["binary"] == "" &&
            (string)tunnel["address"] == "https://test.example.test/",
            "Settings backup lost FTP or Cloudflare profile fields.");
        var onDisk = System.Text.Encoding.UTF8.GetString(encrypted);
        Assert(!onDisk.Contains(ftpPassword) && !onDisk.Contains(cloudflareToken) && !onDisk.Contains(backupPassword),
            "Settings backup contained unencrypted credentials.");
        RejectSettings(() => PortableSettings.Decrypt(encrypted, "incorrect backup password"), "Wrong password accepted.");
        var tampered = (byte[])encrypted.Clone();
        tampered[40] ^= 1;
        RejectSettings(() => PortableSettings.Decrypt(tampered, backupPassword), "Altered ciphertext accepted.");
        tampered = (byte[])encrypted.Clone();
        tampered[25] ^= 1;
        RejectSettings(() => PortableSettings.Decrypt(tampered, backupPassword), "Altered authenticated IV accepted.");
        RejectSettings(() => PortableSettings.Decrypt(System.Text.Encoding.UTF8.GetBytes(PortableSettings.Encode(settings)), backupPassword),
            "Plaintext settings accepted.");
        RejectSettings(() => PortableSettings.Decrypt(new byte[PortableSettings.MaxFileBytes + 1], backupPassword),
            "Oversized settings accepted.");
        var json = PortableSettings.Encode(settings);
        RejectSettings(() => PortableSettings.Decode(json.Replace("\"schema\":1", "\"schema\":2")), "Unknown schema accepted.");
        RejectSettings(() => PortableSettings.Decode(json.Replace("\"port\":8081", "\"port\":1")), "Invalid port accepted.");
        settings["unknown"] = true;
        RejectSettings(() => PortableSettings.Encode(settings), "Unknown settings field accepted.");
        Console.WriteLine("Encrypted portable settings: credentials, validation, wrong password and tamper rejection passed.");
    }

    private static void RejectSettings(Action action, string message)
    {
        try { action(); }
        catch (CryptographicException) { return; }
        catch (InvalidDataException) { return; }
        throw new InvalidOperationException(message);
    }

    // A WinForms control installs a UI synchronization context on its thread.
    // Keep synchronous waits on HTTP tasks off that thread so continuations can run.
    private static void VerifyFtpDialog(string root)
    {
        Exception failure = null;
        var thread = new System.Threading.Thread(delegate()
        {
            try
            {
                using (var ftp = new FtpSiteWindow(AppDomain.CurrentDomain.BaseDirectory, root))
                {
                    Assert(!ftp.ShowInTaskbar && !ftp.MinimizeBox,
                        "Owned FTP dialog must not create an independent taskbar entry or become stranded minimized.");
                    var terminal = System.Linq.Enumerable.Single(
                        System.Linq.Enumerable.OfType<System.Windows.Forms.RichTextBox>(ftp.Controls));
                    var fileList = System.Linq.Enumerable.Single(
                        System.Linq.Enumerable.OfType<System.Windows.Forms.CheckedListBox>(ftp.Controls));
                    ftp.ClientSize = new System.Drawing.Size(1440, 850);
                    Assert(terminal.Left >= fileList.Right && terminal.Height > fileList.Height,
                        "Wide FTP layout must put the terminal to the right of the file list.");
                    ftp.ClientSize = new System.Drawing.Size(705, 758);
                    Assert(terminal.Top > fileList.Bottom, "Normal FTP layout must put the terminal below the file list.");
                }
            }
            catch (Exception error) { failure = error; }
        });
        thread.IsBackground = true;
        thread.SetApartmentState(System.Threading.ApartmentState.STA);
        thread.Start();
        if (!thread.Join(TimeSpan.FromSeconds(30)))
            throw new TimeoutException("FTP dialog smoke test did not finish.");
        if (failure != null) throw new InvalidOperationException("FTP dialog smoke test failed.", failure);
        Console.WriteLine("FTP dialog taskbar and layout configuration passed.");
    }

    private static ServerWindow.Release ReleaseFixture(string tag, string assetName, bool draft = false, bool prerelease = false)
    {
        return new ServerWindow.Release {
            tag_name = tag, draft = draft, prerelease = prerelease,
            assets = new List<ServerWindow.Asset> {
                new ServerWindow.Asset { name = assetName, size = 100, digest = "sha256:" + new string('a', 64) }
            }
        };
    }

    private static void TestAdvancedReleaseSelection()
    {
        const string advanced = "rust-web-server-advanced-windows-x64-setup.exe";
        const string stable = "rust-web-server-windows-x64-setup.exe";
        var duplicate = ReleaseFixture("rust-advanced-v99.1.1", advanced);
        duplicate.assets.Add(duplicate.assets[0]);
        var invalid = ReleaseFixture("rust-advanced-v99.1.2", advanced);
        invalid.assets[0].digest = "invalid";
        var rejected = new List<ServerWindow.Release> {
            ReleaseFixture("rust-v99.0.0", advanced),
            ReleaseFixture("rust-advanced-v99.0.0", stable),
            ReleaseFixture("rust-advanced-v99.0.1", advanced, draft: true),
            ReleaseFixture("rust-advanced-v99.0.2", advanced, prerelease: true),
            ReleaseFixture("rust-advanced-v1.2.3.4", advanced),
            ReleaseFixture("rust-advanced-v999999999999.0.0", advanced),
            duplicate, invalid
        };
        Assert(ServerWindow.SelectLatestRelease(rejected) == null, "Stable, draft or invalid release accepted by Advanced updater.");
        rejected.Add(ReleaseFixture("rust-advanced-v0.1.1", advanced));
        rejected.Add(ReleaseFixture("rust-advanced-v0.2.0", advanced));
        Assert(ServerWindow.SelectLatestRelease(rejected).tag_name == "rust-advanced-v0.2.0", "Wrong Advanced candidate selected.");
        Console.WriteLine("Independent Advanced update-channel selection passed.");
    }

    private static void TestPartialRuntime(string root)
    {
        var package = Path.Combine(root, "partial-runtime");
        Directory.CreateDirectory(Path.Combine(package, "php"));
        var php = Path.Combine(package, "php", "php.exe");
        var cloudflared = Path.Combine(package, "cloudflared.exe");
        File.WriteAllText(php, "runtime1");
        File.WriteAllText(cloudflared, "tunnel");
        var phpOriginal = Path.Combine(package, "php", "php.ini~orig");
        File.WriteAllText(phpOriginal, "original ini");
        var files = new List<ServerWindow.RuntimeFile> {
            RuntimeFixture(package, "php/php.exe"), RuntimeFixture(package, "cloudflared.exe"),
            RuntimeFixture(package, "php/php.ini~orig")
        };
        var manifest = new ServerWindow.RuntimeManifest { schema = 1, files = files };
        Assert(ServerWindow.RuntimeMatches(package, manifest), "Identical runtime should allow partial update.");
        File.WriteAllText(php, "runtime2"); // Same size, different hash.
        Assert(!ServerWindow.RuntimeMatches(package, manifest), "Changed runtime accepted.");
        File.WriteAllText(php, "runtime1");
        files.Add(new ServerWindow.RuntimeFile { path = "php/../cloudflared.exe", size = 6,
            sha256 = files[1].sha256 });
        Assert(!ServerWindow.RuntimeMatches(package, manifest), "Manifest traversal accepted.");
        files.RemoveAt(files.Count - 1);
        files.Add(files[0]);
        Assert(!ServerWindow.RuntimeMatches(package, manifest), "Duplicate runtime manifest path accepted.");
        files.RemoveAt(files.Count - 1);
        File.Delete(cloudflared);
        Assert(!ServerWindow.RuntimeMatches(package, manifest), "Missing runtime accepted.");
        Console.WriteLine("Windows partial update runtime compatibility tests passed.");
    }

    private static ServerWindow.RuntimeFile RuntimeFixture(string package, string relative)
    {
        var file = Path.Combine(package, relative.Replace('/', Path.DirectorySeparatorChar));
        using (var sha = SHA256.Create())
            return new ServerWindow.RuntimeFile { path = relative, size = new FileInfo(file).Length,
                sha256 = BitConverter.ToString(sha.ComputeHash(File.ReadAllBytes(file))).Replace("-", "") };
    }

    private static void WriteZip(string path, params string[] names)
    {
        using (var zip = ZipFile.Open(path, ZipArchiveMode.Create))
            foreach (var name in names)
                using (var writer = new StreamWriter(zip.CreateEntry(name).Open()))
                    writer.Write("fixture");
    }

    private static void Assert(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
    }
}


