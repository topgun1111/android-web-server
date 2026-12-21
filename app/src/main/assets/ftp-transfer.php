<?php
// Shared FTP reader. Credentials arrive only over stdin, and transfer files stay local.
declare(strict_types=1);

function emit(array $message): void {
    echo json_encode($message, JSON_THROW_ON_ERROR | JSON_INVALID_UTF8_SUBSTITUTE), PHP_EOL;
    flush();
}
final class TransferPaused extends RuntimeException {}

function paused(): bool {
    $marker = $GLOBALS['pauseMarker'] ?? '';
    if ($marker === '') return false;
    clearstatcache(true, $marker);
    return is_file($marker);
}
function checkpoint(): void {
    if (paused()) throw new TransferPaused('FTP aktarımı duraklatıldı.');
}
function stage(string $status): void {
    checkpoint();
    emit(['status' => $status]);
}
function fileSizeLabel(array $entry): string {
    return is_int($entry['size'] ?? null) ? ' • ' . number_format($entry['size'], 0, ',', '.') . ' bayt' : '';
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

class FtpRequestError extends RuntimeException {
    public function __construct(string $message, int $code, public readonly int $ftpStatus) {
        parent::__construct($message, $code);
    }
    public function retryable(): bool {
        // Retry transport failures and temporary FTP replies, not bad credentials,
        // missing files, local write failures, or certificate validation errors.
        return ($this->ftpStatus >= 400 && $this->ftpStatus < 500)
            || in_array($this->getCode(), [6, 7, 8, 18, 28, 35, 52, 55, 56], true);
    }
    public function unsupportedCommand(): bool {
        return in_array($this->ftpStatus, [500, 501, 502, 504, 550], true)
            && in_array($this->getCode(), [9, 11, 19, 21], true);
    }
}
final class FtpDataTlsError extends FtpRequestError {}

function ftpRetryDelay(int $attempt): void {
    // Check for pause during backoff, not only when the next request begins.
    $delay = min(20, 5 * (1 << $attempt));
    for ($step = 0; $step < $delay; $step++) {
        checkpoint();
        usleep(100000);
    }
    checkpoint();
}

final class FtpReader {
    private ?CurlHandle $connection = null;
    private bool $useEpsv = true;
    private bool $machineListing = true;
    private bool $fileTimeSupported = true;

    public function __construct(private array $settings) {
        if (!preg_match('/\A(?:[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?)\z/', $settings['host'])
            || $settings['port'] < 1 || $settings['port'] > 65535)
            fail('FTP sunucusu veya port geçersiz.');
    }
    private function request(string $path, array $options): CurlHandle {
        $url = 'ftp://' . $this->settings['host'] . ':' . $this->settings['port']
            . implode('/', array_map('rawurlencode', explode('/', $path)));
        checkpoint();
        $curl = $this->connection ??= curl_init();
        curl_reset($curl);
        $defaults = [
            CURLOPT_URL => $url, CURLOPT_FTP_USE_EPSV => $this->useEpsv,
            CURLOPT_USERNAME => $this->settings['user'], CURLOPT_PASSWORD => $this->settings['password'],
            CURLOPT_FTPSSLAUTH => CURLFTPAUTH_TLS, CURLOPT_USE_SSL => $this->settings['tls'] ? CURLUSESSL_ALL : CURLUSESSL_NONE,
            CURLOPT_SSL_VERIFYPEER => true, CURLOPT_SSL_VERIFYHOST => 2, CURLOPT_FTP_SKIP_PASV_IP => true,
            CURLOPT_CONNECTTIMEOUT => 15, CURLOPT_LOW_SPEED_LIMIT => 1, CURLOPT_LOW_SPEED_TIME => 45,
            CURLOPT_FOLLOWLOCATION => false, CURLOPT_NOSIGNAL => true,
            CURLOPT_TCP_KEEPALIVE => 1, CURLOPT_TCP_KEEPIDLE => 30, CURLOPT_TCP_KEEPINTVL => 15,
            CURLOPT_BUFFERSIZE => 128 * 1024,
            CURLOPT_NOPROGRESS => false, CURLOPT_PROGRESSFUNCTION => static fn() => paused() ? 1 : 0,
        ];
        if (is_file(__DIR__ . '/ftp-ca.pem')) $defaults[CURLOPT_CAINFO] = __DIR__ . '/ftp-ca.pem';
        $addresses = [];
        foreach ($this->settings['resolved'] ?? [] as $ip) {
            if (filter_var($ip, FILTER_VALIDATE_IP, FILTER_FLAG_IPV4)) $addresses[] = $ip;
            elseif (filter_var($ip, FILTER_VALIDATE_IP, FILTER_FLAG_IPV6)) $addresses[] = "[$ip]";
        }
        if ($addresses && !filter_var($this->settings['host'], FILTER_VALIDATE_IP)) {
            $defaults[CURLOPT_RESOLVE] = [$this->settings['host'] . ':' . $this->settings['port'] . ':' . implode(',', $addresses)];
        }
        curl_setopt_array($curl, $options + $defaults);
        if (curl_exec($curl) === false) {
            checkpoint();
            $code = curl_errno($curl);
            $ftp = curl_getinfo($curl, CURLINFO_RESPONSE_CODE);
            $this->connection = null;
            if ($this->settings['tls'] && $code === CURLE_SSL_CONNECT_ERROR && in_array($ftp, [125, 150], true)) {
                $this->useEpsv = false;
                throw new FtpDataTlsError("FTPS veri kanalı kurulamadı: $path (bağlantı kodu $code, FTP $ftp).", $code, $ftp);
            }
            if ($code === CURLE_COULDNT_RESOLVE_HOST)
                throw new FtpRequestError('FTP sunucu adı çözümlenemedi. Sunucu adresini ve internet bağlantısını kontrol edin.', $code, $ftp);
            throw new FtpRequestError("FTP işlemi tamamlanamadı (bağlantı kodu $code, FTP $ftp).", $code, $ftp);
        }
        return $curl;
    }
    public function list(string $path): array {
        $raw = '';
        $collect = static function ($curl, string $chunk) use (&$raw): int {
            if (strlen($raw) + strlen($chunk) > 16 * 1024 * 1024) return 0;
            $raw .= $chunk;
            return strlen($chunk);
        };
        if ($this->machineListing) {
            try {
                $this->listRequest($path, 'MLSD', $collect, $raw);
            } catch (FtpRequestError $error) {
                if (!$error->unsupportedCommand()) throw $error;
                $this->machineListing = false;
            }
        }
        $machine = $this->machineListing;
        if (!$machine) $this->listRequest($path, 'LIST -a', $collect, $raw);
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
                if (!preg_match('/^[0-9]{14}(?:\.[0-9]+)?$/D', $modified)) $modified = '';
                elseif (str_contains($modified, '.')) $modified = rtrim(rtrim($modified, '0'), '.');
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
            $item = ['name' => $name, 'kind' => $type, 'size' => $size, 'modified' => $modified];
            if (!$machine) {
                // LIST timestamps omit seconds (often even the year). Never use one
                // as proof that a file or an interrupted partial is still current.
                $item['listed'] = $modified;
                $item['modified'] = $type === 'file' ? $this->fileTime(child($path, segment($name))) : '';
            }
            $items[] = $item;
        }
        usort($items, static fn($a, $b) => [($a['kind'] !== 'dir'), strtolower($a['name'])] <=> [($b['kind'] !== 'dir'), strtolower($b['name'])]);
        return $items;
    }
    private function listRequest(string $path, string $command, callable $collect, string &$raw): void {
        $options = [CURLOPT_CUSTOMREQUEST => $command, CURLOPT_WRITEFUNCTION => $collect];
        for ($attempt = 0; ; $attempt++) {
            $raw = '';
            try {
                $this->request(rtrim($path, '/') . '/', $options);
                return;
            } catch (FtpRequestError $error) {
                if ($attempt >= 3 || !$error->retryable()) throw $error;
                stage('FTP klasör bağlantısı yeniden kuruluyor: ' . $path . ' • ' . ($attempt + 2) . ' / 4');
                ftpRetryDelay($attempt);
            }
        }
    }
    private function fileTime(string $path): string {
        if (!$this->fileTimeSupported) return '';
        try {
            $curl = $this->request($path, [CURLOPT_NOBODY => true, CURLOPT_FILETIME => true, CURLOPT_RETURNTRANSFER => true]);
            $timestamp = curl_getinfo($curl, CURLINFO_FILETIME);
            // If MDTM is unavailable, content is compared conservatively instead.
            if (!is_int($timestamp) || $timestamp < 0) return '';
            return gmdate('YmdHis', $timestamp);
        } catch (FtpRequestError $error) {
            if ($error->unsupportedCommand()) $this->fileTimeSupported = false;
            return '';
        }
    }
    public function retrieve(string $remote, string $partial, int $offset): void {
        $out = fopen($partial, $offset ? 'ab' : 'wb');
        if ($out === false) fail('Yerel geçici dosya açılamadı.');
        try {
            $last = 0;
            $progress = static function ($curl, $total, $received) use (&$last, $offset, $remote): int {
                if (paused()) return 1;
                $now = microtime(true);
                if ($received > 0 && $now - $last >= 0.5) {
                    $last = $now;
                    $size = number_format(($received + $offset) / 1048576, 1);
                    $expected = $total > 0 ? ' / ' . number_format(($total + $offset) / 1048576, 1) : '';
                    emit(['status' => "İndiriliyor: $remote • $size$expected MB"]);
                }
                return 0;
            };
            $this->request($remote, [CURLOPT_FILE => $out, CURLOPT_RESUME_FROM => $offset,
                CURLOPT_TRANSFERTEXT => false, CURLOPT_NOPROGRESS => false, CURLOPT_PROGRESSFUNCTION => $progress]);
            if (!fflush($out)) fail('Yerel geçici dosya kaydedilemedi.');
        } finally { fclose($out); }
    }
}

function defaultFtpSelection(array $rootItems, string $folder): array {
    $available = array_column($rootItems, 'kind', 'name');
    if ($folder === '/' && ($available['htdocs'] ?? '') === 'dir') return [['htdocs'], true];
    return [array_map('strval', array_keys(array_filter($available, static fn($kind) => $kind !== 'unsupported'))), false];
}

function inventory(FtpReader $ftp, array $selection, string $folder, bool $strip, ?array $rootItems = null): array {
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
            if ($entry['kind'] === 'file') stage('BULUNDU: ' . $remote . fileSizeLabel($entry));
        }
        if ($entry['kind'] === 'dir') {
            stage('Klasör taranıyor: ' . $remote);
            foreach ($ftp->list($remote) as $item) {
                $name = segment($item['name']);
                $walk($item, child($remote, $name), ltrim($local . '/' . $name, '/'), $depth + 1);
            }
        }
    };
    $lookup = array_column($rootItems ?? $ftp->list($folder), null, 'name');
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
    $total = count(array_filter($entries, static fn($entry) => $entry['kind'] === 'file'));
    $index = 0;
    foreach ($entries as &$entry) {
        if ($entry['kind'] === 'dir') continue;
        $index++;
        $known = is_int($entry['size']);
        $reusable = $known && $entry['modified'] !== '';
        $key = hash('sha256', json_encode([$entry['remote'], $entry['size'], $entry['modified']], JSON_THROW_ON_ERROR));
        $done = $spool . '/' . $key;
        $part = $done . '.part';
        $entry['source'] = $done;
        clearstatcache(true, $done);
        $label = '[' . $index . '/' . $total . '] ' . $entry['remote'] . fileSizeLabel($entry);
        if ($reusable && is_file($done) && filesize($done) === $entry['size']) {
            stage('ÖNBELLEKTEN: ' . $label);
            continue;
        }
        stage('İNDİRİLİYOR: ' . $label);
        $last = null;
        for ($attempt = 0; $attempt < 4; $attempt++) {
            clearstatcache(true, $part);
            $offset = $reusable && is_file($part) ? (int)filesize($part) : 0;
            if ($known && $offset >= $entry['size']) $offset = 0;
            try {
                if ($offset > 0) stage('DEVAM: ' . $entry['remote'] . ' • ' . $offset . ' bayttan');
                $ftp->retrieve($entry['remote'], $part, $offset);
                clearstatcache(true, $part);
                if ($known && filesize($part) !== $entry['size'])
                    throw new FtpRequestError('İndirilen dosyanın boyutu FTP’dekiyle eşleşmedi.', 18, 0);
                if (!rename($part, $done)) fail('İndirilen dosya yerelde tamamlanamadı.');
                $last = null;
                stage('İNDİRİLDİ: ' . $label);
                break;
            } catch (RuntimeException $error) {
                if ($error instanceof TransferPaused) throw $error;
                $last = $error;
                $restart = $offset && in_array($error->getCode(), [31, 33, 36], true);
                if ($restart && is_file($part) && !unlink($part)) fail('Geçici dosya sıfırlanamadı.');
                if (!$restart && (!$error instanceof FtpRequestError || !$error->retryable())) throw $error;
                if ($attempt < 3) {
                    stage('TEKRAR: ' . $entry['remote'] . ' • ' . ($attempt + 2) . ' / 4 · ' . $error->getMessage());
                    ftpRetryDelay($attempt);
                }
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
            checkpoint();
            stage('ZIP EKLENİYOR: ' . $entry['local']);
            $ok = $entry['kind'] === 'dir' ? $zip->addEmptyDir($entry['local']) : $zip->addFile($entry['source'], $entry['local']);
            if (!$ok) fail('Bir dosya ZIP’e eklenemedi.');
        }
        stage('ZIP yazılıyor…');
        if (!$zip->close()) fail('ZIP tamamlanamadı; boş alanı kontrol edin.');
        if ($zip->open($part, ZipArchive::CHECKCONS) !== true) fail('Tamamlanan ZIP doğrulanamadı.');
        $count = $zip->numFiles;
        $zip->close();
        if ($count !== count($entries)) fail('ZIP dosya sayısı beklenenle eşleşmedi.');
        checkpoint();
        if (!rename($part, $target)) fail('ZIP yerelde kaydedilemedi.');
    } catch (Throwable $error) {
        if (is_file($part)) @unlink($part);
        throw $error;
    }
}

function ftpStamp(array $entry): array {
    return [$entry['remote'], $entry['size'], $entry['modified']];
}

function ftpBaseline(string $root, array $settings): string {
    $key = hash('sha256', json_encode([$settings['host'], $settings['port'], $settings['user'],
        $settings['tls'], $settings['target']], JSON_THROW_ON_ERROR));
    return $root . '/baseline-' . $key . '.json';
}

// Hash large local files in chunks so slow Android storage remains observable and pausable.
function ftpHashWithProgress(string $path, string $label, bool $interruptible = true): string|false {
    $file = fopen($path, 'rb');
    if ($file === false) return false;
    $hash = hash_init('sha256');
    $size = filesize($path);
    $read = 0;
    $last = microtime(true);
    try {
        while (!feof($file)) {
            if ($interruptible) checkpoint();
            $chunk = fread($file, 1024 * 1024);
            if ($chunk === false || ($chunk === '' && !feof($file))) return false;
            hash_update($hash, $chunk);
            $read += strlen($chunk);
            $now = microtime(true);
            if ($now - $last >= 1.0) {
                emit(['status' => $label . ' • ' . number_format($read / 1048576, 1)
                    . ($size === false ? '' : ' / ' . number_format($size / 1048576, 1)) . ' MB']);
                $last = $now;
            }
        }
        if ($interruptible) checkpoint();
        return hash_final($hash);
    } finally { fclose($file); }
}

function ftpUnchanged(array $entry, array $baseline, string $site): bool {
    $saved = $baseline[$entry['local']] ?? null;
    $local = $site . '/' . $entry['local'];
    if ($entry['kind'] === 'dir') return is_dir($local) && !is_link($local);
    if (!is_array($saved) || !is_int($entry['size']) || $entry['modified'] === ''
        || ($saved['remote'] ?? null) !== ftpStamp($entry)
        || !is_file($local) || is_link($local) || filesize($local) !== $entry['size']) return false;
    $hash = ftpHashWithProgress($local, 'YEREL İÇERİK KONTROLÜ: ' . $entry['remote']);
    return $hash !== false && $hash === ($saved['hash'] ?? null);
}

function ftpFileHashMatches(string $path, string $source): bool {
    if (!is_file($path) || is_link($path) || filesize($path) !== filesize($source)) return false;
    $hash = ftpHashWithProgress($path, 'YEREL İÇERİK: ' . $path);
    return $hash !== false && $hash === ftpHashWithProgress($source, 'İNDİRİLEN İÇERİK: ' . $path);
}

function rememberFtpCopy(string $manifest, array $baseline, array $entries, string $site): void {
    foreach ($entries as $entry) {
        if ($entry['kind'] !== 'file') continue;
        $local = $site . '/' . $entry['local'];
        // The site is already committed, so do not interrupt manifest recording here.
        emit(['status' => 'KAYIT DOĞRULANIYOR: ' . $entry['local']]);
        $source = ftpHashWithProgress($entry['source'], 'İNDİRME KAYDI: ' . $entry['local'], false);
        if ($source !== false && is_file($local) && !is_link($local)
            && ftpHashWithProgress($local, 'YEREL KOPYA KAYDI: ' . $entry['local'], false) === $source) {
            $baseline[$entry['local']] = ['remote' => ftpStamp($entry), 'hash' => $source];
        } else {
            unset($baseline[$entry['local']]);
        }
    }
    $part = $manifest . '.tmp';
    if (file_put_contents($part, json_encode($baseline, JSON_THROW_ON_ERROR)) === false || !rename($part, $manifest)) {
        @unlink($part);
        fail('Aktarım tamamlandı ancak değişiklik kaydı kaydedilemedi.');
    }
}

function ftpConflicts(array $entries, string $site, string $policy): array {
    $count = 0;
    $identical = 0;
    $reserved = [];
    foreach ($entries as $entry) $reserved[strtolower($entry['local'])] = true;
    $chosen = [];
    foreach ($entries as $entry) {
        checkpoint();
        $path = $site . '/' . $entry['local'];
        if ($entry['kind'] === 'file' && is_file($path) && !is_link($path)) {
            $count++;
            if ($policy === '') {
                if (filesize($path) === filesize($entry['source'])) {
                    $hash = hash_file('sha256', $path);
                    if ($hash !== false && $hash === hash_file('sha256', $entry['source'])) $identical++;
                }
            } elseif ($policy === 'skip') {
                stage('ATLANDI (çakışma): ' . $entry['remote']);
                continue;
            } elseif ($policy === 'both') {
                $directory = dirname($entry['local']);
                $name = basename($entry['local']);
                $dot = strrpos($name, '.');
                $base = $dot > 0 ? substr($name, 0, $dot) : $name;
                $extension = $dot > 0 ? substr($name, $dot) : '';
                for ($n = 1; ; $n++) {
                    $candidate = ($directory === '.' ? '' : $directory . '/') . $base . ' (FTP ' . $n . ')' . $extension;
                    $candidatePath = $site . '/' . $candidate;
                    $key = strtolower($candidate);
                    if (!isset($reserved[$key]) && !file_exists($candidatePath) && !is_link($candidatePath)) break;
                    if ($n >= 10000) fail('FTP kopyası için uygun dosya adı bulunamadı.');
                }
                $entry['local'] = $candidate;
                $reserved[$key] = true;
            }
        }
        $chosen[] = $entry;
    }
    return [$chosen, $count, $identical];
}

function removeStaging(string $directory): void {
    if (!is_dir($directory)) return;
    foreach (new FilesystemIterator($directory) as $entry) {
        if ($entry->isDir() && !$entry->isLink()) removeStaging($entry->getPathname());
        elseif (!unlink($entry->getPathname())) fail('Geçici dosya temizlenemedi.');
    }
    if (!rmdir($directory)) fail('Geçici klasör temizlenemedi.');
}
function copyTree(string $source, string $target, array $omitted = [], string $prefix = ''): void {
    if (is_link($source)) fail('Yerel site içinde sembolik bağlantı var.');
    directories($target);
    foreach (new FilesystemIterator($source) as $entry) {
        if ($entry->isLink()) fail('Yerel site içinde sembolik bağlantı var.');
        checkpoint();
        $name = $entry->getFilename();
        $out = $target . '/' . $name;
        $relative = $prefix . $name;
        if ($entry->isDir()) copyTree($entry->getPathname(), $out, $omitted, $relative . '/');
        elseif (!$entry->isFile()) fail('Yerel site kopyalanamadı.');
        elseif (!isset($omitted[$relative])) {
            stage('KORUNUYOR: ' . $relative);
            if (!copy($entry->getPathname(), $out)) fail('Yerel site kopyalanamadı.');
            // Unchanged files should retain their original modification time.
            @touch($out, $entry->getMTime());
        }
    }
}
function mergeSite(array $entries, string $site, array $removed = [], bool $showPaths = false, bool $external = false): void {
    $suffix = $external ? '.aws-' . bin2hex(random_bytes(16)) : '';
    $stage = $site . '.ftp-stage' . $suffix;
    $backup = $site . '.ftp-recovery' . $suffix;
    if ($external && (file_exists($stage) || is_link($stage) || file_exists($backup) || is_link($backup))) fail('Geçici klasör çakışması.');
    if (!is_dir($site) && is_dir($backup) && !rename($backup, $site)) fail('Önceki yerel site kurtarılamadı.');
    removeStaging($stage);
    directories($stage);
    try {
        // Files that will be replaced or removed need not be copied to staging.
        // The live site is untouched until the final directory swap.
        $omitted = array_fill_keys($removed, true);
        foreach ($entries as $entry) if ($entry['kind'] === 'file') $omitted[$entry['local']] = true;
        if (is_dir($site)) copyTree($site, $stage, $omitted);
        foreach ($removed as $relative) {
            $file = $stage . '/' . $relative;
            if (is_file($file) && !unlink($file)) fail('Eski site dosyası kaldırılamadı.');
        }
        foreach ($entries as $entry) {
            checkpoint();
            $target = $stage . '/' . $entry['local'];
            if ($entry['kind'] === 'dir') directories($target);
            else {
                stage('KOPYALANIYOR: ' . ($showPaths ? $entry['remote'] . ' → ' : '') . $site . '/' . $entry['local']);
                directories(dirname($target));
                if (is_dir($target) || !copy($entry['source'], $target)) fail('Seçilen dosya yerel siteye kopyalanamadı.');
                stage('HAZIR: ' . $entry['local']);
            }
        }
        stage('Yerel site etkinleştiriliyor…');
        removeStaging($backup);
        if (is_dir($site) && !rename($site, $backup)) fail('Mevcut site yedeklenemedi.');
        if (!rename($stage, $site)) {
            if (is_dir($backup) && !@rename($backup, $site)) fail('Yeni site etkinleştirilemedi. Önceki site: ' . basename($backup));
            fail('Yeni site etkinleştirilemedi.');
        }
        emit(['status' => 'Yerel site etkinleştirildi. Eski geçici kopya temizleniyor…']);
        // A failed cleanup cannot make an already completed swap fail.
        try { removeStaging($backup); } catch (Throwable) {}
    } finally { removeStaging($stage); }
}

/** Java tarafında çözülen api.github.com adresleri (PRoot içinde PHP DNS çözemeyebilir). */
function githubResolved(?array $addresses = null): array {
    static $known = [];
    if ($addresses !== null) {
        $known = [];
        foreach ($addresses as $ip) {
            if (!is_string($ip)) continue;
            if (filter_var($ip, FILTER_VALIDATE_IP, FILTER_FLAG_IPV4)) $known[] = $ip;
            elseif (filter_var($ip, FILTER_VALIDATE_IP, FILTER_FLAG_IPV6)) $known[] = "[$ip]";
        }
    }
    return $known;
}

function githubRequest(string $url, string $token, string $accept, ?string $destination = null): string {
    $curl = curl_init('https://api.github.com/' . $url);
    $headers = ['Accept: ' . $accept];
    if ($token !== '') $headers[] = 'Authorization: Bearer ' . $token;
    $options = [CURLOPT_USERAGENT => 'Rust-Web-Server', CURLOPT_HTTPHEADER => $headers,
        CURLOPT_FOLLOWLOCATION => false, CURLOPT_CONNECTTIMEOUT => 15, CURLOPT_TIMEOUT => 120,
        CURLOPT_LOW_SPEED_LIMIT => 1, CURLOPT_LOW_SPEED_TIME => 25,
        CURLOPT_RETURNTRANSFER => true];
    if (is_file(__DIR__ . '/ftp-ca.pem')) $options[CURLOPT_CAINFO] = __DIR__ . '/ftp-ca.pem';
    if (githubResolved()) $options[CURLOPT_RESOLVE] = ['api.github.com:443:' . implode(',', githubResolved())];
    $output = null;
    if ($destination !== null) {
        $output = fopen($destination, 'wb');
        if ($output === false) fail('Geçici GitHub dosyası oluşturulamadı.');
        $options[CURLOPT_RETURNTRANSFER] = false;
        $options[CURLOPT_FILE] = $output;
    }
    try {
        curl_setopt_array($curl, $options);
        $result = curl_exec($curl);
        $status = curl_getinfo($curl, CURLINFO_RESPONSE_CODE);
        if ($result === false) {
            $code = curl_errno($curl);
            if ($code === CURLE_OPERATION_TIMEDOUT) fail('GitHub bağlantısı zaman aşımına uğradı. Ağ bağlantısını kontrol edip tekrar deneyin.');
            fail("GitHub bağlantısı tamamlanamadı (bağlantı kodu $code).");
        }
        if ($status !== 200) fail("GitHub isteği başarısız (HTTP $status). Depoyu, dalı ve erişim iznini kontrol edin.");
        return is_string($result) ? $result : '';
    } finally {
        if (is_resource($output)) fclose($output);
    }
}

function gitSha(string $value): string {
    if (!preg_match('/^[0-9a-f]{40}$/D', $value)) fail('GitHub sürümü doğrulanamadı.');
    return $value;
}

function githubTree(string $api, string $token, string $sha): array {
    $commit = json_decode(githubRequest($api . '/git/commits/' . gitSha($sha), $token, 'application/vnd.github+json'), true, 32, JSON_THROW_ON_ERROR);
    $tree = json_decode(githubRequest($api . '/git/trees/' . gitSha($commit['tree']['sha']) . '?recursive=1', $token, 'application/vnd.github+json'), true, 32, JSON_THROW_ON_ERROR);
    return githubTreeEntries($tree);
}

function githubTreeEntries(array $tree): array {
    if (!isset($tree['tree']) || !empty($tree['truncated'])) fail('GitHub dosya listesi eksik. Tüm siteyi çekin.');
    $files = [];
    $skipped = [];
    foreach ($tree['tree'] as $item) {
        if ($item['type'] === 'tree') continue;
        $path = $item['path'];
        if (preg_match('~^(data|disiplin/data|chat/msgs\.json)(/|$)~iD', $path)) continue;
        $id = function_exists('mb_strtolower') ? mb_strtolower($path, 'UTF-8') : strtolower($path);
        if ($item['type'] !== 'blob' || !in_array((string)$item['mode'], ['100644', '100755'], true)) {
            $skipped[$id] = $path;
            continue;
        }
        $path = implode('/', array_map('segment', explode('/', $path)));
        if (isset($files[$id])) fail('GitHub dosya adları bu cihazda çakışıyor.');
        $files[$id] = ['path' => $path, 'sha' => gitSha($item['sha']), 'size' => (int)$item['size']];
    }
    return [$files, $skipped];
}

function gitFileMatches(string $file, array $entry): bool {
    if (!is_file($file) || is_link($file) || filesize($file) !== $entry['size']) return false;
    $hash = hash_init('sha1');
    hash_update($hash, "blob " . $entry['size'] . "\0");
    return hash_update_file($hash, $file) && hash_final($hash) === $entry['sha'];
}

function reviewEntry(string $source, string $destination, array $entry): string {
    $exists = file_exists($destination) || is_link($destination);
    $kind = $entry['kind'] ?? 'file';
    $label = $kind === 'dir' ? 'Yeni klasör' : ($exists ? 'Güncellenen dosya' : 'Yeni dosya');
    if (!empty($entry['verify'])) $label = 'İçeriği doğrulanacak dosya';
    if ($kind === 'file' && is_int($entry['size'])) $label .= ' · ' . number_format($entry['size'], 0, ',', '.') . ' bayt';
    if ($exists && is_file($destination) && !is_link($destination)) {
        $previous = filesize($destination);
        if ($previous !== false) $label .= ' · yerelde ' . number_format($previous, 0, ',', '.') . ' bayt';
    }
    $displayTime = ($entry['modified'] ?? '') ?: ($entry['listed'] ?? '');
    if ($displayTime !== '') $label .= ' · FTP zamanı ' . $displayTime;
    return "$label\n$source → $destination";
}

function syncCounts(int $remote, string $site): array {
    $local = 0;
    emit(['status' => 'Yerel dosya sayısı hesaplanıyor…']);
    $last = microtime(true);
    try {
        if (is_dir($site)) {
            $files = new RecursiveIteratorIterator(new RecursiveDirectoryIterator($site, FilesystemIterator::SKIP_DOTS));
            foreach ($files as $file) {
                if ($file->isFile() && !$file->isLink()) $local++;
                $now = microtime(true);
                if ($now - $last >= 1.0) {
                    emit(['status' => 'Yerel dosya sayılıyor: ' . $local]);
                    $last = $now;
                }
            }
        }
    } catch (UnexpectedValueException $error) {
        $local = null;
    }
    return ['remoteFiles' => $remote, 'localFiles' => $local,
        'totals' => 'Uzak kaynakta taranan dosya: ' . $remote . "\nYerel site klasöründeki dosya: " . ($local ?? 'Sayılamadı')];
}

// Directory timestamps, LIST display text and server listing order are not file revisions.
function ftpSnapshotFacts(array $entries): array {
    $facts = [];
    foreach ($entries as $entry) {
        $fact = [$entry['remote'], $entry['kind']];
        if ($entry['kind'] === 'file') {
            $modified = $entry['modified'];
            if (str_contains($modified, '.')) $modified = rtrim(rtrim($modified, '0'), '.');
            $fact[] = $entry['size'];
            $fact[] = $modified;
        }
        $facts[$entry['local']] = $fact;
    }
    ksort($facts, SORT_STRING);
    return $facts;
}

function ftpReviewFacts(array $entries, string $site): array {
    $facts = [];
    $total = count($entries);
    $index = 0;
    foreach ($entries as $entry) {
        checkpoint();
        $local = $site . '/' . $entry['local'];
        $label = 'ONAY İÇİN DOĞRULAMA [' . (++$index) . '/' . $total . ']: ' . $entry['remote'];
        stage($label);
        if (is_link($local)) $state = ['link', readlink($local)];
        elseif (is_file($local)) $state = ['file', ftpHashWithProgress($local, $label)];
        elseif (is_dir($local)) $state = ['dir'];
        else $state = [file_exists($local) ? 'other' : 'missing'];
        $facts[$entry['local']] = $state;
    }
    ksort($facts, SORT_STRING);
    return $facts;
}

function changeReview(array $paths, array $version, array $context, array $settings): ?array {
    if (empty($settings['scan']) && !isset($settings['review'])) return null;
    $review = hash('sha256', json_encode([$paths, $version, $context], JSON_THROW_ON_ERROR));
    if (!empty($settings['scan'])) {
        $label = count($paths) . " değişiklik\n\n" . implode("\n\n", $paths);
        return ['review' => $review, 'changed' => count($paths), 'summary' => $label];
    }
    if (!hash_equals($review, $settings['review'])) fail('Dosyalar taramadan sonra değişti. Tekrar tarayın.');
    return null;
}

function githubSite(array $settings): array {
    githubResolved(is_array($settings['resolved'] ?? null) ? $settings['resolved'] : []);
    $repo = $settings['repository'];
    $token = $settings['token'];
    if (!preg_match('~^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+$~D', $repo)
        || !preg_match('/^[A-Za-z0-9_]*$/D', $token)) fail('GitHub ayarları geçersiz.');
    $api = 'repos/' . $repo;
    $ref = $settings['ref'];
    if ($ref === '') {
        $meta = json_decode(githubRequest($api, $token, 'application/vnd.github+json'), true, 32, JSON_THROW_ON_ERROR);
        $ref = $meta['default_branch'];
    }
    $head = json_decode(githubRequest($api . '/commits/' . rawurlencode($ref), $token, 'application/vnd.github+json'), true, 32, JSON_THROW_ON_ERROR);
    $sha = gitSha($head['sha']);
    if ($settings['mode'] === 'github-head') return ['sha' => $sha];
    $previous = !empty($settings['sync']) ? '' : $settings['previous'];
    $site = $settings['target'];
    stage('GitHub dosyaları yerel siteyle karşılaştırılıyor…');
    [$new, $skipped] = githubTree($api, $token, $sha);
    [$old] = $previous === '' || $previous === $sha ? [[], []] : githubTree($api, $token, gitSha($previous));
    $removed = [];
    foreach ($old as $id => $entry) {
        if (isset($new[$id]) && $new[$id]['path'] === $entry['path']) continue;
        $protected = (string)$id;
        while ($protected !== '.' && !isset($skipped[$protected])) $protected = dirname($protected);
        if ($protected === '.' && gitFileMatches($site . '/' . $entry['path'], $entry)) $removed[] = $entry['path'];
    }
    $pending = array_filter($new, static fn($entry) => !gitFileMatches($site . '/' . $entry['path'], $entry));
    $paths = [];
    foreach ($pending as $entry) {
        $paths[] = reviewEntry($entry['path'], $site . '/' . $entry['path'], $entry);
    }
    foreach ($removed as $path) $paths[] = "Kaldırılacak dosya\n" . $site . '/' . $path;
    $review = changeReview($paths, [$sha], [$repo, $site], $settings);
    if ($review !== null) {
        $review['summary'] = $repo . ' · ' . substr($sha, 0, 12) . "\n" . $review['summary'];
        if ($skipped) {
            $review['summary'] .= "\n\nAtlanan özel GitHub kayıtları: " . count($skipped) . "\n"
                . implode("\n", array_slice($skipped, 0, 10));
        }
        if (!empty($settings['sync']) && !$paths) $review['summary'] .= "\n" . syncCounts(count($new), $site)['totals'];
        return $review + ['sha' => $sha];
    }
    if (!$paths) return ['sha' => $sha, 'changed' => 0] + (!empty($settings['sync']) ? syncCounts(count($new), $site) : []);
    $work = $settings['work'] . '/github-' . bin2hex(random_bytes(12));
    directories($work);
    try {
        $entries = [];
        foreach ($pending as $entry) {
            $source = $work . '/' . count($entries);
            stage('GitHub ' . (count($entries) + 1) . '/' . count($pending) . ' indiriliyor: ' . $entry['path']);
            try {
                githubRequest($api . '/git/blobs/' . $entry['sha'], $token, 'application/vnd.github.raw+json', $source);
            } catch (RuntimeException $error) {
                fail($entry['path'] . ' — ' . $error->getMessage());
            }
            $hash = hash_init('sha1');
            hash_update($hash, "blob " . $entry['size'] . "\0");
            if (filesize($source) !== $entry['size'] || !hash_update_file($hash, $source) || hash_final($hash) !== $entry['sha'])
                fail('GitHub dosyası doğrulanamadı.');
            $entries[] = ['local' => $entry['path'], 'kind' => 'file', 'source' => $source];
        }
        if ($entries || $removed) {
            stage('İndirme tamamlandı. Yerel site kopyası hazırlanıyor…');
            mergeSite($entries, $site, $removed, false, !empty($settings['external']));
            stage('Yerel site güncellendi.');
        }
        return ['sha' => $sha, 'changed' => count($entries) + count($removed)]
            + (!empty($settings['sync']) ? syncCounts(count($new), $site) : []);
    } finally { removeStaging($work); }
}

if (PHP_SAPI !== 'cli') { http_response_code(404); exit; }
if (realpath($_SERVER['SCRIPT_FILENAME'] ?? '') !== __FILE__) return;
ini_set('display_errors', '0');
error_reporting(0);
try {
    $settings = json_decode((string)fgets(STDIN), true, 32, JSON_THROW_ON_ERROR);
    if (in_array($settings['mode'], ['github-head', 'github-changes'], true)) {
        emit(githubSite($settings));
        exit;
    }
    $GLOBALS['pauseMarker'] = $settings['pause'] ?? '';
    stage('FTP sunucusuna bağlanılıyor…');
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
    $strip = $mode === 'copy' && empty($settings['sync']);
    $rootItems = null;
    if ($mode === 'copy' && !empty($settings['changes']) && !$settings['selected']) {
        $rootItems = $ftp->list($folder);
        [$settings['selected'], $useHtdocs] = defaultFtpSelection($rootItems, $folder);
        if ($useHtdocs) $strip = true;
    }
    stage('Uzak dosya listesi taranıyor…');
    $snapshot = !$settings['selected'] && $rootItems !== null
        ? [] : inventory($ftp, $settings['selected'], $folder, $strip, $rootItems);
    $entries = $snapshot;
    $baseline = [];
    $unchanged = 0;
    if ($mode === 'copy') {
        $site = $settings['target'];
        $backup = $site . '.ftp-recovery';
        if (empty($settings['external']) && !is_dir($site) && is_dir($backup)) {
            if (!empty($settings['scan'])) fail('Önceki kopya kurtarılmayı bekliyor. Tam kopya işlemini çalıştırın.');
            if (!rename($backup, $site)) fail('Önceki yerel site kurtarılamadı.');
        }
        $manifest = ftpBaseline($root, $settings);
        if (is_file($manifest)) $baseline = json_decode((string)file_get_contents($manifest), true) ?: [];
        if (!empty($settings['changes'])) {
            stage('FTP ve yerel dosyalar karşılaştırılıyor…');
            $entries = array_values(array_filter($snapshot, static function ($entry) use ($baseline, $site, &$unchanged) {
                checkpoint();
                $local = $site . '/' . $entry['local'];
                $empty = $entry['kind'] === 'file' && $entry['size'] === 0
                    && is_file($local) && !is_link($local) && filesize($local) === 0;
                if ($entry['kind'] === 'file') stage('KARŞILAŞTIRILIYOR: ' . $entry['remote'] . fileSizeLabel($entry));
                if (!$empty && !ftpUnchanged($entry, $baseline, $site)) {
                    if ($entry['kind'] === 'file') stage('DOĞRULAMA/İNDİRME GEREKLİ: ' . $entry['remote']);
                    return true;
                }
                if ($entry['kind'] === 'file') {
                    $unchanged++;
                    stage('ATLANDI (aynı): ' . $entry['remote']);
                }
                return false;
            }));
        }
    }
    $key = hash('sha256', json_encode([$settings['host'], $settings['port'], $settings['user'], $settings['tls'], $folder, $settings['selected']], JSON_THROW_ON_ERROR));
    if ($mode === 'copy' && !empty($settings['changes'])) {
        $paths = [];
        $verify = 0;
        stage('Karşılaştırma raporu hazırlanıyor • ' . count($entries) . ' öğe');
        $reviewIndex = 0;
        foreach ($entries as $entry) {
            checkpoint();
            if (++$reviewIndex % 100 === 0)
                stage('Rapor hazırlanıyor: ' . $reviewIndex . ' / ' . count($entries));
            $local = $site . '/' . $entry['local'];
            $entry['verify'] = $entry['kind'] === 'file' && is_file($local) && !is_link($local)
                && ($entry['size'] === null || filesize($local) === $entry['size']);
            if ($entry['verify']) $verify++;
            $paths[] = reviewEntry($entry['remote'], $local, $entry);
        }
        // The approval token must use stable facts rather than the human-readable report.
        $review = null;
        $refresh = false;
        if (!empty($settings['scan']) || isset($settings['review'])) {
            stage('Yerel dosya içerikleri onay için doğrulanıyor…');
            $localFacts = ftpReviewFacts($entries, $site);
            stage('Onay doğrulama kaydı oluşturuluyor…');
            $reviewHash = hash('sha256', json_encode([
                ftpSnapshotFacts($snapshot), $localFacts, $site
            ], JSON_THROW_ON_ERROR));
            $refresh = isset($settings['review']) && !hash_equals($reviewHash, $settings['review']);
            if (!empty($settings['scan']) || $refresh)
                $review = ['review' => $reviewHash, 'changed' => count($paths), 'refreshed' => $refresh];
        }
        if ($review !== null) {
            $review['summary'] = (count($paths) - $verify) . " yeni veya farklı boyutlu öğe · $verify içerik doğrulaması · $unchanged aynı dosya\n\n"
                . implode("\n\n", $paths);
            if ($refresh) $review['summary'] = "Kaynak veya yerel karşılaştırma değişti. Güncel listeyi kontrol edin.\n\n" . $review['summary'];
            if (!empty($settings['sync']) && !$paths) {
                $remote = count(array_filter($snapshot, static fn($entry) => $entry['kind'] === 'file'));
                $review['summary'] .= "\n" . syncCounts($remote, $site)['totals'];
            }
            stage('Tarama tamamlandı; karşılaştırma sonucu açılıyor…');
            emit($review + ['unchanged' => $unchanged]);
            exit;
        }
    }
    // Nothing to publish: the current listing is sufficient, and a full second
    // walk would repeat every remote directory request without adding safety.
    if ($mode === 'copy' && !empty($settings['changes']) && !$entries) {
        $reply = ['ok' => true, 'unchanged' => $unchanged, 'files' => 0];
        if (!empty($settings['sync'])) {
            $remote = count(array_filter($snapshot, static fn($entry) => $entry['kind'] === 'file'));
            $reply += syncCounts($remote, $site);
        }
        emit($reply);
        exit;
    }
    $spool = $root . '/' . $key;
    $entries = download($ftp, $entries, $spool);
    // Refuse to publish a mixed snapshot if the remote directory changed while reading it.
    // For auto-selection also detect newly added top-level files, outside the old selection.
    stage('Uzak dosya listesi yeniden doğrulanıyor…');
    $freshRoot = $rootItems === null ? null : $ftp->list($folder);
    $freshSelection = $freshRoot === null ? $settings['selected'] : defaultFtpSelection($freshRoot, $folder)[0];
    $oldSelection = $settings['selected'];
    sort($freshSelection, SORT_STRING);
    sort($oldSelection, SORT_STRING);
    if ($freshSelection !== $oldSelection
        || ftpSnapshotFacts($snapshot) !== ftpSnapshotFacts(inventory($ftp, $settings['selected'], $folder, $strip, $freshRoot)))
        fail('FTP dosyaları aktarım sırasında değişti. Aynı seçimi yeniden deneyin.');
    stage($mode === 'zip' ? 'ZIP hazırlanıyor ve doğrulanıyor…' : 'Yerel site hazırlanıyor ve kopyalanıyor…');
    if ($mode === 'zip') makeZip($entries, $settings['target']);
    else {
        $policy = $settings['conflict'] ?? '';
        if (!in_array($policy, ['', 'skip', 'replace', 'both'], true)) fail('FTP çakışma seçimi geçersiz.');
        $downloaded = $entries;
        stage('Yerel dosyalar karşılaştırılıyor…');
        if (!empty($settings['changes'])) {
            $entries = array_values(array_filter($entries, static function ($entry) use ($site, &$unchanged) {
                checkpoint();
                if ($entry['kind'] !== 'file') return true;
                stage('İÇERİK DOĞRULANIYOR: ' . $entry['remote']);
                if (!ftpFileHashMatches($site . '/' . $entry['local'], $entry['source'])) return true;
                $unchanged++;
                stage('ATLANDI (içerik aynı): ' . $entry['remote']);
                return false;
            }));
        }
        [$entries, $count, $identical] = ftpConflicts($entries, $site, $policy);
        if ($count && $policy === '') {
            emit(['conflicts' => $count, 'identical' => $identical]);
            exit;
        }
        if ($entries) mergeSite($entries, $site, [], true, !empty($settings['external']));
        if ($downloaded) rememberFtpCopy($manifest, $baseline, $downloaded, $site);
    }
    try { removeStaging($spool); } catch (Throwable) {}
    $reply = ['ok' => true, 'unchanged' => $unchanged, 'files' => count(array_filter($entries, static fn($entry) => $entry['kind'] === 'file'))];
    if ($mode === 'copy' && !empty($settings['sync'])) {
        $remote = count(array_filter($snapshot, static fn($entry) => $entry['kind'] === 'file'));
        $reply += syncCounts($remote, $site);
    }
    emit($reply);
} catch (TransferPaused $error) {
    emit(['paused' => true]);
} catch (Throwable $error) {
    emit(['error' => $error instanceof RuntimeException ? $error->getMessage() : 'FTP işlemi tamamlanamadı. Ayarları ve boş disk alanını kontrol edin.']);
    exit(1);
}

