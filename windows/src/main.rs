use std::env;
use std::io;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use web_server_engine::{native_php, Server};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let usage = "usage: web-server-windows <php.exe> <site directory> <router.php> <port> [--lan]";
    let [php, site, router, port, options @ ..] = args.as_slice() else {
        return Err(usage.into());
    };
    let bind = match options {
        [] => Ipv4Addr::LOCALHOST,
        [option] if option == "--lan" => Ipv4Addr::UNSPECIFIED,
        _ => return Err(usage.into()),
    };
    let port = port.to_str().ok_or("expected a numeric port")?.parse()?;
    let (mut command, address) = native_php(
        Path::new(php),
        Path::new(site),
        port,
        Path::new(router),
        bind,
    )?;
    let mut server = Server::start(&mut command)?;

    eprintln!("PHP address: http://{address}/ . Press Enter to stop.");
    let (stop, receive) = mpsc::channel();
    thread::spawn(move || {
        let result = io::stdin().read_line(&mut String::new());
        let _ = stop.send(result);
    });

    loop {
        if let Some(status) = server.poll_exit()? {
            return Err(format!("PHP exited: {status}").into());
        }
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => {
                result?;
                server.stop()?;
                return Ok(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("input closed unexpectedly".into()),
        }
    }
}
