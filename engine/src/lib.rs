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
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "port must be nonzero"));
    }

    let php = php.canonicalize()?;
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
    let mut command = Command::new(php);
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
