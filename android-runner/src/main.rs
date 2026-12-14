use std::env;
use std::io;
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::Duration;

use web_server_engine::Server;

fn run() -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    let executable = args
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing PHP runtime command"))?;
    let mut command = Command::new(executable);
    command.args(args).stdin(Stdio::null());
    // Java starts this runner in a private process group. PRoot and PHP inherit it.
    let mut server = Server::start(&mut command)?;
    eprintln!("AWS_RUST_RUNNER=started");

    loop {
        if let Some(status) = server.poll_exit()? {
            return Ok(status
                .code()
                .and_then(|code| u8::try_from(code).ok())
                .map(ExitCode::from)
                .unwrap_or(ExitCode::FAILURE));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("Rust PHP runner: {error}");
            ExitCode::FAILURE
        }
    }
}
