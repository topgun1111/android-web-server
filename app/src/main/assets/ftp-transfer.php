<?php
// Shared FTP reader. Credentials arrive only over stdin, and transfer files stay local.
declare(strict_types=1);

function emit(array $message): void {
    echo json_encode($message, JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE), PHP_EOL;
    flush();
}
function fail(string $message): never { throw new RuntimeException($message); }
function directories(string $path): void {
    if (!is_dir($path) && !mkdir($path, 0700, true) && !is_dir($path)) fail('Yerel klasör oluşturulamadı.');
}
function segment(string $name): string {
    if ($name === '' || $name === '.' || $name === '..' || !preg_match('//u', $name)
        || preg_match('/[\x00-\x1f\x7f<>:"\/\\\\|?*]/', $name) || preg_match('/[. ]$/D', $name)
        || preg_match('/^(?:CON(?:IN\$|OUT\$)?|AUX|PRN|NUL|COM[0-9¹²³]|LPT[0-9¹²³])(?:\.|$)/iu', $name))
        fail('FTP’de bu cihazda güvenli biçimde kaydedilemeyen bir dosya adı var.');
    return $name;
}
function remotePath(string $path): string {
    $parts = explode('/', trim($path, '/'));
    return $parts === [''] ? '/' : '/' . implode('/', array_map('segment', $parts));
}
function child(string $path, string $name): string { return rtrim($path, '/') . '/' . $name; }

final class FtpReader {
    public function __construct(private array $settings) {
        if (!preg_match('/\A(?:[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?)\z/', $settings['host'])
            || $settings['port'] < 1 || $settings['port'] > 65535)
            fail('FTP sunucusu veya port geçersiz.');
    }
    private function request(string $path, array $options): void {
        $url = 'ftp://' . $this->settings['host'] . ':' . $this->settings['port']
            . implode('/', array_map('rawurlencode', explode('/', $path)));
        $curl = curl_init($url);
        $defaults = [
            CURLOPT_USERNAME => $this->settings['user'], CURLOPT_PASSWORD => $this->settings['password'],
            CURLOPT_FTPSSLAUTH => CURLFTPAUTH_TLS, CURLOPT_USE_SSL => $this->settings['tls'] ? CURLUSESSL_ALL : CURLUSESSL_NONE,
            CURLOPT_SSL_VERIFYPEER => true, CURLOPT_SSL_VERIFYHOST => 2, CURLOPT_FTP_SKIP_PASV_IP => true,
            CURLOPT_CONNECTTIMEOUT => 15, CURLOPT_LOW_SPEED_LIMIT => 1, CURLOPT_LOW_SPEED_TIME => 45,
            CURLOPT_FOLLOWLOCATION => false, CURLOPT_NOSIGNAL => true,
        ];
        if (is_file(__DIR__ . '/ftp-ca.pem')) $defaults[CURLOPT_CAINFO] = __DIR__ . '/ftp-ca.pem';
        curl_setopt_array($curl, $options + $defaults);
        if (curl_exec($curl) === false) {
            $code = curl_errno($curl);
            $ftp = curl_getinfo($curl, CURLINFO_RESPONSE_CODE);
            throw new RuntimeException("FTP işlemi tamamlanamadı (bağlantı kodu $code, FTP $ftp).", $code);
        }
    }
    public function list(string $path): array {
        $raw = '';
        $collect = static function ($curl, string $chunk) use (&$raw): int {
            if (strlen($raw) + strlen($chunk) > 16 * 1024 * 1024) return 0;
            $raw .= $chunk;
            return strlen($chunk);
        };
        $machine = true;
        try {
            $this->request(rtrim($path, '/') . '/', [CURLOPT_CUSTOMREQUEST => 'MLSD', CURLOPT_WRITEFUNCTION => $collect]);
        } catch (RuntimeException $error) {
            if (!in_array($error->getCode(), [9, 11, 19, 21], true)) throw $error;
            $machine = false;
            $raw = '';
            $this->request(rtrim($path, '/') . '/', [CURLOPT_CUSTOMREQUEST => 'LIST -a', CURLOPT_WRITEFUNCTION => $collect]);
        }
        $items = [];
        foreach (preg_split('/\r?\n/', $raw) as $line) {
            if ($line === '' || preg_match('/^total \d+$/iD', $line)) continue;
            if ($machine) {
                if (!preg_match('/^((?:[^ ;=]+=[^;]*;)+) (.+)$/D', $line, $m)) fail('FTP dosya listesi okunamadı.');
                $facts = [];
                foreach (explode(';', rtrim($m[1], ';')) as $fact) {
                    [$key, $value] = explode('=', $fact, 2);
                    $facts[strtolower($key)] = $value;
                }
                $type = strtolower($facts['type'] ?? '');
                if (in_array($type, ['cdir', 'pdir'], true)) continue;
                $name = $m[2];
                $size = isset($facts['size']) && ctype_digit($facts['size']) ? (int)$facts['size'] : null;
                $modified = $facts['modify'] ?? '';
            } else {
                if (!preg_match('/^([d-l-])[rwxstST-]{9}[+@.]?\s+\d+\s+\S+\s+\S+\s+(\d+)\s+(\S+\s+\d+\s+[\d:]+)\s+(.+)$/D', $line, $m))
                    fail('FTP sunucusunun dosya listeleme biçimi desteklenmiyor.');
                $type = match ($m[1]) { 'd' => 'dir', '-' => 'file', default => 'link' };
                $size = (int)$m[2];
                $modified = $m[3];
                $name = $m[4];
                if ($name === '.' || $name === '..') continue;
            }
            if ($type !== 'dir' && $type !== 'file') {
                $items[] = ['name' => explode(' -> ', $name, 2)[0], 'kind' => 'unsupported'];
                continue;
            }
            $items[] = ['name' => $name, 'kind' => $type, 'size' => $size, 'modified' => $modified];
        }
        usort($items, static fn($a, $b) => [($a['kind'] !== 'dir'), strtolower($a['name'])] <=> [($b['kind'] !== 'dir'), strtolower($b['name'])]);
        return $items;
    }
    public function retrieve(string $remote, string $partial, int $offset): void {
        $out = fopen($partial, $offset ? 'ab' : 'wb');
        if ($out === false) fail('Yerel geçici dosya açılamadı.');
        try {
            $this->request($remote, [CURLOPT_FILE => $out, CURLOPT_RESUME_FROM => $offset, CURLOPT_TRANSFERTEXT => false]);
        } finally { fclose($out); }
    }
}

function inventory(FtpReader $ftp, array $selection, string $folder, bool $strip): array {
    if (!$selection || count($selection) > 10000) fail('En az bir klasör veya dosya seçin.');
    $entries = [];
    $used = [];
    $walk = function (array $entry, string $remote, string $local, int $depth) use (&$walk, &$entries, &$used, $ftp): void {
        if ($depth > 64 || count($entries) >= 50000) fail('Klasör çok derin veya 50.000 dosya sınırı aşıldı.');
        if ($entry['kind'] === 'unsupported') fail('Seçimde FTP bağlantısı veya desteklenmeyen özel dosya var.');
        if ($local !== '') {
            $id = strtolower($local);
            if (isset($used[$id])) fail('Seçimde aynı yerel ada karşılık gelen dosyalar var.');
            $used[$id] = true;
            $entries[] = $entry + ['remote' => $remote, 'local' => $local];
        }
        if ($entry['kind'] === 'dir') {
            foreach ($ftp->list($remote) as $item) {
                $name = segment($item['name']);
                $walk($item, child($remote, $name), ltrim($local . '/' . $name, '/'), $depth + 1);
            }
        }
    };
    $lookup = array_column($ftp->list($folder), null, 'name');
    foreach ($selection as $selected) {
        $name = segment($selected);
        if (!isset($lookup[$name])) fail('Seçilen dosya FTP’de artık bulunmuyor.');
        $entry = $lookup[$name];
        $walk($entry, child($folder, $name), $strip && count($selection) === 1 && $entry['kind'] === 'dir' ? '' : $name, 0);
    }
    return $entries;
}

function download(FtpReader $ftp, array $entries, string $spool): array {
    directories($spool);
    foreach ($entries as $index => &$entry) {
        if ($entry['kind'] === 'dir') continue;
        $known = is_int($entry['size']);
        $reusable = $known && $entry['modified'] !== '';
        $key = hash('sha256', json_encode([$entry['remote'], $entry['size'], $entry['modified']], JSON_THROW_ON_ERROR));
        $done = $spool . '/' . $key;
        $part = $done . '.part';
        $entry['source'] = $done;
        clearstatcache(true, $done);
        if ($reusable && is_file($done) && filesize($done) === $entry['size']) continue;
        emit(['progress' => $index + 1, 'total' => count($entries)]);
        $last = null;
        for ($attempt = 0; $attempt < 3; $attempt++) {
            clearstatcache(true, $part);
            $offset = $reusable && is_file($part) ? (int)filesize($part) : 0;
            if ($known && $offset >= $entry['size']) $offset = 0;
            try {
                $ftp->retrieve($entry['remote'], $part, $offset);
                clearstatcache(true, $part);
                if ($known && filesize($part) !== $entry['size']) fail('İndirilen dosyanın boyutu FTP’dekiyle eşleşmedi.');
                if (!rename($part, $done)) fail('İndirilen dosya yerelde tamamlanamadı.');
                $last = null;
                break;
            } catch (RuntimeException $error) {
                $last = $error;
                if ($offset && in_array($error->getCode(), [33, 36], true)) @unlink($part);
                if ($attempt < 2) usleep(500000 * ($attempt + 1));
            }
        }
        if ($last !== null) throw $last;
    }
    unset($entry);
    return $entries;
}

function makeZip(array $entries, string $target): void {
    $part = $target . '.part';
    $zip = new ZipArchive();
    if ($zip->open($part, ZipArchive::CREATE | ZipArchive::OVERWRITE) !== true) fail('Geçici ZIP açılamadı.');
    try {
        foreach ($entries as $entry) {
            $ok = $entry['kind'] === 'dir' ? $zip->addEmptyDir($entry['local']) : $zip->addFile($entry['source'], $entry['local']);
            if (!$ok) fail('Bir dosya ZIP’e eklenemedi.');
        }
        if (!$zip->close()) fail('ZIP tamamlanamadı; boş alanı kontrol edin.');
        if ($zip->open($part, ZipArchive::CHECKCONS) !== true) fail('Tamamlanan ZIP doğrulanamadı.');
        $count = $zip->numFiles;
        $zip->close();
        if ($count !== count($entries)) fail('ZIP dosya sayısı beklenenle eşleşmedi.');
        if (!rename($part, $target)) fail('ZIP yerelde kaydedilemedi.');
    } catch (Throwable $error) {
        if (is_file($part)) @unlink($part);
        throw $error;
    }
}

function removeStaging(string $directory): void {
    if (!is_dir($directory)) return;
    foreach (new FilesystemIterator($directory) as $entry) {
        if ($entry->isDir() && !$entry->isLink()) removeStaging($entry->getPathname());
        elseif (!unlink($entry->getPathname())) fail('Geçici dosya temizlenemedi.');
    }
    if (!rmdir($directory)) fail('Geçici klasör temizlenemedi.');
}
function copyTree(string $source, string $target): void {
    if (is_link($source)) fail('Yerel site içinde sembolik bağlantı var.');
    directories($target);
    foreach (new FilesystemIterator($source) as $entry) {
        if ($entry->isLink()) fail('Yerel site içinde sembolik bağlantı var.');
        $out = $target . '/' . $entry->getFilename();
        if ($entry->isDir()) copyTree($entry->getPathname(), $out);
        elseif (!$entry->isFile() || !copy($entry->getPathname(), $out)) fail('Yerel site kopyalanamadı.');
    }
}
function mergeSite(array $entries, string $site): void {
    $stage = $site . '.ftp-stage';
    $backup = $site . '.ftp-recovery';
    if (!is_dir($site) && is_dir($backup) && !rename($backup, $site)) fail('Önceki yerel site kurtarılamadı.');
    removeStaging($stage);
    directories($stage);
    try {
        if (is_dir($site)) copyTree($site, $stage);
        foreach ($entries as $entry) {
            $target = $stage . '/' . $entry['local'];
            if ($entry['kind'] === 'dir') directories($target);
            else {
                directories(dirname($target));
                if (is_dir($target) || !copy($entry['source'], $target)) fail('Seçilen dosya yerel siteye kopyalanamadı.');
            }
        }
        removeStaging($backup);
        if (is_dir($site) && !rename($site, $backup)) fail('Mevcut site yedeklenemedi.');
        if (!rename($stage, $site)) {
            if (is_dir($backup)) @rename($backup, $site);
            fail('Yeni site etkinleştirilemedi.');
        }
        // A failed cleanup cannot make an already completed swap fail.
        try { removeStaging($backup); } catch (Throwable) {}
    } finally { removeStaging($stage); }
}

if (PHP_SAPI !== 'cli') { http_response_code(404); exit; }
ini_set('display_errors', '0');
error_reporting(0);
try {
    $settings = json_decode((string)fgets(STDIN), true, 32, JSON_THROW_ON_ERROR);
    $ftp = new FtpReader($settings);
    $folder = remotePath($settings['folder']);
    if ($settings['mode'] === 'list') {
        emit(['items' => $ftp->list($folder), 'folder' => $folder]);
        exit;
    }
    $mode = $settings['mode'];
    if ($mode !== 'zip' && $mode !== 'copy') fail('Geçersiz FTP işlemi.');
    $root = $settings['work'];
    directories($root);
    $lock = fopen($root . '/transfer.lock', 'c');
    if (!$lock || !flock($lock, LOCK_EX | LOCK_NB)) fail('Başka bir FTP aktarımı yapılıyor.');
    $entries = inventory($ftp, $settings['selected'], $folder, $mode === 'copy');
    $key = hash('sha256', json_encode([$settings['host'], $settings['port'], $settings['user'], $settings['tls'], $folder, $settings['selected']], JSON_THROW_ON_ERROR));
    $spool = $root . '/' . $key;
    $entries = download($ftp, $entries, $spool);
    // Refuse to publish a mixed snapshot if the remote directory changed while reading it.
    if (array_map(static function ($item) { unset($item['source']); return $item; }, $entries)
        !== inventory($ftp, $settings['selected'], $folder, $mode === 'copy'))
        fail('FTP dosyaları aktarım sırasında değişti. Aynı seçimi yeniden deneyin.');
    if ($mode === 'zip') makeZip($entries, $settings['target']);
    else mergeSite($entries, $settings['target']);
    try { removeStaging($spool); } catch (Throwable) {}
    emit(['ok' => true]);
} catch (Throwable $error) {
    emit(['error' => $error instanceof RuntimeException ? $error->getMessage() : 'FTP işlemi tamamlanamadı. Ayarları ve boş disk alanını kontrol edin.']);
    exit(1);
}
