//! Run a standalone NSO until it exits.

use oboromi_core::cpu::{cpu_manager::BackendError, nso};
use std::{env, fs::File, process::ExitCode, time::Duration};

fn run() -> Result<(), BackendError> {
    let mut args = env::args_os().skip(1);
    let path = match (args.next(), args.next()) {
        (Some(path), None) => path,
        _ => return Err("usage: run_nso <file.nso>".into()),
    };
    nso::run(File::open(path)?, Duration::from_secs(10), |line| {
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
