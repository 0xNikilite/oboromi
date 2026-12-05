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
    let mut args = env::args_os().skip(1);
    let directory = match (args.next(), args.next()) {
        (Some(directory), None) => directory,
        _ => return Err("usage: run_exefs <exefs-directory>".into()),
    };
    exefs::run(Path::new(&directory), Duration::from_secs(60), |line| {
        println!("{line}")
    })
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
