//! Arayüzlerin kullandığı komut satırı (Android DatabaseScreen/Windows ile aynı desen):
//! `runner --sites <ayar-klasörü> <komut> ...`. Çıktı sekmeyle ayrılmış satırlardır.
//!
//! * `init <site-klasörü> <port>`: sites.tsv yoksa eski tek siteyi `main` olarak oluşturur.
//! * `list`: `site\tid\tad\tklasör\thost\tport\taçık(1/0)\tvarsayılan(1/0)` satırları.
//! * `add <id> <ad> <klasör> <host|-> <port> <veri-klasörü>`: yeni site (klasörler hazırlanır).
//! * `edit <id> <ad> <klasör> <host|-> <port>`: ad/klasör/host/port değiştirir (kimlik sabit).
//! * `enable <id>` / `disable <id>`: sitenin açık/kapalı durumu.
//! * `remove <id> <veri-klasörü>`: siteyi listeden ve verisinden siler (`main` silinemez;
//!   site klasörüne dokunulmaz).
//! * `paths <veri-klasörü> <id>`: `state\t..`, `db\t..`, `run\t..` satırları (klasörleri hazırlar).
//! * `port <port>`: `free` ya da `busy` (127.0.0.1 üzerinde dinlenebiliyor mu).
use super::{plan, valid_host, Site, SiteConfig, MAIN_ID};
use std::io::{self, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn parse_port(text: &str) -> io::Result<u16> {
    text.parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| invalid("port must be 1..65535"))
}

fn parse_host(text: &str) -> io::Result<Option<String>> {
    if text == "-" || text.is_empty() {
        return Ok(None);
    }
    if !valid_host(text) {
        return Err(invalid("host must be a lowercase DNS name"));
    }
    Ok(Some(text.to_owned()))
}

fn load(dir: &Path) -> io::Result<SiteConfig> {
    SiteConfig::load(dir)?.ok_or_else(|| invalid("no sites file yet; run init first"))
}

fn print_list(config: &SiteConfig, out: &mut impl Write) -> io::Result<()> {
    for s in &config.sites {
        let default = config.default.as_deref() == Some(s.id.as_str());
        writeln!(
            out,
            "site\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            s.id,
            s.name,
            s.root.to_string_lossy(),
            s.host.as_deref().unwrap_or(""),
            s.port,
            u8::from(s.enabled),
            u8::from(default)
        )?;
    }
    Ok(())
}

pub fn run(args: &[String], out: &mut impl Write) -> io::Result<()> {
    let [dir, command, rest @ ..] = args else {
        return Err(invalid(
            "usage: --sites <dir> init|list|add|edit|enable|disable|remove|paths|port ...",
        ));
    };
    let dir = PathBuf::from(dir);
    match (command.as_str(), rest) {
        ("init", [root, port]) => {
            let config = match SiteConfig::load(&dir)? {
                Some(config) => config,
                None => {
                    let config =
                        SiteConfig::migrate_single(PathBuf::from(root), parse_port(port)?)?;
                    config.save(&dir)?;
                    config
                }
            };
            print_list(&config, out)
        }
        ("list", []) => print_list(&load(&dir)?, out),
        ("add", [id, name, root, host, port, data]) => {
            let mut config = load(&dir)?;
            if config.get(id).is_some() {
                return Err(invalid(format!("site id already exists: {id}")));
            }
            let site = Site {
                id: id.clone(),
                name: name.clone(),
                root: PathBuf::from(root),
                host: parse_host(host)?,
                port: parse_port(port)?,
                enabled: true,
            };
            let paths = plan::site_paths(Path::new(data), id)?;
            config.sites.push(site);
            config.validate()?;
            if !Path::new(root).is_dir() {
                return Err(invalid("site folder does not exist"));
            }
            plan::prepare(&paths, Path::new(root))?;
            config.save(&dir)?;
            print_list(&config, out)
        }
        ("edit", [id, name, root, host, port]) => {
            let mut config = load(&dir)?;
            let site = config
                .sites
                .iter_mut()
                .find(|s| s.id == *id)
                .ok_or_else(|| invalid(format!("no such site: {id}")))?;
            site.name = name.clone();
            site.root = PathBuf::from(root);
            site.host = parse_host(host)?;
            site.port = parse_port(port)?;
            config.validate()?;
            if !Path::new(root).is_dir() {
                return Err(invalid("site folder does not exist"));
            }
            config.save(&dir)?;
            print_list(&config, out)
        }
        ("enable" | "disable", [id]) => {
            let mut config = load(&dir)?;
            let site = config
                .sites
                .iter_mut()
                .find(|s| s.id == *id)
                .ok_or_else(|| invalid(format!("no such site: {id}")))?;
            site.enabled = command == "enable";
            config.save(&dir)?;
            print_list(&config, out)
        }
        ("remove", [id, data]) => {
            if id == MAIN_ID {
                return Err(invalid("the main site cannot be removed"));
            }
            let mut config = load(&dir)?;
            let before = config.sites.len();
            config.sites.retain(|s| s.id != *id);
            if config.sites.len() == before {
                return Err(invalid(format!("no such site: {id}")));
            }
            if config.default.as_deref() == Some(id.as_str()) {
                config.default = config.get(MAIN_ID).map(|site| site.id.clone());
            }
            config.save(&dir)?;
            plan::remove_data(Path::new(data), id)?;
            print_list(&config, out)
        }
        ("paths", [data, id]) => {
            let paths = plan::site_paths(Path::new(data), id)?;
            for (label, path) in [
                ("state", &paths.state),
                ("db", &paths.db),
                ("run", &paths.run),
            ] {
                writeln!(out, "{label}\t{}", path.to_string_lossy())?;
            }
            Ok(())
        }
        ("port", [port]) => {
            let free = TcpListener::bind(("127.0.0.1", parse_port(port)?)).is_ok();
            writeln!(out, "{}", if free { "free" } else { "busy" })
        }
        _ => Err(invalid("unknown or incomplete --sites command")),
    }
}
