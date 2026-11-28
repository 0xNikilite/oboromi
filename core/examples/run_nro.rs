//! Run an NRO up to its first guest exception.

use oboromi_core::cpu::{cpu_manager::BackendError, nro};
use rapid_arm_emu::handler::Exception;
use std::{env, fs::File, path::PathBuf, process::ExitCode, time::Duration};

fn run() -> Result<(), BackendError> {
    let mut args = env::args_os().skip(1);
    let path = match (args.next(), args.next()) {
        (Some(path), None) => PathBuf::from(path),
        _ => return Err("usage: run_nro <file.nro>".into()),
    };

    let (cpu, state) = nro::load(File::open(&path)?)?;
    let base = state.pc;
    println!("{}: A64 entry at {base:#x}", path.display());
    let stop = cpu.start(0, state)?.wait_timeout(Duration::from_secs(10))?;
    let pc = stop.state.pc;

    if matches!(stop.exception, Exception::Breakpoint(0)) && pc == nro::RETURN_PC {
        println!("guest returned with X0={:#x}", stop.state.x[0]);
        return Ok(());
    }

    let location = match pc.checked_sub(base) {
        Some(offset) => format!("PC {pc:#x} (image base + {offset:#x})"),
        None => format!("PC {pc:#x}"),
    };
    let reason = match stop.exception {
        Exception::Undefined { word } => format!("undefined A64 instruction {word:#010x}"),
        Exception::Svc(id) => format!("unhandled SVC #{id:#x} (PC points to the next instruction)"),
        other => format!("{other:?}"),
    };
    Err(format!("{location}: {reason}").into())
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
