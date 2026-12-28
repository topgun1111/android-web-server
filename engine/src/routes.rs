//! Port of app/src/main/assets/router.php (helper A). Pure path logic, no network.
//!
//! Sıra router.php ile aynıdır: bir kez çöz -> engelli mi? -> yeniden yaz ->
//! canonicalize -> klasörse index.php/index.html -> kök içinde mi? -> tekrar engelli mi?
//! -> düzenli dosya mı? -> .php / bilinen MIME / 404.
use std::path::{Path, PathBuf};

/// Hazır olma kontrolü yolu (uygulamalar bunu yoklar).
pub const CHECK_PATH: &str = "/_android_server_check";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Exact `GET /_android_server_check` (HTTP katmanı method/query'yi ayrıca doğrular).
    Check,
    /// `script_name` is the URL path after rewrites, e.g. "/save.php".
    Php {
        script_name: String,
        host_path: PathBuf,
    },
    Static {
        host_path: PathBuf,
        content_type: &'static str,
    },
    /// An existing directory with an accessible index, requested without a literal
    /// trailing slash. Browsers otherwise resolve relative asset URLs incorrectly.
    DirectoryRedirect,
    NotFound,
}

/// router.php'deki MIME tablosu (aynen). Listede olmayan uzantı 404 olur.
pub fn content_type(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css",
        "js" => "text/javascript",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

// Extra public game assets are allowed only inside the game namespace.
fn game_asset_type(path: &str, canonical_path: &str, ext: &str) -> Option<&'static str> {
    fn game(p: &str) -> bool {
        let p = p.to_ascii_lowercase();
        p.starts_with("/game/") || p.starts_with("/games/")
    }
    if !game(path) || !game(canonical_path) {
        return None;
    }
    // robots.txt ve lisanslar: yalnız eşitlenen, herkese açık oyun sürümünde.
    if ext == "txt" && canonical_path.starts_with("/game/releases/") {
        return Some("text/plain; charset=utf-8");
    }
    Some(match ext {
        "mjs" => "text/javascript",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "bin" | "basis" => "application/octet-stream",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "ktx2" => "image/ktx2",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "woff" => "font/woff",
        _ => return None,
    })
}

/// Full routing of a raw (percent-encoded) URI path, without the query.
/// Returns `Check` for the exact check path; the caller must still require
/// `GET` with no query (router.php compares the whole REQUEST_URI) and
/// otherwise fall back to [`resolve_file`].
pub fn resolve(raw_path: &str, document_root: &Path, windows_paths: bool) -> Route {
    if raw_path == CHECK_PATH {
        return Route::Check;
    }
    resolve_file(raw_path, document_root, windows_paths)
}

/// Same as [`resolve`] but never returns `Check`.
pub fn resolve_file(raw_path: &str, document_root: &Path, windows_paths: bool) -> Route {
    // rawurldecode: tek seferlik çözme. UTF-8 olmayan yollar desteklenmez (404).
    let Ok(path) = String::from_utf8(raw_url_decode(raw_path)) else {
        return Route::NotFound;
    };
    if is_blocked(&path, windows_paths) {
        return Route::NotFound;
    }
    let path = rewrite(&path).unwrap_or(&path);
    resolve_rewritten(path, document_root, windows_paths, !raw_path.ends_with('/'))
        .unwrap_or(Route::NotFound)
}

fn resolve_rewritten(
    path: &str,
    document_root: &Path,
    windows: bool,
    redirect_directory: bool,
) -> Option<Route> {
    let root = canonical(document_root)?;
    if !std::fs::metadata(&root).ok()?.is_dir() {
        return None;
    }
    resolve_under_root(path, &root, windows, redirect_directory)
}

/// Root is canonicalized and verified once at listener start. Every individual
/// target is still canonicalized and checked for containment and blocked paths.
pub(crate) fn resolve_canonical(raw_path: &str, root: &Path, windows: bool) -> Route {
    if raw_path == CHECK_PATH {
        return Route::Check;
    }
    let Ok(path) = String::from_utf8(raw_url_decode(raw_path)) else {
        return Route::NotFound;
    };
    if is_blocked(&path, windows) {
        return Route::NotFound;
    }
    resolve_under_root(
        rewrite(&path).unwrap_or(&path),
        root,
        windows,
        !raw_path.ends_with('/'),
    )
    .unwrap_or(Route::NotFound)
}

pub(crate) fn canonical_root(path: &Path) -> Option<PathBuf> {
    let root = canonical(path)?;
    std::fs::metadata(&root).ok()?.is_dir().then_some(root)
}

pub(crate) fn resolve_under_root(
    path: &str,
    root: &Path,
    windows: bool,
    redirect_directory: bool,
) -> Option<Route> {
    // "kök + yol": segmentleri tek tek ekle ("." ve ".." zaten engelli).
    let mut target = root.to_path_buf();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        target.push(segment);
    }
    let mut file = canonical(&target)?;
    let mut metadata = std::fs::metadata(&file).ok()?;
    let directory = metadata.is_dir();
    if directory {
        file =
            canonical(&file.join("index.php")).or_else(|| canonical(&file.join("index.html")))?;
        metadata = std::fs::metadata(&file).ok()?;
    } else if path.ends_with('/') {
        // realpath("dosya/") PHP'de false döner.
        return None;
    }

    // Ayırıcı ve büyük/küçük harf kuralı çalışılan işletim sistemine bağlıdır;
    // `windows` bayrağı yalnızca router.php'nin ek engelleme kurallarını açar.
    let host_windows = windows || cfg!(windows);
    let root_str = normalize(root.to_str()?, host_windows);
    let file_str = normalize(file.to_str()?, host_windows);
    let prefix = format!("{}/", root_str.trim_end_matches('/'));
    let inside = file_str.len() >= prefix.len()
        && file_str.is_char_boundary(prefix.len())
        && if host_windows {
            file_str[..prefix.len()].eq_ignore_ascii_case(&prefix)
        } else {
            file_str.starts_with(&prefix)
        };
    if !inside {
        return None;
    }
    let script_path = format!("/{}", &file_str[prefix.len()..]);
    if is_blocked(&script_path, windows) || !metadata.is_file() {
        return None;
    }

    let name = file.file_name()?.to_str()?;
    let ext = name
        .rfind('.')
        .map(|i| name[i + 1..].to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "php" {
        if directory && redirect_directory {
            return Some(Route::DirectoryRedirect);
        }
        return Some(Route::Php {
            script_name: script_path,
            host_path: file,
        });
    }
    let content_type = content_type(&ext).or_else(|| game_asset_type(path, &script_path, &ext))?;
    if directory && redirect_directory {
        return Some(Route::DirectoryRedirect);
    }
    Some(Route::Static {
        content_type,
        host_path: file,
    })
}

/// PHP rawurldecode: only valid `%XX` is decoded, '+' stays as is.
pub fn raw_url_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

/// router.php `$blocked` closure.
pub fn is_blocked(route: &str, windows: bool) -> bool {
    if route.is_empty() || !route.starts_with('/') || route.contains("//") {
        return true;
    }
    let bad_segment = route.split('/').any(|s| {
        s.starts_with('.') || s.eq_ignore_ascii_case("data") || s.eq_ignore_ascii_case("sessions")
    });
    if bad_segment || route.bytes().any(|b| b == b'\\' || b < 0x20) {
        return true;
    }
    let lower = route.to_ascii_lowercase();
    if ["/config.php", "/session_debug.php", "/chat/msgs.json"].contains(&lower.as_str()) {
        return true;
    }
    if !windows {
        return false;
    }
    // Windows: ':' (ADS), '~' (8.3 kısa ad), segment sonunda '.' veya ' '.
    if route.contains(':') || route.contains('~') {
        return true;
    }
    let b = route.as_bytes();
    b.iter()
        .enumerate()
        .any(|(i, &c)| (c == b'.' || c == b' ') && (i + 1 == b.len() || b[i + 1] == b'/'))
}

/// `/api/save` ve ödev bağlantıları. None: yeniden yazma yok.
pub fn rewrite(path: &str) -> Option<&'static str> {
    if path == "/api/save" {
        return Some("/save.php");
    }
    is_homework(path).then_some("/homework.php")
}

/// `^/(?:[1-9][0-9]?[a-z]|c)/hmwrk/[A-Za-z0-9_-]{16}/?$` (regex crate olmadan).
fn is_homework(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let Some((class, rest)) = rest.split_once('/') else {
        return false;
    };
    let c = class.as_bytes();
    let class_ok = class == "c"
        || match c {
            [d, l] => (b'1'..=b'9').contains(d) && l.is_ascii_lowercase(),
            [d, e, l] => (b'1'..=b'9').contains(d) && e.is_ascii_digit() && l.is_ascii_lowercase(),
            _ => false,
        };
    let Some(token) = rest.strip_prefix("hmwrk/") else {
        return false;
    };
    let token = token.strip_suffix('/').unwrap_or(token);
    class_ok
        && token.len() == 16
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// realpath(): var olan yolu çözer, Windows'ta `\\?\` önekini kaldırır.
fn canonical(path: &Path) -> Option<PathBuf> {
    let p = std::fs::canonicalize(path).ok()?;
    Some(strip_verbatim(p))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path;
    };
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn normalize(value: &str, windows: bool) -> String {
    if windows {
        value.replace('\\', "/")
    } else {
        value.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Site(PathBuf);

    impl Site {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("routes-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let site = dir.join("site");
            for d in [
                "css",
                "dir_php",
                "dir_html",
                "empty_dir",
                "data",
                "Sessions",
                "a",
            ] {
                fs::create_dir_all(site.join(d)).unwrap();
            }
            for f in [
                "index.php",
                "save.php",
                "homework.php",
                "portal.php",
                "config.php",
                "css/site.css",
                "logo.PNG",
                "notes.txt",
                "dir_php/index.php",
                "dir_php/index.html",
                "dir_html/index.html",
                "data/x.json",
                "Sessions/s.txt",
                ".env",
                "a/b.html",
                "a+b.html",
                "noext",
            ] {
                fs::write(site.join(f), b"x").unwrap();
            }
            fs::write(dir.join("secret.html"), b"secret").unwrap();
            Self(dir)
        }
        fn root(&self) -> PathBuf {
            self.0.join("site")
        }
        fn get(&self, p: &str) -> Route {
            resolve(p, &self.root(), false)
        }
        fn php(&self, p: &str) -> Option<String> {
            match self.get(p) {
                Route::Php { script_name, .. } => Some(script_name),
                _ => None,
            }
        }
    }

    impl Drop for Site {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ct(r: Route) -> Option<&'static str> {
        match r {
            Route::Static { content_type, .. } => Some(content_type),
            _ => None,
        }
    }

    #[test]
    fn decode_is_rawurldecode() {
        assert_eq!(raw_url_decode("a+b%2F%zz%2e%"), b"a+b/%zz.%");
        assert_eq!(raw_url_decode("%4"), b"%4");
        assert_eq!(raw_url_decode("%C3%BC"), "ü".as_bytes());
    }

    #[test]
    fn check_and_basic_routes() {
        let s = Site::new("basic");
        assert_eq!(s.get(CHECK_PATH), Route::Check);
        assert_eq!(s.php("/").as_deref(), Some("/index.php"));
        assert_eq!(s.php("/save.php").as_deref(), Some("/save.php"));
        assert_eq!(ct(s.get("/css/site.css")), Some("text/css"));
        assert_eq!(ct(s.get("/logo.PNG")), Some("image/png"));
        assert_eq!(ct(s.get("/a/b.html")), Some("text/html; charset=utf-8"));
        assert_eq!(ct(s.get("/a+b.html")), Some("text/html; charset=utf-8"));
        assert_eq!(ct(s.get("/a%2Fb.html")), Some("text/html; charset=utf-8"));
        // Bilinmeyen/olmayan uzantı ve olmayan dosya.
        assert_eq!(s.get("/notes.txt"), Route::NotFound);
        assert_eq!(s.get("/noext"), Route::NotFound);
        assert_eq!(s.get("/missing.php"), Route::NotFound);
        assert_eq!(s.get("/save.php/"), Route::NotFound);
        assert_eq!(s.get("/save.php/extra"), Route::NotFound);
    }

    #[test]
    fn public_game_assets_are_scoped() {
        let s = Site::new("game-assets");
        fs::create_dir_all(s.root().join("game/ski/assets")).unwrap();
        fs::create_dir_all(s.root().join("games/demo")).unwrap();
        for (ext, mime) in [
            ("mjs", "text/javascript"),
            ("glb", "model/gltf-binary"),
            ("gltf", "model/gltf+json"),
            ("bin", "application/octet-stream"),
            ("wasm", "application/wasm"),
            ("json", "application/json"),
            ("ktx2", "image/ktx2"),
            ("basis", "application/octet-stream"),
            ("mp3", "audio/mpeg"),
            ("ogg", "audio/ogg"),
            ("wav", "audio/wav"),
            ("m4a", "audio/mp4"),
            ("aac", "audio/aac"),
            ("woff", "font/woff"),
        ] {
            let name = format!("asset.{ext}");
            fs::write(s.root().join("game/ski/assets").join(&name), b"x").unwrap();
            fs::write(s.root().join("games/demo").join(&name), b"x").unwrap();
            fs::write(s.root().join(&name), b"x").unwrap();
            assert_eq!(ct(s.get(&format!("/game/ski/assets/{name}"))), Some(mime));
            assert_eq!(ct(s.get(&format!("/games/demo/{name}"))), Some(mime));
            assert_eq!(s.get(&format!("/{name}")), Route::NotFound);
            assert_eq!(s.get(&format!("/game/%2e%2e/{name}")), Route::NotFound);
        }
        fs::create_dir_all(s.root().join("game/data")).unwrap();
        fs::write(s.root().join("game/data/private.json"), b"secret").unwrap();
        assert_eq!(s.get("/game/data/private.json"), Route::NotFound);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                s.root().join("asset.json"),
                s.root().join("game/ski/alias.json"),
            )
            .unwrap();
            assert_eq!(s.get("/game/ski/alias.json"), Route::NotFound);
        }
    }

    #[test]
    fn index_resolution() {
        let s = Site::new("index");
        assert_eq!(s.get("/dir_php"), Route::DirectoryRedirect);
        assert_eq!(s.get("/dir_html"), Route::DirectoryRedirect);
        assert_eq!(s.get("/dir_php%2F"), Route::DirectoryRedirect);
        assert_eq!(s.get("/empty_dir"), Route::NotFound);
        assert_eq!(s.php("/dir_php/").as_deref(), Some("/dir_php/index.php"));
        assert_eq!(ct(s.get("/dir_html/")), Some("text/html; charset=utf-8"));
        // Liste yok: index'siz klasör 404.
        assert_eq!(s.get("/empty_dir/"), Route::NotFound);
        assert_eq!(s.get("/css/"), Route::NotFound);
    }

    #[test]
    fn rewrites() {
        let s = Site::new("rewrite");
        assert_eq!(s.php("/api/save").as_deref(), Some("/save.php"));
        assert_eq!(s.get("/api/save/"), Route::NotFound);
        let token = "Ab3_-xyzABCDEF12";
        for p in [
            format!("/1a/hmwrk/{token}"),
            format!("/12b/hmwrk/{token}/"),
            format!("/c/hmwrk/{token}"),
            format!("/9z/hmwrk/{token}"),
        ] {
            assert_eq!(s.php(&p).as_deref(), Some("/homework.php"), "{p}");
        }
        for p in [
            format!("/0a/hmwrk/{token}"),
            format!("/1A/hmwrk/{token}"),
            format!("/123a/hmwrk/{token}"),
            format!("/d/hmwrk/{token}"),
            format!("/1a/hmwrk/{token}x"),
            format!("/1a/hmwrk/{token}//"),
            format!("/1a/HMWRK/{token}"),
            "/1a/hmwrk/short".to_string(),
            "/1a/hmwrk/Ab3_-xyzABCDEF1!".to_string(),
        ] {
            assert_eq!(s.get(&p), Route::NotFound, "{p}");
        }
    }

    #[test]
    fn blocked_paths() {
        let s = Site::new("blocked");
        for p in [
            "",
            "x",
            "//save.php",
            "/a//b.html",
            "/../secret.html",
            "/a/../../secret.html",
            "/%2e%2e/secret.html",
            "/%2E%2E%2Fsecret.html",
            "/a/%2e%2e/a/b.html",
            "/.env",
            "/%2eenv",
            "/.git/config",
            "/data/x.json",
            "/DATA/x.json",
            "/Data/",
            "/sessions/s.txt",
            "/SESSIONS/s.txt",
            "/config.php",
            "/CONFIG.PHP",
            "/session_debug.php",
            "/chat/msgs.json",
            "/a%5Cb.html",
            "/save.php%00",
            "/a%0ab.html",
            "/a%2F%2Fb.html",
        ] {
            assert_eq!(s.get(p), Route::NotFound, "{p:?}");
        }
        // Unix'te Windows kuralları yok.
        assert!(!is_blocked("/a:b", false));
        assert!(!is_blocked("/a~b/c. ", false));
        // "data" sadece tam segment.
        assert!(!is_blocked("/database/x", false));
        assert!(is_blocked("/x/data", false));
    }

    #[test]
    fn windows_rules_by_flag() {
        for p in [
            "/save.php:$DATA",
            "/SAVE~1.PHP",
            "/save.php.",
            "/save.php ",
            "/dir./x",
            "/dir /x",
        ] {
            assert!(is_blocked(p, true), "{p}");
            assert!(!is_blocked(p, false), "{p}");
        }
        assert!(!is_blocked("/a.b/c.php", true));
        let s = Site::new("win");
        assert_eq!(
            resolve("/save.php%3A%24DATA", &s.root(), true),
            Route::NotFound
        );
        assert_eq!(resolve("/save.php.", &s.root(), true), Route::NotFound);
        // Windows bayrağı ile normal yollar çalışmaya devam eder.
        assert!(matches!(
            resolve("/save.php", &s.root(), true),
            Route::Php { .. }
        ));
        assert_eq!(
            ct(resolve("/css/site.css", &s.root(), true)),
            Some("text/css")
        );
    }

    #[test]
    fn missing_root_is_not_found() {
        let s = Site::new("noroot");
        let root = s.0.join("nope");
        assert_eq!(resolve("/save.php", &root, false), Route::NotFound);
        assert_eq!(
            resolve("/x", &s.root().join("save.php"), false),
            Route::NotFound
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks() {
        use std::os::unix::fs::symlink;
        let s = Site::new("symlink");
        let root = s.root();
        symlink(s.0.join("secret.html"), root.join("escape.html")).unwrap();
        symlink(&s.0, root.join("up")).unwrap();
        symlink(root.join("a/b.html"), root.join("inside.html")).unwrap();
        symlink(root.join(".env"), root.join("env.html")).unwrap();
        assert_eq!(s.get("/escape.html"), Route::NotFound);
        assert_eq!(s.get("/up/secret.html"), Route::NotFound);
        // Kök içinde kalan bağlantı izin verilir; gerçek yol tekrar kontrol edilir.
        assert!(matches!(s.get("/inside.html"), Route::Static { .. }));
        assert_eq!(s.get("/env.html"), Route::NotFound);
        // Kökün kendisi bir sembolik bağlantı olabilir.
        let link_root = s.0.join("site-link");
        symlink(&root, &link_root).unwrap();
        assert!(matches!(
            resolve("/save.php", &link_root, false),
            Route::Php { .. }
        ));
    }

    #[test]
    fn verbatim_prefix_stripped() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\C:\site")),
            PathBuf::from(r"C:\site")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\srv\share")),
            PathBuf::from(r"\\srv\share")
        );
    }
}
