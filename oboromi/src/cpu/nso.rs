//! Load a standalone NSO0 and run it without a graphics backend.

use super::{
    cpu_manager::{AddrSpaceExt, BackendError, CpuManager, DebugCapture},
    executable,
};
use rapid_arm_emu::{
    address_space::{MemProt, PAGE_SIZE},
    state::ExecState,
};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    num::NonZeroUsize,
    time::Duration,
};
use std::num::NonZero;

const HEADER_SIZE: usize = 0x100;
const EXECUTE_ONLY: u32 = 1 << 6;
const ZBIC: u32 = 1 << 7;
const MAX_COMPRESSED_SEGMENT: u64 = 512 * 1024 * 1024;
const IMAGE_BASE: u64 = 0x1000_0000;
const STACK_TOP: u64 = 0x80_0000_0000;
const STACK_SIZE: u64 = 0x10_0000;
const TLS: u64 = STACK_TOP + PAGE_SIZE;

#[derive(Clone, Copy)]
struct Segment {
    name: &'static str,
    file_offset: u64,
    stored_size: u64,
    memory_offset: u64,
    size: u64,
    compressed: bool,
    hash: Option<[u8; 32]>,
    permissions: MemProt,
}

struct Layout {
    segments: [Segment; 3],
    bss_size: u64,
    memory_size: u64,
}

impl Layout {
    fn parse(header: &[u8; HEADER_SIZE], file_size: u64) -> Result<Self, BackendError> {
        if &header[..4] != b"NSO0" {
            return Err("missing NSO0 magic".into());
        }
        let word = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
        if word(4) != 0 {
            return Err("unsupported NSO version".into());
        }
        let flags = word(0xc);
        if flags & ZBIC != 0 {
            return Err("NSO ZBIC compression is unsupported".into());
        }
        if flags & !0x7f != 0 {
            return Err(format!("unsupported NSO flags {:#x}", flags & !0x7f).into());
        }

        let text_prot = if flags & EXECUTE_ONLY == 0 {
            MemProt::READ | MemProt::EXECUTE
        } else {
            MemProt::EXECUTE
        };
        let names = [".text", ".rodata", ".data"];
        let permissions = [text_prot, MemProt::READ, MemProt::READ | MemProt::WRITE];
        let segments: [Segment; 3] = std::array::from_fn(|index| {
            let offset = 0x10 + index * 0x10;
            let size = u64::from(word(offset + 8));
            let compressed = flags & (1 << index) != 0;
            let hash_offset = 0xa0 + index * 32;
            Segment {
                name: names[index],
                file_offset: u64::from(word(offset)),
                stored_size: if compressed {
                    u64::from(word(0x60 + index * 4))
                } else {
                    size
                },
                memory_offset: u64::from(word(offset + 4)),
                size,
                compressed,
                hash: (flags & (1 << (index + 3)) != 0)
                    .then(|| header[hash_offset..hash_offset + 32].try_into().unwrap()),
                permissions: permissions[index],
            }
        });
        if segments[0].size < 4 {
            return Err("NSO .text has no A64 entry instruction".into());
        }
        let bss_size = u64::from(word(0x3c));

        let mut memory_end = 0;
        for (segment, extra) in segments.iter().zip([0, 0, bss_size]) {
            let size = segment.size + extra;
            if size == 0 {
                continue;
            }
            if !segment.memory_offset.is_multiple_of(PAGE_SIZE)
                || segment.memory_offset < memory_end
            {
                return Err(format!("invalid NSO {} memory range", segment.name).into());
            }
            memory_end = segment.memory_offset + size.next_multiple_of(PAGE_SIZE);
        }

        let mut file_order = segments;
        file_order.sort_unstable_by_key(|segment| segment.file_offset);
        let mut file_end = HEADER_SIZE as u64;
        for segment in file_order {
            if segment.stored_size == 0 && segment.size == 0 {
                continue;
            }
            let end = segment.file_offset + segment.stored_size;
            if segment.stored_size == 0 || segment.file_offset < file_end || end > file_size {
                return Err(format!("invalid NSO {} file range", segment.name).into());
            }
            file_end = end;
        }
        Ok(Self {
            segments,
            bss_size,
            memory_size: (segments
                .iter()
                .map(|segment| segment.memory_offset + segment.size)
                .max()
                .unwrap()
                + bss_size)
                .next_multiple_of(PAGE_SIZE),
        })
    }
}

impl Segment {
    fn unpack(self, file: &mut File) -> Result<File, BackendError> {
        let mut backing = tempfile::tempfile()?;
        if self.stored_size != 0 {
            file.seek(SeekFrom::Start(self.file_offset))?;
            if self.compressed {
                self.decompress(file, &mut backing)?;
            } else if io::copy(&mut file.take(self.size), &mut backing)? != self.size {
                return Err(format!("truncated NSO {} segment", self.name).into());
            }
        }

        if let Some(expected) = self.hash {
            let mut sha = Sha256::new();
            backing.rewind()?;
            let mut buf = [0_u8; 64 * 1024];
            while let Some(n) = NonZero::new(backing.read(&mut buf)?) {
                sha.update(&buf[..n.get()]);
            }

            let actual: [u8; 32] = sha.finalize().into();
            if actual != expected {
                return Err(format!("NSO {} SHA-256 mismatch", self.name).into());
            }
        }
        backing.set_len(self.size.next_multiple_of(PAGE_SIZE))?;
        Ok(backing)
    }

    fn decompress(self, file: &mut File, backing: &mut File) -> Result<(), BackendError> {
        if self.size > MAX_COMPRESSED_SEGMENT || self.stored_size > MAX_COMPRESSED_SEGMENT {
            return Err(format!("NSO {} exceeds the LZ4 decoding limit", self.name).into());
        }
        if self.size > self.stored_size * 255 {
            return Err(format!("invalid NSO {} LZ4 size", self.name).into());
        }

        let stored_size = usize::try_from(self.stored_size)?;
        let output_size = usize::try_from(self.size)?;
        let mut compressed = Vec::new();
        compressed.try_reserve_exact(stored_size)?;
        compressed.resize(stored_size, 0);
        file.read_exact(&mut compressed)?;

        let mut output = Vec::new();
        output.try_reserve_exact(output_size)?;
        output.resize(output_size, 0);
        let written = lz4_flex::block::decompress_into(&compressed, &mut output)
            .map_err(|error| format!("invalid NSO {} LZ4 block: {error}", self.name))?;
        if written != output.len() {
            return Err(format!("NSO {} decompressed size mismatch", self.name).into());
        }
        backing.write_all(&output)?;
        Ok(())
    }
}

pub(super) struct Module {
    file: File,
    layout: Layout,
}

impl Module {
    pub(super) fn open(mut file: File) -> Result<Self, BackendError> {
        let mut header = [0; HEADER_SIZE];
        file.rewind()?;
        file.read_exact(&mut header)?;
        let layout = Layout::parse(&header, file.metadata()?.len())?;
        Ok(Self { file, layout })
    }

    pub(super) fn size(&self) -> u64 {
        self.layout.memory_size
    }

    pub(super) fn entry_offset(&self) -> u64 {
        self.layout.segments[0].memory_offset
    }

    pub(super) fn map(
        mut self,
        space: &mut rapid_arm_emu::address_space::AddrSpace,
        base: u64,
        mut mapped: impl FnMut(u64, u64, MemProt),
    ) -> Result<(), BackendError> {
        let data = self.layout.segments[2];
        for segment in self.layout.segments {
            if segment.size == 0 && segment.stored_size == 0 && segment.hash.is_none() {
                continue;
            }
            let backing = segment.unpack(&mut self.file)?;
            if segment.size != 0 {
                let address = base + segment.memory_offset;
                space.map_image_blocking(address, backing, segment.permissions)?;
                mapped(
                    address,
                    segment.size.next_multiple_of(PAGE_SIZE),
                    segment.permissions,
                );
            }
        }
        let data_pages = data.size.next_multiple_of(PAGE_SIZE);
        let bss_end = (data.size + self.layout.bss_size).next_multiple_of(PAGE_SIZE);
        if bss_end > data_pages {
            let address = base + data.memory_offset + data_pages;
            let size = bss_end - data_pages;
            space.map_ram_blocking(address, size)?;
            mapped(address, size, data.permissions);
        }
        Ok(())
    }
}

fn load(
    file: File,
    capture: DebugCapture,
) -> Result<(CpuManager, rapid_arm_emu::address_space::AddrSpace, ExecState), BackendError> {
    let module = Module::open(file)?;
    let entry = IMAGE_BASE + module.entry_offset();
    let cpu = CpuManager::with_debug_capture(NonZeroUsize::MIN, Some(capture))?;
    let mut space = cpu.create_address_space();
    module.map(&mut space, IMAGE_BASE, |_, _, _| {})?;
    space.map_ram_blocking(STACK_TOP - STACK_SIZE, STACK_SIZE)?;
    space.map_ram_blocking(TLS, PAGE_SIZE)?;

    let mut state = ExecState::initial();
    state.pc = entry;
    state.sp = STACK_TOP;
    state.tpidrro_el0 = TLS;
    Ok((cpu, space, state))
}

/// Runs a standalone module until `svcExitProcess` or a guest fault.
pub fn run(file: File, timeout: Duration, line: impl FnMut(&str)) -> Result<(), BackendError> {
    let capture = DebugCapture::default();
    let (cpu, space, state) = load(file, capture.clone())?;
    executable::run(cpu, space, None, state, capture, None, timeout, line)
}
