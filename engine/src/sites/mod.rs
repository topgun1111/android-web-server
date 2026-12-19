//! P5.1: çoklu site yapılandırması (yalnızca veri modeli; sunucuya henüz bağlı DEĞİL).
//!
//! * Her sitenin kalıcı, değişmeyen bir kimliği (`SiteId`) vardır; ad değişse de kimlik aynı kalır.
//! * Yapılandırma sürümlü bir metin dosyasıdır (`sites.tsv`); yazma atomiktir (geçici dosya +
//!   fsync + yer değiştirme) ve bir önceki sürüm `.bak` olarak saklanır. Bozuk dosyada `.bak` denenir.
//! * Host/port doğrulaması burada yapılır: aynı (host, port) iki kez olamaz; bir portta
//!   host'suz site en çok bir tane olabilir; bilinmeyen Host reddedilir, yalnızca AÇIKÇA
//!   seçilmiş varsayılan site (`default`) eşleşmeyen isteği alır.
//! * Mevcut tek site veri taşınmadan `migrate_single` ile `main` kimliğine çevrilir.
//! * Çalışma zamanı (işçi havuzu, günlük, oturum ayrımı) P5.2'nin işidir.
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "sites.tsv";
pub const FORMAT_VERSION: u32 = 1;
const HEADER: &str = "rws-sites";
pub const MAX_SITES: usize = 16;
pub const MAIN_ID: &str = "main";

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Kimlik kuralı: küçük harf/rakam/tire, 1-32 karakter, tire ile başlayıp bitmez.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Host kuralı: küçük harfli DNS etiketleri (a-z, 0-9, tire), toplam en çok 253 karakter.
/// Port içermez, joker (`*`) kabul edilmez.
pub fn valid_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub id: String,
    /// Kullanıcıya gösterilen ad (tab/satır sonu içermez).
    pub name: String,
    /// Site klasörü (ana makinenin gördüğü yol).
    pub root: PathBuf,
    /// Bu siteye ait Host adı; `None` ise yalnızca port ile eşleşir.
    pub host: Option<String>,
    pub port: u16,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteConfig {
    pub sites: Vec<Site>,
    /// Eşleşmeyen Host'un düşeceği site; `None` ise bilinmeyen Host reddedilir.
    pub default: Option<String>,
}

/// İstek eşleştirme sonucu.
#[derive(Debug, PartialEq, Eq)]
pub enum Resolved<'a> {
    Site(&'a Site),
    /// Host/port hiçbir siteye uymuyor ve açık varsayılan yok: 421/404 verilir.
    Unknown,
    /// Site var ama kapalı.
    Disabled(&'a Site),
}

/// `Host` başlığını (port olabilir) küçük harfe ve düz ada çevirir. Geçersizse `None`.
pub fn normalize_host_header(value: &str) -> Option<String> {
    let value = value.trim();
    if value.starts_with('[') {
        return None; // IPv6 gerçek host adı değildir; vhost eşleşmesine girmez.
    }
    let name = match value.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => name,
        Some(_) => return None,
        None => value,
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    valid_host(&name).then_some(name)
}

impl SiteConfig {
    pub fn empty() -> Self {
        Self {
            sites: Vec::new(),
            default: None,
        }
    }

    /// Tek siteli mevcut kurulumu veri taşımadan `main` sitesine çevirir.
    pub fn migrate_single(root: PathBuf, port: u16) -> io::Result<Self> {
        let config = Self {
            sites: vec![Site {
                id: MAIN_ID.into(),
                name: "Site".into(),
                root,
                host: None,
                port,
                enabled: true,
            }],
            default: Some(MAIN_ID.into()),
        };
        config.validate()?;
        Ok(config)
    }

    pub fn get(&self, id: &str) -> Option<&Site> {
        self.sites.iter().find(|s| s.id == id)
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.sites.len() > MAX_SITES {
            return Err(invalid(format!("at most {MAX_SITES} sites")));
        }
        let mut ids = HashSet::new();
        let mut host_ports = HashSet::new();
        let mut hostless_ports = HashSet::new();
        for site in &self.sites {
            if !valid_id(&site.id) {
                return Err(invalid(format!("invalid site id: {}", site.id)));
            }
            if !ids.insert(site.id.as_str()) {
                return Err(invalid(format!("duplicate site id: {}", site.id)));
            }
            if site.name.is_empty()
                || site.name.chars().count() > 64
                || site.name.chars().any(char::is_control)
            {
                return Err(invalid(format!("invalid site name for {}", site.id)));
            }
            let root = site.root.to_string_lossy();
            if root.is_empty() || root.chars().any(char::is_control) {
                return Err(invalid(format!("invalid site folder for {}", site.id)));
            }
            if site.port == 0 {
                return Err(invalid(format!("port must be nonzero for {}", site.id)));
            }
            match &site.host {
                Some(host) => {
                    if !valid_host(host) {
                        return Err(invalid(format!("invalid host for {}: {host}", site.id)));
                    }
                    if !host_ports.insert((host.as_str(), site.port)) {
                        return Err(invalid(format!(
                            "host {host} already used on port {}",
                            site.port
                        )));
                    }
                }
                None => {
                    if !hostless_ports.insert(site.port) {
                        return Err(invalid(format!(
                            "port {} already has a site without a host name",
                            site.port
                        )));
                    }
                }
            }
        }
        // Aynı klasör iki siteye verilemez (oturum/günlük/veri karışmasın).
        for (i, a) in self.sites.iter().enumerate() {
            for b in &self.sites[i + 1..] {
                if a.root == b.root {
                    return Err(invalid(format!(
                        "sites {} and {} share the same folder",
                        a.id, b.id
                    )));
                }
            }
        }
        if let Some(default) = &self.default {
            if self.get(default).is_none() {
                return Err(invalid(format!("default site not found: {default}")));
            }
        }
        Ok(())
    }

    /// İsteği siteye eşler. `host` zaten `normalize_host_header` çıktısıdır (yoksa `None`).
    /// Sıra: (host+port) tam eşleşme → host'suz site (yalnız port) → açık varsayılan → Unknown.
    /// Varsayılan yalnızca KENDİ portundaki istekler için geçerlidir.
    pub fn resolve<'a>(&'a self, host: Option<&str>, port: u16) -> Resolved<'a> {
        let wrap = |site: &'a Site| {
            if site.enabled {
                Resolved::Site(site)
            } else {
                Resolved::Disabled(site)
            }
        };
        if let Some(host) = host {
            if let Some(site) = self
                .sites
                .iter()
                .find(|s| s.port == port && s.host.as_deref() == Some(host))
            {
                return wrap(site);
            }
        }
        if let Some(site) = self
            .sites
            .iter()
            .find(|s| s.port == port && s.host.is_none())
        {
            return wrap(site);
        }
        if let Some(site) = self
            .default
            .as_deref()
            .and_then(|id| self.get(id))
            .filter(|s| s.port == port)
        {
            return wrap(site);
        }
        Resolved::Unknown
    }

    /// Dinlenmesi gereken benzersiz portlar (yalnız açık siteler), sıralı.
    pub fn listen_ports(&self) -> Vec<u16> {
        let mut ports: Vec<u16> = self
            .sites
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.port)
            .collect();
        ports.sort_unstable();
        ports.dedup();
        ports
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("{HEADER}\t{FORMAT_VERSION}\n");
        for s in &self.sites {
            out.push_str(&format!(
                "site\t{}\t{}\t{}\t{}\t{}\t{}\n",
                s.id,
                s.name,
                s.root.to_string_lossy(),
                s.host.as_deref().unwrap_or(""),
                s.port,
                u8::from(s.enabled)
            ));
        }
        if let Some(default) = &self.default {
            out.push_str(&format!("default\t{default}\n"));
        }
        out
    }

    pub fn parse(text: &str) -> io::Result<Self> {
        let mut lines = text.lines();
        let first = lines.next().ok_or_else(|| invalid("empty sites file"))?;
        let mut head = first.split('\t');
        if head.next() != Some(HEADER) {
            return Err(invalid("not a sites file"));
        }
        let version: u32 = head
            .next()
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| invalid("missing sites file version"))?;
        if version != FORMAT_VERSION {
            // Gelecek sürümü sessizce yanlış okumak yerine reddet (geri alma güvenliği).
            return Err(invalid(format!("unsupported sites file version {version}")));
        }
        let mut config = Self::empty();
        for line in lines.filter(|l| !l.is_empty()) {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["site", id, name, root, host, port, enabled] => {
                    config.sites.push(Site {
                        id: (*id).into(),
                        name: (*name).into(),
                        root: PathBuf::from(root),
                        host: (!host.is_empty()).then(|| (*host).into()),
                        port: port.parse().map_err(|_| invalid("bad port"))?,
                        enabled: match *enabled {
                            "1" => true,
                            "0" => false,
                            _ => return Err(invalid("bad enabled flag")),
                        },
                    });
                }
                ["default", id] => {
                    if config.default.replace((*id).into()).is_some() {
                        return Err(invalid("duplicate default line"));
                    }
                }
                _ => return Err(invalid("unrecognized line in sites file")),
            }
        }
        config.validate()?;
        Ok(config)
    }

    /// Atomik kayıt: geçici dosyaya yaz → fsync → eski dosyayı `.bak` yap → yeni dosyayı yerine koy.
    /// Windows'ta `rename` var olan dosyanın üstüne yazmaz; bu yüzden hedef önce `.bak`'a taşınır.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        self.validate()?;
        fs::create_dir_all(dir)?;
        let target = dir.join(FILE_NAME);
        let backup = dir.join(format!("{FILE_NAME}.bak"));
        let temp = dir.join(format!("{FILE_NAME}.tmp"));
        {
            let mut file = File::create(&temp)?;
            file.write_all(self.to_text().as_bytes())?;
            file.sync_all()?;
        }
        if target.exists() {
            if backup.exists() {
                fs::remove_file(&backup)?;
            }
            fs::rename(&target, &backup)?;
        }
        fs::rename(&temp, &target)
    }

    /// Yükler. Ana dosya yok/bozuksa `.bak` denenir. İkisi de yoksa `Ok(None)` (ilk kurulum).
    pub fn load(dir: &Path) -> io::Result<Option<Self>> {
        let target = dir.join(FILE_NAME);
        let backup = dir.join(format!("{FILE_NAME}.bak"));
        let read = |path: &Path| -> io::Result<Option<Self>> {
            match fs::read_to_string(path) {
                Ok(text) => Self::parse(&text).map(Some),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        };
        match read(&target) {
            Ok(Some(config)) => Ok(Some(config)),
            Ok(None) | Err(_) => match read(&backup) {
                Ok(Some(config)) => Ok(Some(config)),
                Ok(None) => read(&target), // ikisi de yok → None; ana dosya bozuksa hatası görünür
                Err(_) => read(&target),
            },
        }
    }
}
