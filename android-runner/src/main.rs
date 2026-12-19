use std::env;
use std::ffi::OsString;
use std::io;
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::Duration;

use web_server_engine::Server;

#[cfg(unix)]
mod engine_mode;

/// Eski yol (yedek): argümanlar doğrudan çalışma zamanı komutudur (php -S).
fn run_legacy(mut args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let executable = args.next().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "missing PHP runtime command")
    })?;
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

/// P3: arayüzün log sorgusu (tail/export/clear); ayrıntı `logging::cli`.
fn run_logs(args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let args: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    web_server_engine::logging::cli::run(&args, &mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

/// P4: arayüzün veritabanı komutu (list/check/backup/restore); ayrıntı `database::cli`.
fn run_db(args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let args: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    web_server_engine::database::cli::run(&args, &mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

/// P5: arayüzün site listesi komutu (init/list/add/edit/...); ayrıntı `sites::cli`.
fn run_sites(args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let args: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    web_server_engine::sites::cli::run(&args, &mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

/// P7: yedekleme/zamanlama komutları (set/show/tick/run/list/verify/restore-to/history).
fn run_backup(args: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let args: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    web_server_engine::backup::cli::run(&args, &mut io::stdout().lock())?;
    Ok(ExitCode::SUCCESS)
}

fn run() -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|first| first == "--logs") {
        args.next();
        return run_logs(args);
    }
    if args.peek().is_some_and(|first| first == "--db") {
        args.next();
        return run_db(args);
    }
    if args.peek().is_some_and(|first| first == "--backup") {
        args.next();
        return run_backup(args);
    }
    if args.peek().is_some_and(|first| first == "--sites") {
        args.next();
        return run_sites(args);
    }
    if args.peek().is_some_and(|first| first == "--engine") {
        args.next();
        #[cfg(unix)]
        return engine_mode::run(args.collect());
        #[cfg(not(unix))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "--engine mode needs Unix sockets",
        ));
    }
    run_legacy(args)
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
