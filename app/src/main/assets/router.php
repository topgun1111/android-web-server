<?php
header('X-Android-Web-Server: 1');
if (($_SERVER['REQUEST_METHOD'] ?? '') === 'GET' && ($_SERVER['REQUEST_URI'] ?? '') === '/_android_server_check') {
    header('Content-Type: text/plain; charset=UTF-8');
    header('Cache-Control: no-store');
    echo 'PHP hazır';
    return;
}
$uri = parse_url($_SERVER['REQUEST_URI'] ?? '', PHP_URL_PATH);
$path = is_string($uri) ? rawurldecode($uri) : '';
$deny = static function () { http_response_code(404); echo 'Not found'; };
$windows = PHP_OS_FAMILY === 'Windows';
$blocked = static function (string $route) use ($windows): bool {
    if ($route === '' || $route[0] !== '/' || str_contains($route, '//')
        || preg_match('~(?:^|/)(?:\.[^/]*|data|sessions)(?:/|$)~i', $route)
        || preg_match('~[\\\\\x00-\x1f]~', $route)
        || in_array(strtolower($route), ['/config.php', '/session_debug.php', '/chat/msgs.json'], true)) {
        return true;
    }
    return $windows && (str_contains($route, ':') || str_contains($route, '~')
        || preg_match('~[. ](?:/|$)~D', $route));
};
if ($blocked($path)) {
    $deny();
    return;
}
if ($path === '/api/save') $path = '/save.php';
if (preg_match('~^/(?:[1-9][0-9]?[a-z]|c)/hmwrk/[A-Za-z0-9_-]{16}/?$~D', $path)) $path = '/homework.php';

$documentRoot = $_SERVER['DOCUMENT_ROOT'] ?? '';
$root = $documentRoot === '' ? false : realpath($documentRoot);
if ($root === false || !is_dir($root)) {
    $deny();
    return;
}
$file = realpath(rtrim($root, '/\\') . $path);
$directory = $file !== false && is_dir($file);
if ($directory) $file = realpath($file . '/index.php') ?: realpath($file . '/index.html');
$normalize = static fn(string $value): string => $windows ? str_replace('\\', '/', $value) : $value;
$prefix = rtrim($normalize($root), '/') . '/';
$normalizedFile = $file === false ? '' : $normalize($file);
$inside = $windows
    ? strncasecmp($normalizedFile, $prefix, strlen($prefix)) === 0
    : str_starts_with($normalizedFile, $prefix);
$scriptPath = '/' . substr($normalizedFile, strlen($prefix));
if (!$inside || $blocked($scriptPath) || !is_file($file)) {
    $deny();
    return;
}
$ext = strtolower(pathinfo($file, PATHINFO_EXTENSION));
if ($directory && !str_ends_with($uri, '/')) {
    $base = preg_replace('~%2f$~i', '', $uri);
    $query = parse_url($_SERVER['REQUEST_URI'] ?? '', PHP_URL_QUERY);
    header('Cache-Control: private, no-store');
    header('Location: ' . $base . '/' . (is_string($query) ? '?' . $query : ''), true, 308);
    return;
}
$method = $_SERVER['REQUEST_METHOD'];
if (!in_array($method, ['GET', 'HEAD', 'POST'], true)) $method = 'OTHER';
$route = $scriptPath === '/portal.php' ? 'portal' : ($ext === 'php' ? 'php' : 'static');
$started = hrtime(true);
$requestId = bin2hex(random_bytes(4));
if ($method === 'POST') error_log("[AWS] $method $route başladı #$requestId");
register_shutdown_function(static function () use ($method, $route, $started, $requestId) {
    $elapsed = (int) ((hrtime(true) - $started) / 1000000);
    $code = http_response_code() ?: 200;
    error_log("[AWS] $method $route HTTP $code · $elapsed ms #$requestId");
});
if ($ext === 'php') {
    $_SERVER['SCRIPT_FILENAME'] = $file;
    $_SERVER['SCRIPT_NAME'] = $_SERVER['PHP_SELF'] = $scriptPath;
    require $file;
    return;
}
$types = ['html'=>'text/html; charset=utf-8','css'=>'text/css','js'=>'text/javascript','png'=>'image/png',
    'jpg'=>'image/jpeg','jpeg'=>'image/jpeg','gif'=>'image/gif','webp'=>'image/webp','svg'=>'image/svg+xml',
    'ico'=>'image/x-icon','woff2'=>'font/woff2','pdf'=>'application/pdf','mp4'=>'video/mp4','webm'=>'video/webm'];
// Only public assets beneath /game/ or /games/ gain the additional MIME types.
$game = static fn(string $p): bool => preg_match('~^/games?/~i', $p) === 1;
if ($game($path) && $game($scriptPath)) {
    $types += ['mjs'=>'text/javascript','glb'=>'model/gltf-binary','gltf'=>'model/gltf+json',
        'bin'=>'application/octet-stream','basis'=>'application/octet-stream','wasm'=>'application/wasm',
        'json'=>'application/json','ktx2'=>'image/ktx2','mp3'=>'audio/mpeg','ogg'=>'audio/ogg',
        'oga'=>'audio/ogg','opus'=>'audio/ogg','wav'=>'audio/wav','m4a'=>'audio/mp4',
        'aac'=>'audio/aac','woff'=>'font/woff'];
}
if (!isset($types[$ext])) { $deny(); return; }
header('Content-Type: '.$types[$ext]);
header('Content-Length: '.filesize($file));
if ($_SERVER['REQUEST_METHOD'] !== 'HEAD') readfile($file);
