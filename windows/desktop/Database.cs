using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Text;
using System.Threading.Tasks;
using System.Windows.Forms;

// P4.4 Veritabanı penceresi: SQLite dosyalarının listesi, yedek alma ve yedekten geri yükleme.
// Tüm işi çalıştırıcının test edilmiş `--db` komutu yapar (ağ portu yok). Klasör site klasörünün dışındadır;
// PHP sayfaları yolu getenv('RWS_DB_DIR') ile bulur.
internal sealed partial class ServerWindow
{
    private static string DatabaseDirectory
    {
        get
        {
            return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Rust Web Server Advanced", "databases");
        }
    }

    // Çalıştırıcının --db komutu; hata varsa mesajıyla IOException. Arayüz iş parçacığında ÇAĞRILMAZ.
    private static string RunDatabase(params string[] arguments)
    {
        Directory.CreateDirectory(DatabaseDirectory);
        var start = new ProcessStartInfo(RunnerPath) { UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardOutput = true, RedirectStandardError = true, RedirectStandardInput = true,
            StandardOutputEncoding = Encoding.UTF8 };
        var quoted = new StringBuilder("--db " + Quote(DatabaseDirectory));
        foreach (var argument in arguments) quoted.Append(' ').Append(Quote(argument));
        start.Arguments = quoted.ToString();
        using (var process = Process.Start(start))
        {
            process.StandardInput.Close();
            var errors = process.StandardError.ReadToEndAsync();
            var output = process.StandardOutput.ReadToEnd();
            process.WaitForExit();
            if (process.ExitCode != 0) throw new IOException(errors.Result.Trim());
            return output;
        }
    }

    private static string DatabaseSize(string bytes)
    {
        long n;
        if (!long.TryParse(bytes, out n)) return bytes + " B";
        return n >= 1024 ? string.Format(System.Globalization.CultureInfo.InvariantCulture, "{0:0.0} KB", n / 1024.0) : n + " B";
    }

    private static string DescribeDatabases()
    {
        try
        {
            var text = new StringBuilder();
            var list = RunDatabase("list");
            if (list.Trim().Length == 0) text.AppendLine("Henüz veritabanı yok.");
            foreach (var line in list.Split('\n'))
            {
                var c = line.TrimEnd('\r').Split('\t');
                if (c.Length < 4) continue;
                text.Append(c[0]).Append("  ").Append(DatabaseSize(c[1]));
                if (c[2] != "0") text.Append(" (+WAL ").Append(DatabaseSize(c[2])).Append(')');
                if (c[3] != "ok") text.Append("  ! SQLite dosyası değil");
                text.AppendLine();
            }
            text.AppendLine().AppendLine("Sayfalarınız dosyayı getenv('RWS_DB_DIR') klasöründe açar (PDO SQLite).");
            text.AppendLine("Klasör site dışındadır; internetten indirilemez.");
            text.AppendLine("Klasör: " + DatabaseDirectory);
            return text.ToString();
        }
        catch (Exception) { return "Veritabanı bilgisi okunamadı."; }
    }

    private void ShowDatabases()
    {
        var form = new Form { Text = "Veritabanı", Width = 640, Height = 420, StartPosition = FormStartPosition.CenterParent,
            ShowInTaskbar = false };
        var body = new TextBox { Multiline = true, ReadOnly = true, Dock = DockStyle.Fill, ScrollBars = ScrollBars.Vertical,
            Font = new Font("Consolas", 10), Text = "Yükleniyor…" };
        var bar = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 42, FlowDirection = FlowDirection.LeftToRight };
        var backup = new Button { Text = "Yedekle…", Width = 120, Height = 32 };
        var restore = new Button { Text = "Geri yükle…", Width = 120, Height = 32 };
        var close = new Button { Text = "Kapat", Width = 100, Height = 32 };
        bar.Controls.Add(backup);
        bar.Controls.Add(restore);
        bar.Controls.Add(close);
        form.Controls.Add(body);
        form.Controls.Add(bar);
        Func<Task> refresh = async delegate
        {
            var text = await Task.Run(() => DescribeDatabases());
            if (!form.IsDisposed) body.Text = text;
        };
        close.Click += delegate { form.Close(); };
        backup.Click += async delegate
        {
            using (var dialog = new FolderBrowserDialog { Description = "Yedeğin oluşturulacağı klasörü seçin" })
            {
                if (dialog.ShowDialog(form) != DialogResult.OK) return;
                var target = Path.Combine(dialog.SelectedPath, "veritabani-yedek-" + DateTime.Now.ToString("yyyyMMdd-HHmmss"));
                try
                {
                    var count = (await Task.Run(() => RunDatabase("backup", target))).Trim();
                    MessageBox.Show(form, count + " veritabanı yedeklendi:\n" + target, "Veritabanı");
                }
                catch (Exception error)
                {
                    MessageBox.Show(form, "Yedek alınamadı: " + error.Message, "Veritabanı", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                }
            }
            await refresh();
        };
        restore.Click += async delegate
        {
            using (var dialog = new FolderBrowserDialog { Description = "Geri yüklenecek yedek klasörünü seçin (MANIFEST.tsv içeren)" })
            {
                if (dialog.ShowDialog(form) != DialogResult.OK) return;
                if (MessageBox.Show(form, "Şimdiki veritabanları '.before-restore' adıyla saklanıp yedek geri yüklenecek. Önce sunucuyu durdurmanız önerilir. Devam edilsin mi?",
                    "Geri yükle", MessageBoxButtons.YesNo, MessageBoxIcon.Question) != DialogResult.Yes) return;
                var source = dialog.SelectedPath;
                try
                {
                    var count = (await Task.Run(() => RunDatabase("restore", source))).Trim();
                    MessageBox.Show(form, count + " veritabanı geri yüklendi.", "Veritabanı");
                }
                catch (Exception error)
                {
                    MessageBox.Show(form, "Geri yüklenemedi (sunucu çalışıyorsa durdurup yeniden deneyin): " + error.Message,
                        "Veritabanı", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                }
            }
            await refresh();
        };
        var ignored = refresh();
        form.ShowDialog(this);
    }
}
