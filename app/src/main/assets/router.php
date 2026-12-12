<?php
$uri = parse_url($_SERVER['REQUEST_URI'] ?? '', PHP_URL_PATH);
$path = is_string($uri) ? rawurldecode($uri) : '';
$deny = static function () { http_response_code(404); echo 'Not found'; };
if ($path === '' || $path[0] !== '/' || preg_match('~(?:^|/)(?:\.[^/]*|data|sessions)(?:/|$)~i', $path)
    || preg_match('~[\\\\\x00-\x1f]~', $path) || str_contains($path, '//')
    || in_array($path, ['/config.php', '/session_debug.php', '/chat/msgs.json'], true)) {
    $deny();
    return;
}
if ($path === '/api/save') $path = '/save.php';
if (preg_match('~^/(?:[1-9][0-9]?[a-z]|c)/hmwrk/[A-Za-z0-9_-]{16}/?$~D', $path)) $path = '/homework.php';
$file = realpath('/site' . $path);
if ($file !== false && is_dir($file)) $file = realpath($file . '/index.php') ?: realpath($file . '/index.html');
if ($file === false || !str_starts_with($file, '/site/') || !is_file($file)) {
    $deny();
    return;
}
$ext = strtolower(pathinfo($file, PATHINFO_EXTENSION));
if ($ext === 'php') {
    // Report the outcome without exposing submitted passwords, cookies, or query parameters.
    if ($_SERVER['REQUEST_METHOD'] === 'POST') {
        $started = hrtime(true);
        error_log('[AWS] POST alındı');
        register_shutdown_function(static function () use ($started) {
            $elapsed = (int) ((hrtime(true) - $started) / 1000000);
            error_log('[AWS] POST HTTP ' . (http_response_code() ?: 200) . ' · ' . $elapsed . ' ms');
        });
    }
    $_SERVER['SCRIPT_FILENAME'] = $file;
    $_SERVER['SCRIPT_NAME'] = $_SERVER['PHP_SELF'] = substr($file, 5);
    require $file;
    return;
}
$types = ['html'=>'text/html; charset=utf-8','css'=>'text/css','js'=>'text/javascript','png'=>'image/png',
    'jpg'=>'image/jpeg','jpeg'=>'image/jpeg','gif'=>'image/gif','webp'=>'image/webp','svg'=>'image/svg+xml',
    'ico'=>'image/x-icon','woff2'=>'font/woff2','pdf'=>'application/pdf','mp4'=>'video/mp4','webm'=>'video/webm'];
if (!isset($types[$ext])) { $deny(); return; }
header('Content-Type: '.$types[$ext]);
header('Content-Length: '.filesize($file));
if ($_SERVER['REQUEST_METHOD'] !== 'HEAD') readfile($file);
