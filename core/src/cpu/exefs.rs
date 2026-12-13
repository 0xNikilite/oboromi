//! Start a process from the NSOs in an extracted ExeFS directory.

use super::{
    cpu_manager::{BackendError, CpuManager, DebugCapture},
    executable,
    horizon::{MAIN_STACK_TOP_OFFSET, MAIN_THREAD_HANDLE, MemoryType, Process, STACK_REGION_SIZE},
    nso::Module,
};
use rapid_arm_emu::{
    address_space::{MemProt, PAGE_SIZE},
    state::ExecState,
};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{Arc, OnceLock},
    time::Duration,
};

const CODE_BASE: u64 = 0x1000_0000;
const MODULE_NAMES: [&str; 13] = [
    "rtld", "main", "subsdk0", "subsdk1", "subsdk2", "subsdk3", "subsdk4", "subsdk5", "subsdk6",
    "subsdk7", "subsdk8", "subsdk9", "sdk",
];

struct Metadata {
    address_limit: u64,
    stack_size: u64,
    main_priority: u8,
    system_resource_size: u64,
}

impl Metadata {
    fn read(path: &Path) -> Result<Self, BackendError> {
        let mut meta = [0; 0x80];
        File::open(path.join("main.npdm"))
            .and_then(|mut file| file.read_exact(&mut meta))
            .map_err(|error| format!("main.npdm: {error}"))?;
        if &meta[..4] != b"META" {
            return Err("main.npdm has no META header".into());
        }
        let flags = meta[0x0c];
        if flags & 1 == 0 {
            return Err("main.npdm requests a 32-bit instruction set".into());
        }
        let address_bits = match (flags >> 1) & 7 {
            1 => 36,
            3 => 39,
            4 => 42,
            kind => return Err(format!("unsupported NPDM address space type {kind}").into()),
        };
        let stack_size = u64::from(u32::from_le_bytes(meta[0x1c..0x20].try_into().unwrap()))
            .next_multiple_of(PAGE_SIZE);
        if stack_size == 0 || stack_size > STACK_REGION_SIZE - MAIN_STACK_TOP_OFFSET {
            return Err("main.npdm has an invalid stack size".into());
        }
        let main_priority = meta[0xe];
        if main_priority > 63 {
            return Err("main.npdm has an invalid main thread priority".into());
        }
        Ok(Self {
            address_limit: 1 << address_bits,
            stack_size,
            main_priority,
            system_resource_size: u64::from(u32::from_le_bytes(
                meta[0x14..0x18].try_into().unwrap(),
            )),
        })
    }
}

fn read_modules(directory: &Path) -> Result<Vec<(&'static str, Module)>, BackendError> {
    let mut modules = Vec::new();
    for name in MODULE_NAMES {
        let file = match File::open(directory.join(name)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound && name != "main" => continue,
            Err(error) => return Err(format!("ExeFS {name}: {error}").into()),
        };
        let module = Module::open(file).map_err(|error| format!("ExeFS {name}: {error}"))?;
        modules.push((name, module));
    }
    if modules.len() > 1 && modules[0].0 != "rtld" {
        return Err("ExeFS contains multiple modules but has no rtld".into());
    }
    Ok(modules)
}

/// Runs the first module in loader order and lets the guest runtime link its modules.
pub fn run(
    directory: &Path,
    timeout: Duration,
    line: impl FnMut(&str),
) -> Result<(), BackendError> {
    run_with_romfs(directory, None, timeout, line)
}

/// Adds a read-only RomFS image to the process's filesystem service.
pub fn run_with_romfs(
    directory: &Path,
    romfs: Option<File>,
    timeout: Duration,
    mut line: impl FnMut(&str),
) -> Result<(), BackendError> {
    let meta = Metadata::read(directory)?;
    let modules = read_modules(directory)?;
    let tls = meta.address_limit - PAGE_SIZE;
    let stack_top = meta.address_limit - MAIN_STACK_TOP_OFFSET;
    let stack_base = stack_top - meta.stack_size;
    let entry = CODE_BASE + modules[0].1.entry_offset();

    let capture = DebugCapture::default();
    let process = Arc::new(OnceLock::new());
    let mut cpu = CpuManager::for_exefs(capture.clone(), process.clone(), meta.address_limit)?;
    let mut bootstrap = Process::new(
        meta.address_limit,
        meta.main_priority,
        meta.system_resource_size,
    )?;
    if let Some(image) = romfs {
        bootstrap.attach_romfs(image)?;
    }
    let mut base = CODE_BASE;
    for (name, module) in modules {
        let end = base + module.size();
        if end > bootstrap.heap_base() {
            return Err(format!("ExeFS {name} extends into the heap region").into());
        }
        module
            .map(&mut cpu, base, |start, size, permissions| {
                let kind = if permissions.contains_any(MemProt::WRITE) {
                    MemoryType::CodeMutable
                } else {
                    MemoryType::CodeStatic
                };
                bootstrap.record(start, size, kind, permissions);
            })
            .map_err(|error| format!("ExeFS {name}: {error}"))?;
        line(&format!("Mapped {name} at {base:#x}"));
        base = end;
    }

    let rw = MemProt::READ | MemProt::WRITE;
    cpu.map_ram(stack_base, meta.stack_size)?;
    bootstrap.record(stack_base, meta.stack_size, MemoryType::Stack, rw);
    cpu.map_ram(tls, PAGE_SIZE)?;
    bootstrap.record(tls, PAGE_SIZE, MemoryType::ThreadLocal, rw);
    assert!(process.set(bootstrap).is_ok());

    let mut state = ExecState::initial();
    state.pc = entry;
    state.sp = stack_top;
    state.tpidrro_el0 = tls;
    state.x[1] = MAIN_THREAD_HANDLE;
    executable::run(cpu, state, capture, None, timeout, line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_stack_fits_below_tls_and_its_guard() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("main.npdm");
        let mut meta = [0; 0x80];
        meta[..4].copy_from_slice(b"META");
        meta[0x0c] = 7;
        let max = u32::try_from(STACK_REGION_SIZE - MAIN_STACK_TOP_OFFSET).unwrap();
        for (size, accepted) in [(0, false), (max, true), (max + 1, false)] {
            meta[0x1c..0x20].copy_from_slice(&size.to_le_bytes());
            std::fs::write(&path, meta).unwrap();
            assert_eq!(Metadata::read(directory.path()).is_ok(), accepted, "{size}");
        }
    }
}
