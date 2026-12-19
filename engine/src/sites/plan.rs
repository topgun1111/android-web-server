//! P5.2: site başına klasör planı. Her yeni site kendi `state/`, `db/` ve `run/` klasörünü alır;
//! bunlar başka bir sitenin klasörüyle ya da herhangi bir site klasörüyle iç içe olamaz.
//! (`main` sitesi eski klasörlerini kullanmaya devam eder; bu modül ona dokunmaz.)
use super::{valid_id, MAIN_ID};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SitePaths {
    /// Günlükler ve telemetry.json (`--state-dir`).
    pub state: PathBuf,
    /// SQLite dosyaları (`--db-dir`).
    pub db: PathBuf,
    /// Çalışma dosyaları: PHP soketi, pid, hata günlüğü, oturumlar.
    pub run: PathBuf,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// `<data>/sites/<id>/{state,db,run}`. `main` için hata: eski klasörleri platform bilir.
pub fn site_paths(data_dir: &Path, id: &str) -> io::Result<SitePaths> {
    if !valid_id(id) {
        return Err(invalid(format!("invalid site id: {id}")));
    }
    if id == MAIN_ID {
        return Err(invalid("main site keeps its legacy folders"));
    }
    let base = data_dir.join("sites").join(id);
    Ok(SitePaths {
        state: base.join("state"),
        db: base.join("db"),
        run: base.join("run"),
    })
}

/// Klasörleri oluşturur (Unix'te 0700) ve site klasörüyle iç içe olmadıklarını doğrular.
pub fn prepare(paths: &SitePaths, site_root: &Path) -> io::Result<()> {
    for dir in [&paths.state, &paths.db, &paths.run] {
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    let root = fs::canonicalize(site_root)?;
    for dir in [&paths.state, &paths.db, &paths.run] {
        let dir = fs::canonicalize(dir)?;
        if dir.starts_with(&root) || root.starts_with(&dir) {
            return Err(invalid(
                "site data folders must be outside the website folder",
            ));
        }
    }
    Ok(())
}

/// Bir sitenin verisini siler (yalnızca `<data>/sites/<id>`; site klasörüne DOKUNMAZ).
pub fn remove_data(data_dir: &Path, id: &str) -> io::Result<()> {
    let paths = site_paths(data_dir, id)?;
    let base = paths
        .state
        .parent()
        .ok_or_else(|| invalid("bad site data path"))?;
    match fs::remove_dir_all(base) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}
