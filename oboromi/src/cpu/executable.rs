use super::cpu_manager::{BackendError, CpuManager, DebugCapture, TimeoutError};
use super::horizon::Process;
use rapid_arm_emu::{address_space::AddrSpace, handler::Exception, state::ExecState};
use std::{sync::Arc, time::Duration};

pub(super) fn run(
    cpu: CpuManager,
    space: AddrSpace,
    process: Option<Arc<Process>>,
    initial: ExecState,
    capture: DebugCapture,
    return_pc: Option<u64>,
    timeout: Duration,
    mut line: impl FnMut(&str),
) -> Result<(), BackendError> {
    let base = initial.pc;
    line(&format!("A64 entry at {base:#x}"));
    let process = match process {
        Some(horizon) => cpu.spawn_horizon_process(space, horizon, 0, initial)?,
        None => cpu.spawn_process(space, 0, initial)?,
    };
    let stop = process.wait_timeout(timeout);

    let output = std::mem::take(&mut *capture.lock().unwrap());
    for text in String::from_utf8_lossy(&output.bytes).lines() {
        let mut escaped = String::new();
        for ch in text.chars() {
            if ch.is_control() && ch != '\t' {
                escaped.extend(ch.escape_default());
            } else {
                escaped.push(ch);
            }
        }
        line(&format!("Guest: {escaped}"));
    }
    if output.truncated {
        line("Guest debug output truncated.");
    }

    let stop = match stop {
        Err(error) if error.downcast_ref::<TimeoutError>().is_some() => {
            return Err(format!(
                "guest did not finish within {} seconds",
                timeout.as_secs_f64()
            )
            .into());
        }
        result => result?,
    };
    let pc = stop.state.pc;
    match stop.exception {
        Exception::Breakpoint(0) if Some(pc) == return_pc => {
            line(&format!("Guest returned with X0={:#x}", stop.state.x[0]));
        }
        Exception::Svc(0x07) => line("Guest exited via svcExitProcess."),
        exception => {
            let location = match pc.checked_sub(base) {
                Some(offset) => format!("PC {pc:#x} (image base + {offset:#x})"),
                None => format!("PC {pc:#x}"),
            };
            let reason = match exception {
                Exception::Undefined { word } => format!("undefined A64 instruction {word:#010x}"),
                Exception::Svc(id) => {
                    format!("unhandled SVC #{id:#x} (PC points to the next instruction)")
                }
                other => format!("{other:?}"),
            };
            return Err(format!("{location}: {reason}").into());
        }
    }
    Ok(())
}
