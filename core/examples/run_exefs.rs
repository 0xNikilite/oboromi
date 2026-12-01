//! Run the guest entry point from an extracted ExeFS directory.

use oboromi_core::cpu::{cpu_manager::BackendError, exefs};
use std::{env, path::Path, process::ExitCode, time::Duration};

fn run() -> Result<(), BackendError> {
    let mut args = env::args_os().skip(1);
    let directory = match (args.next(), args.next()) {
        (Some(directory), None) => directory,
        _ => return Err("usage: run_exefs <exefs-directory>".into()),
    };
    exefs::run(Path::new(&directory), Duration::from_secs(10), |line| {
        println!("{line}")
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
