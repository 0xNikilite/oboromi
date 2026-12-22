use oboromi::cpu::{cpu_manager::BackendError, nro};
use rapid_arm_emu::handler::Exception;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(5);

fn image(code: &[u32]) -> std::io::Result<File> {
    let mut file = tempfile::tempfile()?;
    let mut header = [0; 0x80];
    header[0x10..0x14].copy_from_slice(b"NRO0");
    for (offset, field) in [
        (0x00, 0x1400_0020_u32), // B to 0x80
        (0x18, 0x3000),
        (0x24, 0x1000),
        (0x28, 0x1000),
        (0x2c, 0x1000),
        (0x30, 0x2000),
        (0x34, 0x1000),
        (0x38, 0x1000),
    ] {
        header[offset..offset + 4].copy_from_slice(&field.to_le_bytes());
    }
    file.set_len(0x3000)?;
    file.write_all(&header)?;
    for word in code {
        file.write_all(&word.to_le_bytes())?;
    }
    file.seek(SeekFrom::Start(0x1000))?;
    file.write_all(&42_u64.to_le_bytes())?;
    file.seek(SeekFrom::Start(0x2000))?;
    file.write_all(&17_u64.to_le_bytes())?;
    Ok(file)
}

#[test]
fn nro_runs_to_loader_return() -> Result<(), BackendError> {
    let file = image(&[
        0xf940_0005, // LDR X5, [X0] (first loader entry)
        0xd2a2_0002, // MOV X2, #0x10000000
        0x9140_0442, // ADD X2, X2, #0x1000
        0xf940_0040, // LDR X0, [X2] (.rodata)
        0x9140_0442,
        0xf940_0043, // LDR X3, [X2] (.data)
        0xf900_0040, // STR X0, [X2]
        0xf940_0044, // LDR X4, [X2]
        0x9140_0442,
        0xf940_0046, // LDR X6, [X2] (.bss)
        0xd65f_03c0, // RET
    ])?;
    let (cpu, space, initial) = nro::load(file)?;
    let stop = cpu.spawn_process(space, 0, initial)?.wait_timeout(TIMEOUT)?;
    assert!(matches!(stop.exception, Exception::Breakpoint(0)));
    assert_eq!(stop.state.pc, nro::RETURN_PC);
    assert_eq!(stop.state.x[..7], [42, u64::MAX, 0x1000_3000, 17, 42, 0, 0]);
    Ok(())
}

#[test]
fn nro_rodata_is_read_only() -> Result<(), BackendError> {
    let file = image(&[0xd2a2_0002, 0x9140_0442, 0xf900_0040])?;
    let (cpu, space, initial) = nro::load(file)?;
    let stop = cpu.spawn_process(space, 0, initial)?.wait_timeout(TIMEOUT)?;
    assert!(matches!(
        stop.exception,
        Exception::DataAbort { vaddr: 0x1000_1000 }
    ));
    Ok(())
}

#[test]
fn nro_rejects_truncated_and_overlapping_segments() -> Result<(), BackendError> {
    let truncated = image(&[])?;
    truncated.set_len(0x2000)?;
    assert!(nro::load(truncated).is_err());

    let mut overlapping = image(&[])?;
    overlapping.seek(SeekFrom::Start(0x28))?;
    overlapping.write_all(&0_u32.to_le_bytes())?;
    assert!(nro::load(overlapping).is_err());
    Ok(())
}

#[test]
fn bundled_demo_logs_and_returns_the_guest_sum() -> Result<(), BackendError> {
    let mut lines = Vec::new();
    nro::run_demo(TIMEOUT, |line| lines.push(line.to_owned()))?;
    assert_eq!(
        lines,
        [
            "A64 entry at 0x10000000",
            "Guest: Hello from NRO guest code ;)",
            "Guest returned with X0=0x24",
        ]
    );
    Ok(())
}

#[test]
fn debug_string_rejects_unmapped_guest_memory_and_resumes() -> Result<(), BackendError> {
    let file = image(&[
        0xd280_0000, // MOV X0, #0 (unmapped)
        0xd280_0021, // MOV X1, #1
        0xd400_04e1, // SVC #0x27
        0xd65f_03c0, // RET
    ])?;
    let mut lines = Vec::new();
    nro::run(file, TIMEOUT, |line| lines.push(line.to_owned()))?;
    assert_eq!(
        lines,
        ["A64 entry at 0x10000000", "Guest returned with X0=0xd401"]
    );
    Ok(())
}

#[test]
fn homebrew_runner_distinguishes_exit_from_an_unhandled_svc() -> Result<(), BackendError> {
    let mut lines = Vec::new();
    nro::run(image(&[0xd400_00e1])?, TIMEOUT, |line| {
        lines.push(line.to_owned())
    })?;
    assert_eq!(lines.last().unwrap(), "Guest exited via svcExitProcess.");

    let error = nro::run(image(&[0xd400_1241])?, TIMEOUT, |_| {}).unwrap_err();
    assert!(error.to_string().contains("unhandled SVC #0x92"));
    Ok(())
}
