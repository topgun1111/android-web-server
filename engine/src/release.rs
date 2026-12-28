//! Eşitlenen oyun sitesinin sabit adresleri.
//!
//! GameSync (Android) ve GameDeployment (Windows) her yayını `game/releases/<40 hane>/` altına koyar;
//! kökteki küçük `index.html` hangi sürümün etkin olduğunu söyler. Bu modül etkin sürümü doğrudan
//! ana adresten sunar: `/games/taxi/` her yayında aynı kalır. Kökünde böyle bir seçici olmayan
//! sitelerde (ör. okul portalı) hiçbir şey değişmez.
use crate::routes::{self, Route};
use std::path::Path;

const RELEASES: &str = "/game/releases/";
const ID: usize = 40;
/// Uygulamaların yazdığı seçici ~400 bayttır; daha büyük bir index.html seçici değildir.
const MAX_SELECTOR: u64 = 4096;
const SELECTOR_START: &str =
    "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0;";
/// Eski sürümlerde aranacak en çok klasör (uygulamalar etkin sürümle birlikte üçünü tutar).
const MAX_OLD: usize = 16;

/// Tarayıcının ve Cloudflare'in dosyayı ne kadar saklayabileceği. Yalnız yayınlanan (herkese açık)
/// oyun sürümünün dosyaları için; öteki siteler gizlilik öncelikli kurallarında kalır.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sharing {
    Private,
    /// Adı içeriğiyle birlikte değişen dosya: bir kez iner.
    Forever,
    /// Resim, ses, yazı tipi: bir saat.
    Hour,
    /// Sayfa, kod, veri: saklanır ama her seferinde sorulur.
    Revalidate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub route: Route,
    /// PHP'ye söylenecek adres (SCRIPT_NAME). None: dosyanın kendi yolu.
    pub public_script: Option<String>,
    /// Eski uzun adresin kısa karşılığı (sorgu hariç, kodlaması korunmuş).
    pub redirect: Option<String>,
    pub sharing: Sharing,
}

impl From<Route> for Resolved {
    fn from(route: Route) -> Self {
        Self {
            route,
            public_script: None,
            redirect: None,
            sharing: Sharing::Private,
        }
    }
}

fn is_id(value: &str) -> bool {
    value.len() == ID
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Kökteki seçicinin gösterdiği sürüm.
fn active(root: &Path) -> Option<String> {
    let file = root.join("index.html");
    let meta = std::fs::symlink_metadata(&file).ok()?;
    if !meta.is_file() || meta.len() > MAX_SELECTOR || root.join("index.php").exists() {
        return None;
    }
    let body = std::fs::read_to_string(&file).ok()?;
    if !body.starts_with(SELECTOR_START) {
        return None;
    }
    let id = body
        .split_once("game/releases/")?
        .1
        .split_once("/index.html")?
        .0;
    (is_id(id) && release_dir(root, id).join("index.html").is_file()).then(|| id.to_owned())
}

fn release_dir(root: &Path, id: &str) -> std::path::PathBuf {
    root.join("game").join("releases").join(id)
}

/// `/game/releases/<kimlik>/x` -> ("<kimlik>", "/x").
fn split_release(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix(RELEASES)?;
    let id = rest.get(..ID).filter(|id| is_id(id))?;
    let tail = &rest[ID..];
    (tail.is_empty() || tail.starts_with('/')).then_some((id, tail))
}

fn extension(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or("");
    name.rsplit_once('.').map_or("", |(_, ext)| ext)
}

/// Adres bir sayfa mı (klasör, .php, .html)? Dosyalar yönlendirilmez: açık kalan eski sayfa bozulmasın.
fn is_page(path: &str) -> bool {
    matches!(
        extension(path).to_ascii_lowercase().as_str(),
        "" | "php" | "html"
    )
}

fn sharing(path: &str) -> Sharing {
    let ext = extension(path).to_ascii_lowercase();
    // Vite `assets/ad-<özet>.uzantı`, kelime bankası `ad-<10 hane>.uzantı` yazar.
    let name = path.rsplit('/').next().unwrap_or("");
    let hashed = name
        .rsplit_once('.')
        .and_then(|(stem, _)| stem.rsplit_once('-'))
        .is_some_and(|(_, tail)| {
            tail.len() == 10
                && tail
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        });
    if hashed || path.starts_with("/assets/") {
        return Sharing::Forever;
    }
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "ico" | "mp3" | "ogg" | "wav"
        | "m4a" | "woff" | "woff2" | "glb" | "mp4" | "webm" => Sharing::Hour,
        _ => Sharing::Revalidate,
    }
}

/// Etkin sürümdeki `path` (çözülmüş, denetlenmiş). Bulunamazsa None.
fn in_release(
    root: &Path,
    id: &str,
    path: &str,
    windows: bool,
    redirect: bool,
) -> Option<Resolved> {
    let inner = format!("{RELEASES}{id}{path}");
    if routes::is_blocked(&inner, windows) {
        return None;
    }
    let route = routes::resolve_under_root(&inner, root, windows, redirect)?;
    let public_script = match &route {
        Route::Php { script_name, .. } => {
            // Dosya sürüm klasörünün dışına çıkamaz (bağlantı dosyaları dahil).
            let (own, script) = split_release(script_name)?;
            if own != id {
                return None;
            }
            Some(script.to_owned())
        }
        _ => None,
    };
    Some(Resolved {
        route,
        public_script,
        redirect: None,
        sharing: sharing(path),
    })
}

/// Bütün yol çözümü: önce etkin oyun sürümü, sonra sitenin kendisi. `reading`: GET ya da HEAD.
pub(crate) fn resolve(raw_path: &str, root: &Path, windows: bool, reading: bool) -> Resolved {
    let plain = || Resolved::from(routes::resolve_canonical(raw_path, root, windows));
    let Some(id) = active(root) else {
        return plain();
    };
    let Ok(path) = String::from_utf8(routes::raw_url_decode(raw_path)) else {
        return Route::NotFound.into();
    };
    if routes::is_blocked(&path, windows) {
        return Route::NotFound.into();
    }
    if let Some((_, tail)) = split_release(&path) {
        let short = if tail.is_empty() { "/" } else { tail };
        // Uzun adres kodlanmamış karakterlerden oluşur; kuyruk da ham yoldan alınır.
        let raw_tail = split_release(raw_path).map(|(_, tail)| tail);
        if reading
            && is_page(short)
            && raw_tail == Some(tail)
            && in_release(root, &id, short, windows, false).is_some()
        {
            let to = if matches!(short, "/index.html" | "/index.php") {
                "/"
            } else {
                short
            };
            return Resolved {
                redirect: Some(to.to_owned()),
                ..Route::NotFound.into()
            };
        }
        let mut found = plain();
        if matches!(found.route, Route::Static { .. }) {
            found.sharing = sharing(short);
        }
        if found.route != Route::NotFound || !reading {
            return found;
        }
        // Silinmiş sürümün dosyası: etkin sürümde aynı adla duruyorsa oradan.
        return in_release(root, &id, short, windows, false)
            .unwrap_or_else(|| Route::NotFound.into());
    }
    // Seçicinin kendisi değil, etkin sürümün ana sayfası.
    let wanted = if path == "/index.html" { "/" } else { &path };
    if let Some(found) = in_release(root, &id, wanted, windows, !wanted.ends_with('/')) {
        return found;
    }
    let own = plain();
    if own.route != Route::NotFound || !reading {
        return own;
    }
    if is_page(&path) {
        // Sitenin kendi "sayfa bulunamadı" sayfası; 404 durumunu PHP verir.
        if let Some(mut missing) = in_release(root, &id, "/404.php", windows, false) {
            missing.sharing = Sharing::Private;
            return missing;
        }
        return own;
    }
    // Yeni yayın gelirken açık kalan sayfa, eski sürümün dosyasını isteyebilir.
    old_releases(root, &id)
        .iter()
        .find_map(|old| {
            in_release(root, old, &path, windows, false)
                .filter(|found| matches!(found.route, Route::Static { .. }))
        })
        .unwrap_or(own)
}

fn old_releases(root: &Path, active: &str) -> Vec<String> {
    let Ok(list) = std::fs::read_dir(root.join("game").join("releases")) else {
        return Vec::new();
    };
    list.filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_id(name) && name != active)
        .take(MAX_OLD)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const NEW: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OLD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn selector(id: &str, space: &str) -> String {
        format!("{SELECTOR_START}{space}url=game/releases/{id}/index.html\"><title>ESL Games</title></head><body><a href=\"game/releases/{id}/index.html\">ESL Games</a></body></html>")
    }

    struct Site(PathBuf);
    impl Site {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("release-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for (id, asset) in [(NEW, "taxi-NewHash1.js"), (OLD, "taxi-OldHash1.js")] {
                let dir = root.join("game/releases").join(id);
                for d in ["games/taxi", "assets", "bank/voices", "home", "data"] {
                    fs::create_dir_all(dir.join(d)).unwrap();
                }
                for f in [
                    "index.php",
                    "index.html",
                    "404.php",
                    "about.php",
                    "robots.txt",
                    "games/taxi/index.html",
                    "games/taxi/preview.webp",
                    "bank/api.php",
                    "bank/index.php",
                    "bank/voices/p-food-48884a1cc6.mp3",
                    "home/manifest.json",
                    "data/x.json",
                ] {
                    fs::write(dir.join(f), b"x").unwrap();
                }
                fs::write(dir.join("assets").join(asset), b"x").unwrap();
            }
            fs::create_dir_all(root.join("data/word-bank")).unwrap();
            fs::write(root.join("data/word-bank/changes.json"), b"x").unwrap();
            fs::write(root.join("notes.txt"), b"x").unwrap();
            fs::write(root.join("own.html"), b"x").unwrap();
            fs::write(root.join("index.html"), selector(NEW, " ")).unwrap();
            Self(routes::canonical_root(&root).unwrap())
        }
        fn get(&self, path: &str) -> Resolved {
            resolve(path, &self.0, false, true)
        }
        fn script(&self, path: &str) -> Option<String> {
            self.get(path).public_script
        }
        fn shared(&self, path: &str) -> Option<Sharing> {
            let r = self.get(path);
            matches!(r.route, Route::Static { .. }).then_some(r.sharing)
        }
    }
    impl Drop for Site {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn active_release_has_short_addresses() {
        let s = Site::new("short");
        assert_eq!(s.script("/").as_deref(), Some("/index.php"));
        assert_eq!(s.script("/index.html").as_deref(), Some("/index.php"));
        assert_eq!(s.script("/index.php").as_deref(), Some("/index.php"));
        assert_eq!(s.script("/bank/").as_deref(), Some("/bank/index.php"));
        assert_eq!(s.script("/bank/api.php").as_deref(), Some("/bank/api.php"));
        assert_eq!(s.shared("/games/taxi/"), Some(Sharing::Revalidate));
        assert_eq!(s.get("/games/taxi").route, Route::DirectoryRedirect);
        assert_eq!(s.shared("/robots.txt"), Some(Sharing::Revalidate));
        assert_eq!(s.shared("/home/manifest.json"), Some(Sharing::Revalidate));
        // PHP, dosyanın gerçek yerini bilir; kelime bankası kaydı bu yüzden yerinde kalır.
        match s.get("/index.php").route {
            Route::Php { script_name, .. } => {
                assert_eq!(script_name, format!("/game/releases/{NEW}/index.php"))
            }
            other => panic!("{other:?}"),
        }
        // Sitenin kendi dosyası da açılır.
        assert_eq!(s.shared("/own.html"), Some(Sharing::Private));
    }

    #[test]
    fn android_selector_is_understood() {
        let s = Site::new("android");
        fs::write(s.0.join("index.html"), selector(OLD, "") + "\n").unwrap();
        assert_eq!(active(&s.0).as_deref(), Some(OLD));
    }

    #[test]
    fn caching_follows_the_file_name() {
        let s = Site::new("cache");
        assert_eq!(s.shared("/assets/taxi-NewHash1.js"), Some(Sharing::Forever));
        assert_eq!(
            s.shared("/bank/voices/p-food-48884a1cc6.mp3"),
            Some(Sharing::Forever)
        );
        assert_eq!(s.shared("/games/taxi/preview.webp"), Some(Sharing::Hour));
    }

    #[test]
    fn long_addresses_lead_to_short_ones() {
        let s = Site::new("long");
        let gone = "c".repeat(40);
        for id in [NEW, OLD, &gone] {
            let to = |tail: &str| s.get(&format!("/game/releases/{id}{tail}")).redirect;
            assert_eq!(to("").as_deref(), Some("/"));
            assert_eq!(to("/").as_deref(), Some("/"));
            assert_eq!(to("/index.php").as_deref(), Some("/"));
            assert_eq!(to("/games/taxi/").as_deref(), Some("/games/taxi/"));
            assert_eq!(to("/about.php").as_deref(), Some("/about.php"));
            assert_eq!(to("/missing.php"), None);
            assert_eq!(to("/games/taxi/preview.webp"), None);
        }
        // Açık kalan eski sayfanın dosyaları ve kayıtları çalışmaya devam eder.
        assert_eq!(
            s.shared(&format!("/game/releases/{OLD}/assets/taxi-OldHash1.js")),
            Some(Sharing::Forever)
        );
        assert_eq!(
            s.shared(&format!("/game/releases/{gone}/assets/taxi-NewHash1.js")),
            Some(Sharing::Forever)
        );
        let post = resolve(
            &format!("/game/releases/{OLD}/bank/api.php"),
            &s.0,
            false,
            false,
        );
        assert!(post.redirect.is_none() && matches!(post.route, Route::Php { .. }));
    }

    #[test]
    fn a_page_open_during_an_update_keeps_its_files() {
        let s = Site::new("update");
        assert_eq!(s.shared("/assets/taxi-OldHash1.js"), Some(Sharing::Forever));
        assert_eq!(s.get("/assets/none.js").route, Route::NotFound);
    }

    #[test]
    fn missing_pages_use_the_site_page() {
        let s = Site::new("missing");
        assert_eq!(s.script("/nope").as_deref(), Some("/404.php"));
        assert_eq!(s.script("/games/none/").as_deref(), Some("/404.php"));
        assert_eq!(s.get("/none.webp").route, Route::NotFound);
    }

    #[test]
    fn private_files_stay_closed() {
        let s = Site::new("private");
        for path in [
            "/data/word-bank/changes.json",
            "/data/x.json",
            "/notes.txt",
            "/%2e%2e/secret",
            "//index.php",
            "/.env",
            "/games/%2e%2e/%2e%2e/data/x.json",
        ] {
            let r = s.get(path);
            assert_eq!((r.route, r.redirect), (Route::NotFound, None), "{path}");
        }
        let long = s.get(&format!("/game/releases/{NEW}/data/x.json"));
        assert_eq!((long.route, long.redirect), (Route::NotFound, None));
        // Yönlendirme başka siteye çıkamaz.
        for tail in ["//evil.example/", "/%2f%2fevil.example/", "/%5cevil/"] {
            assert_eq!(s.get(&format!("/game/releases/{NEW}{tail}")).redirect, None);
        }
    }

    #[test]
    fn other_sites_are_untouched() {
        let s = Site::new("other");
        // Kökünde index.php olan site (okul portalı) ya da sıradan bir index.html seçici değildir.
        fs::write(s.0.join("index.php"), b"x").unwrap();
        assert_eq!(active(&s.0), None);
        assert_eq!(s.get("/about.php").route, Route::NotFound);
        assert_eq!(s.get("/").sharing, Sharing::Private);
        fs::remove_file(s.0.join("index.php")).unwrap();
        fs::write(s.0.join("index.html"), "<a href=\"game/releases/x\">").unwrap();
        assert_eq!(active(&s.0), None);
        fs::write(s.0.join("index.html"), selector(&"d".repeat(40), " ")).unwrap();
        assert_eq!(active(&s.0), None);
    }
}
