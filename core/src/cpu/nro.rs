//! Load a page-aligned NRO0 image using the homebrew entry ABI.

use super::cpu_manager::{BackendError, CpuManager, DebugCapture};
use rapid_arm_emu::address_space::{MemProt, PAGE_SIZE};
use rapid_arm_emu::{handler::Exception, state::ExecState};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::num::NonZeroUsize;
use std::time::Duration;

const HEADER_SIZE: usize = 0x80;
const IMAGE_BASE: u64 = 0x1000_0000;
const STACK_TOP: u64 = 0x80_0000_0000;
const STACK_SIZE: u64 = 0x10_0000;
const CONFIG: u64 = STACK_TOP;
pub const RETURN_PC: u64 = CONFIG + PAGE_SIZE;

#[derive(Clone, Copy)]
struct Segment {
    offset: u64,
    size: u64,
}

struct Layout {
    segments: [Segment; 3],
    image_size: u64,
    bss_size: u64,
}

impl Layout {
    fn parse(header: &[u8; HEADER_SIZE], file_size: u64) -> Result<Self, BackendError> {
        if &header[0x10..0x14] != b"NRO0" {
            return Err("missing NRO0 magic at offset 0x10".into());
        }
        let field = |offset| {
            u64::from(u32::from_le_bytes(
                header[offset..offset + 4].try_into().unwrap(),
            ))
        };
        if field(0x14) != 0 {
            return Err("unsupported NRO version".into());
        }
        let image_size = field(0x18);
        let segments = [0x20, 0x28, 0x30].map(|offset| Segment {
            offset: field(offset),
            size: field(offset + 4),
        });
        let [text, _, data] = segments;
        if image_size > file_size
            || text.offset != 0
            || text.size < HEADER_SIZE as u64
            || data.offset + data.size != image_size
        {
            return Err("invalid NRO image size or segment layout".into());
        }
        let mut previous_end = 0;
        for segment in segments {
            let end = segment.offset + segment.size;
            if segment.offset < previous_end
                || end > image_size
                || !segment.offset.is_multiple_of(PAGE_SIZE)
                || !segment.size.is_multiple_of(PAGE_SIZE)
            {
                return Err("NRO segments must be ordered, disjoint, and page aligned".into());
            }
            previous_end = end;
        }
        Ok(Self {
            segments,
            image_size,
            bss_size: field(0x38).next_multiple_of(PAGE_SIZE),
        })
    }
}

/// Map the image, stack and minimal loader context. Start at the NRO entry
/// stub so the guest runtime performs its own relocations.
pub fn load(file: File) -> Result<(CpuManager, ExecState), BackendError> {
    load_with_debug_capture(file, None)
}

fn load_with_debug_capture(
    mut file: File,
    debug: Option<DebugCapture>,
) -> Result<(CpuManager, ExecState), BackendError> {
    let mut header = [0; HEADER_SIZE];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut header)?;
    let layout = Layout::parse(&header, file.metadata()?.len())?;
    let mut cpu = CpuManager::with_debug_capture(NonZeroUsize::MIN, debug)?;
    let permissions = [
        MemProt::READ | MemProt::EXECUTE,
        MemProt::READ,
        MemProt::READ | MemProt::WRITE,
    ];

    for (segment, permissions) in layout.segments.into_iter().zip(permissions) {
        if segment.size == 0 {
            continue;
        }
        let mut backing = tempfile::tempfile()?;
        file.seek(SeekFrom::Start(segment.offset))?;
        if io::copy(&mut (&mut file).take(segment.size), &mut backing)? != segment.size {
            return Err("truncated NRO segment".into());
        }
        cpu.map_image(IMAGE_BASE + segment.offset, backing, permissions)?;
    }
    if layout.bss_size != 0 {
        cpu.map_ram(IMAGE_BASE + layout.image_size, layout.bss_size)?;
    }
    cpu.map_ram(STACK_TOP - STACK_SIZE, STACK_SIZE)?;
    // A zeroed ConfigEntry terminates the homebrew environment list.
    cpu.map_ram(CONFIG, PAGE_SIZE)?;
    let mut return_page = tempfile::tempfile()?;
    return_page.set_len(PAGE_SIZE)?;
    return_page.write_all(&0xd420_0000_u32.to_le_bytes())?; // BRK #0
    cpu.map_code(RETURN_PC, return_page)?;

    let mut state = ExecState::initial();
    state.pc = IMAGE_BASE;
    state.sp = STACK_TOP;
    state.x[0] = CONFIG;
    state.x[1] = u64::MAX;
    state.x[30] = RETURN_PC;
    Ok((cpu, state))
}

/// Run a homebrew image, collecting debug output and reporting its stop reason.
pub fn run(file: File, timeout: Duration, mut line: impl FnMut(&str)) -> Result<(), BackendError> {
    let capture = DebugCapture::default();
    let (cpu, initial) = load_with_debug_capture(file, Some(capture.clone()))?;
    let base = initial.pc;
    line(&format!("A64 entry at {base:#x}"));
    let stop = cpu.start(0, initial)?.wait_timeout(timeout);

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
        Err(error)
            if error.downcast_ref::<std::sync::mpsc::RecvTimeoutError>()
                == Some(&std::sync::mpsc::RecvTimeoutError::Timeout) =>
        {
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
        Exception::Breakpoint(0) if pc == RETURN_PC => {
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

/// Run the bundled NRO demo. It logs through SVC 0x27, sums 1 through 8
/// and returns the result in X0.
pub fn run_demo(timeout: Duration, line: impl FnMut(&str)) -> Result<(), BackendError> {
    let mut file = tempfile::tempfile()?;
    file.set_len(PAGE_SIZE)?;
    let size = u32::try_from(PAGE_SIZE)?;
    let mut header = [0; HEADER_SIZE];
    header[0x10..0x14].copy_from_slice(b"NRO0");
    for (offset, word) in [
        (0x00, 0x1400_0020_u32), // B to 0x80
        (0x18, size),
        (0x24, size),
        (0x28, size),
        (0x30, size),
    ] {
        header[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
    }
    file.write_all(&header)?;
    let message = b"Hello from NRO guest code ;)\n";
    let message_len = u32::from(u16::try_from(message.len())?);
    for word in [
        0x1000_0120_u32,                  // ADR X0, message
        0xd280_0001 | (message_len << 5), // MOV X1, message length
        0xd400_04e1,                      // SVC #0x27
        0xb500_00a0,                      // CBNZ X0, returned
        0xd280_0102,                      // MOV X2, #8
        0x8b02_0000,                      // ADD X0, X0, X2
        0xf100_0442,                      // SUBS X2, X2, #1
        0x54ff_ffc1,                      // B.NE to ADD
        0xd65f_03c0,                      // RET
    ] {
        file.write_all(&word.to_le_bytes())?;
    }
    file.write_all(message)?;
    run(file, timeout, line)
}
