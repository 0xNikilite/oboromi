//! Load a page-aligned NRO0 image using the homebrew entry ABI.

use super::cpu_manager::{BackendError, CpuManager};
use rapid_arm_emu::address_space::{MemProt, PAGE_SIZE};
use rapid_arm_emu::state::ExecState;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::num::NonZeroUsize;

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
pub fn load(mut file: File) -> Result<(CpuManager, ExecState), BackendError> {
    let mut header = [0; HEADER_SIZE];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut header)?;
    let layout = Layout::parse(&header, file.metadata()?.len())?;
    let mut cpu = CpuManager::with_cores(NonZeroUsize::MIN)?;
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
