pub mod backup;
pub mod bots;
pub mod config;
pub mod database;
pub mod http;
pub mod logging;
pub mod observe;
pub mod php;
pub mod release;
pub mod routes;
pub mod scheduler;
pub mod sites;
pub mod status;
pub mod supervisor;
pub mod telemetry;

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::process::{Child, Command, ExitStatus};

/// Owns one foreground runtime process. A platform adapter supplies its executable.
pub struct Server {
    child: Child,
}

impl Server {
    pub fn start(command: &mut Command) -> io::Result<Self> {
        command.spawn().map(|child| Self { child })
    }

    pub fn poll_exit(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub fn stop(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.poll_exit()? {
            return Ok(status);
        }
        if let Err(error) = self.child.kill() {
            return self.poll_exit()?.ok_or(error);
        }
        self.child.wait()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Builds a native PHP CLI server command. Android's PRoot adapter supplies its own command.
pub fn native_php(
    php: &Path,
    root: &Path,
    port: u16,
    router: &Path,
    bind: Ipv4Addr,
) -> io::Result<(Command, SocketAddrV4)> {
    if port == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "port must be nonzero",
        ));
    }

    let php = std::path::absolute(php)?;
    let root = std::path::absolute(root)?;
    // PHP on Windows cannot open the verbatim paths produced by canonicalize.
    let router = std::path::absolute(router)?;
    if !php.is_file() || !root.is_dir() || !router.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a PHP executable, a site directory, and a router file",
        ));
    }

    let address = SocketAddrV4::new(bind, port);
    let mut command = Command::new(&php);
    if let Some(directory) = php.parent() {
        let config = directory.join("rust-web-server.ini");
        if config.is_file() {
            let mut extension_dir = std::ffi::OsString::from("extension_dir=");
            extension_dir.push(directory.join("ext"));
            command.arg("-c").arg(config).arg("-d").arg(extension_dir);
        }
    }
    command
        .current_dir(&root)
        .env_remove("PHP_CLI_SERVER_WORKERS")
        .arg("-S")
        .arg(address.to_string())
        .arg("-t")
        .arg(&root)
        .arg(router);
    Ok((command, address))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::fs;
    use std::path::PathBuf;

    /// Her test için ayrı, geçici bir klasör (sahte php, site ve router dosyalarıyla).
    struct Fixture {
        dir: PathBuf,
    }

    impl Fixture {
        fn new(name: &str, with_ini: bool) -> Self {
            let dir =
                std::env::temp_dir().join(format!("engine-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("runtime/ext")).unwrap();
            fs::create_dir_all(dir.join("site")).unwrap();
            fs::write(dir.join("runtime/php"), b"").unwrap();
            fs::write(dir.join("router.php"), b"<?php").unwrap();
            if with_ini {
                fs::write(dir.join("runtime/rust-web-server.ini"), b"").unwrap();
            }
            Self { dir }
        }

        fn build(&self, port: u16) -> io::Result<(Command, SocketAddrV4)> {
            native_php(
                &self.dir.join("runtime/php"),
                &self.dir.join("site"),
                port,
                &self.dir.join("router.php"),
                Ipv4Addr::LOCALHOST,
            )
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn args(command: &Command) -> Vec<&OsStr> {
        command.get_args().collect()
    }

    #[test]
    fn rejects_port_zero() {
        let fixture = Fixture::new("port", false);
        let error = fixture.build(0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn rejects_missing_paths() {
        let fixture = Fixture::new("missing", false);
        fs::remove_file(fixture.dir.join("router.php")).unwrap();
        let error = fixture.build(8090).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn builds_loopback_cli_server_command() {
        let fixture = Fixture::new("plain", false);
        let (command, address) = fixture.build(8090).unwrap();
        assert_eq!(address.to_string(), "127.0.0.1:8090");
        let args = args(&command);
        // ini dosyası yoksa -c / -d eklenmez; router her zaman son argümandır.
        assert_eq!(args[0], "-S");
        assert_eq!(args[1], "127.0.0.1:8090");
        assert_eq!(args[2], "-t");
        assert_eq!(*args.last().unwrap(), fixture.dir.join("router.php"));
        assert!(!args.contains(&OsStr::new("-c")));
        assert_eq!(command.get_current_dir().unwrap(), fixture.dir.join("site"));
        // Windows tek işçi davranışı: ortam değişkeni bilinçli olarak kaldırılır.
        assert!(command
            .get_envs()
            .any(|(key, value)| key == "PHP_CLI_SERVER_WORKERS" && value.is_none()));
    }

    #[test]
    fn uses_bundled_ini_and_extension_dir() {
        let fixture = Fixture::new("ini", true);
        let (command, _) = fixture.build(8090).unwrap();
        let args = args(&command);
        assert_eq!(args[0], "-c");
        assert_eq!(
            args[1],
            fixture.dir.join("runtime").join("rust-web-server.ini")
        );
        assert_eq!(args[2], "-d");
        let mut expected = std::ffi::OsString::from("extension_dir=");
        expected.push(fixture.dir.join("runtime").join("ext"));
        assert_eq!(args[3], expected);
        assert_eq!(args[4], "-S");
    }

    #[cfg(unix)]
    #[test]
    fn stop_kills_running_process() {
        let mut server = Server::start(Command::new("sleep").arg("30")).unwrap();
        assert!(server.poll_exit().unwrap().is_none());
        let status = server.stop().unwrap();
        assert!(!status.success());
        // İkinci durdurma çağrısı hata vermeden aynı sonucu döndürmeli.
        assert!(server.stop().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn stop_returns_status_of_exited_process() {
        let mut server = Server::start(&mut Command::new("true")).unwrap();
        let status = loop {
            if let Some(status) = server.poll_exit().unwrap() {
                break status;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(status.success());
        assert!(server.stop().unwrap().success());
    }
}
