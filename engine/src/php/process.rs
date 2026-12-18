//! PHP worker process ownership: start, wait for readiness, stop (no restart loop yet; that is P2).
use crate::config::FastCgiEndpoint;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);

/// One owned worker process (php-cgi parent or php-fpm master, maybe via PRoot).
/// On Unix it runs in its own process group, so `stop` also kills forked children.
pub struct PhpWorkers {
    child: Child,
    endpoint: FastCgiEndpoint,
    status: Option<ExitStatus>,
    stopped: bool,
}

impl PhpWorkers {
    /// Starts `command` (stdin set to null; on Unix in a new process group) and waits until
    /// `endpoint` accepts a connection. Fails if the child exits or `ready_timeout` passes.
    pub async fn spawn(
        mut command: Command,
        endpoint: FastCgiEndpoint,
        ready_timeout: Duration,
    ) -> io::Result<Self> {
        command.stdin(Stdio::null());
        own_process_group(&mut command);
        let child = command.spawn()?;
        let mut workers = Self {
            child,
            endpoint,
            status: None,
            stopped: false,
        };
        let deadline = Instant::now() + ready_timeout;
        loop {
            if let Some(status) = workers.child.try_wait()? {
                workers.status = Some(status);
                let _ = workers.stop();
                return Err(io::Error::other(format!(
                    "PHP workers exited before ready: {status}"
                )));
            }
            if endpoint_accepts(&workers.endpoint).await {
                return Ok(workers);
            }
            if Instant::now() >= deadline {
                let _ = workers.stop();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("PHP workers not ready within {ready_timeout:?}"),
                ));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    pub fn endpoint(&self) -> &FastCgiEndpoint {
        &self.endpoint
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// True while the main worker process is running.
    pub fn is_alive(&mut self) -> bool {
        if self.status.is_some() {
            return false;
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                self.status = Some(status);
                false
            }
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// Kills the worker (and its process group on Unix) and reaps it. Safe to call repeatedly.
    pub fn stop(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.stopped {
            return Ok(self.status);
        }
        self.stopped = true;
        #[cfg(unix)]
        kill_group(self.child.id());
        if self.status.is_none() {
            let _ = self.child.kill();
            self.status = Some(self.child.wait()?);
        }
        #[cfg(unix)]
        if let FastCgiEndpoint::Unix(path) = &self.endpoint {
            // php-fpm killed by SIGKILL leaves its socket file behind.
            let _ = std::fs::remove_file(path);
        }
        Ok(self.status)
    }
}

impl Drop for PhpWorkers {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Puts the child in its own process group (Unix only; no-op elsewhere).
/// Windows needs a Job Object in the adapter (P1.4) to own php-cgi children.
pub fn own_process_group(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    if let Ok(pgid) = i32::try_from(pid) {
        if pgid > 1 {
            // SAFETY: plain libc call; negative pid = the group we created at spawn. Errors (ESRCH) ignored.
            unsafe {
                kill(-pgid, SIGKILL);
            }
        }
    }
}

/// True if a connection to the endpoint succeeds within one poll interval.
pub async fn endpoint_accepts(endpoint: &FastCgiEndpoint) -> bool {
    let connect = async {
        match endpoint {
            FastCgiEndpoint::Tcp(addr) => tokio::net::TcpStream::connect(addr).await.is_ok(),
            #[cfg(unix)]
            FastCgiEndpoint::Unix(path) => tokio::net::UnixStream::connect(path).await.is_ok(),
        }
    };
    tokio::time::timeout(Duration::from_millis(500), connect)
        .await
        .unwrap_or(false)
}

/// `php-cgi -b ADDR` with N forked children (PHP_FCGI_CHILDREN) recycled every 500 requests.
/// Only loopback addresses are accepted; workers must never be reachable from the network.
pub fn php_cgi_command(php_cgi: &Path, addr: SocketAddr, children: u32) -> io::Result<Command> {
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "php-cgi must listen on a loopback address with a nonzero port",
        ));
    }
    let mut command = Command::new(php_cgi);
    command
        .env("PHP_FCGI_CHILDREN", children.to_string())
        .env("PHP_FCGI_MAX_REQUESTS", "500")
        // php-cgi accepts FastCGI clients only from this address.
        .env("FCGI_WEB_SERVER_ADDRS", addr.ip().to_string())
        .env_remove("PHP_CLI_SERVER_WORKERS")
        .arg("-b")
        .arg(addr.to_string());
    Ok(command)
}

/// A currently free 127.0.0.1 port (bind :0, read, release). Small race until the worker binds it.
pub fn free_loopback_port() -> io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.arg("-c").arg(script);
        c
    }

    #[tokio::test]
    async fn exit_before_ready_reports_status() {
        let port = free_loopback_port().unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let err = PhpWorkers::spawn(
            sh("exit 3"),
            FastCgiEndpoint::Tcp(addr),
            Duration::from_secs(5),
        )
        .await
        .err()
        .unwrap();
        assert!(err.to_string().contains("exit"), "{err}");
    }

    #[tokio::test]
    async fn ready_timeout_kills_child() {
        let port = free_loopback_port().unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let err = PhpWorkers::spawn(
            sh("sleep 30"),
            FastCgiEndpoint::Tcp(addr),
            Duration::from_millis(200),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn ready_then_stop_kills_group() {
        // A listener plus a background grandchild in the same group.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut w = PhpWorkers::spawn(
            sh("sleep 30 & sleep 30"),
            FastCgiEndpoint::Tcp(addr),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        drop(listener);
        assert!(w.is_alive());
        let pgid = w.id();
        let status = w.stop().unwrap().unwrap();
        assert!(!status.success());
        assert!(!w.is_alive());
        assert_eq!(w.stop().unwrap(), Some(status)); // idempotent
                                                     // No live process may remain in the group (Linux /proc check).
        std::thread::sleep(Duration::from_millis(100));
        assert!(live_group_members(pgid).is_empty());
    }

    /// Non-zombie pids whose process group is `pgid` (empty without /proc).
    fn live_group_members(pgid: u32) -> Vec<u32> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return vec![];
        };
        dir.filter_map(|e| {
            let pid: u32 = e.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // Fields after ")": state ppid pgrp ...
            let rest: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
            (rest.first() != Some(&"Z") && rest.get(2)?.parse::<u32>().ok()? == pgid).then_some(pid)
        })
        .collect()
    }

    #[test]
    fn php_cgi_command_is_loopback_only() {
        let c =
            php_cgi_command(Path::new("php-cgi"), "127.0.0.1:9000".parse().unwrap(), 4).unwrap();
        let args: Vec<_> = c.get_args().collect();
        assert_eq!(args, ["-b", "127.0.0.1:9000"]);
        assert!(c
            .get_envs()
            .any(|(k, v)| k == "PHP_FCGI_CHILDREN" && v == Some("4".as_ref())));
        assert!(php_cgi_command(Path::new("php-cgi"), "0.0.0.0:9000".parse().unwrap(), 1).is_err());
        assert!(php_cgi_command(Path::new("php-cgi"), "127.0.0.1:0".parse().unwrap(), 1).is_err());
        assert_ne!(free_loopback_port().unwrap(), 0);
    }
}
