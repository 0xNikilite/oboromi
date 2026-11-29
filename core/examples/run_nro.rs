//! Run an NRO up to its first guest exception.

use oboromi_core::cpu::{cpu_manager::BackendError, nro};
use std::{env, fs::File, path::PathBuf, process::ExitCode, time::Duration};

fn run() -> Result<(), BackendError> {
    let mut args = env::args_os().skip(1);
    let input = (args.next(), args.next());
    if matches!(&input, (Some(flag), None) if flag == "--demo") {
        return nro::run_demo(Duration::from_secs(10), |line| println!("{line}"));
    }
    let path = match input {
        (Some(path), None) => PathBuf::from(path),
        _ => return Err("usage: run_nro <file.nro> | --demo".into()),
    };

    println!("{}", path.display());
    nro::run(File::open(&path)?, Duration::from_secs(10), |line| {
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
