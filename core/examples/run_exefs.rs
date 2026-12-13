//! Run the guest entry point from an extracted ExeFS directory.

use oboromi_core::cpu::{cpu_manager::BackendError, exefs};
use std::{env, path::Path, process::ExitCode, time::Duration};

#[cfg(feature = "trace")]
struct StderrLog;

#[cfg(feature = "trace")]
impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target().starts_with("oboromi_core::cpu::")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("{}", record.args());
        }
    }

    fn flush(&self) {}
}

fn run() -> Result<(), BackendError> {
    let mut args = env::args_os().skip(1).peekable();
    const USAGE: &str = "usage: run_exefs [--romfs <image>] <exefs-directory> [timeout-seconds]";
    let romfs = if args.next_if(|arg| arg == "--romfs").is_some() {
        Some(std::fs::File::open(args.next().ok_or(USAGE)?)?)
    } else {
        None
    };
    let directory = args.next().ok_or(USAGE)?;
    let seconds = match args.next() {
        Some(value) => value
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n > 0)
            .ok_or(USAGE)?,
        None => 60,
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    exefs::run_with_romfs(
        Path::new(&directory),
        romfs,
        Duration::from_secs(seconds.into()),
        |line| println!("{line}"),
    )
}

fn main() -> ExitCode {
    #[cfg(feature = "trace")]
    if log::set_logger(&StderrLog).is_ok() {
        log::set_max_level(log::LevelFilter::Debug);
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
