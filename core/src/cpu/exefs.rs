//! Start a process from the NSOs in an extracted ExeFS directory.

use super::{
    cpu_manager::{BackendError, CpuManager, DebugCapture, MEMORY_SIZE},
    executable,
    horizon::{MAIN_THREAD_HANDLE, MemoryType, ProcessMemory},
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
        if stack_size == 0 || stack_size > MEMORY_SIZE {
            return Err("main.npdm has an invalid stack size".into());
        }
        Ok(Self {
            address_limit: 1 << address_bits,
            stack_size,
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
    mut line: impl FnMut(&str),
) -> Result<(), BackendError> {
    let meta = Metadata::read(directory)?;
    let modules = read_modules(directory)?;
    let tls = meta.address_limit - PAGE_SIZE;
    let stack_top = tls - PAGE_SIZE;
    let stack_base = stack_top - meta.stack_size;
    let entry = CODE_BASE + modules[0].1.entry_offset();

    let capture = DebugCapture::default();
    let process_memory = Arc::new(OnceLock::new());
    let mut cpu = CpuManager::for_exefs(capture.clone(), process_memory.clone())?;
    let mut memory = ProcessMemory::new(meta.address_limit);
    let mut base = CODE_BASE;
    for (name, module) in modules {
        let end = base + module.size();
        if end > stack_base - PAGE_SIZE {
            return Err(format!("ExeFS {name} extends into the stack's guard page").into());
        }
        module
            .map(&mut cpu, base, |start, size, permissions| {
                let kind = if permissions.contains_any(MemProt::WRITE) {
                    MemoryType::CodeMutable
                } else {
                    MemoryType::CodeStatic
                };
                memory.record(start, size, kind, permissions);
            })
            .map_err(|error| format!("ExeFS {name}: {error}"))?;
        line(&format!("Mapped {name} at {base:#x}"));
        base = end;
    }

    let rw = MemProt::READ | MemProt::WRITE;
    cpu.map_ram(stack_base, meta.stack_size)?;
    memory.record(stack_base, meta.stack_size, MemoryType::Stack, rw);
    cpu.map_ram(tls, PAGE_SIZE)?;
    memory.record(tls, PAGE_SIZE, MemoryType::ThreadLocal, rw);
    assert!(process_memory.set(memory).is_ok());

    let mut state = ExecState::initial();
    state.pc = entry;
    state.sp = stack_top;
    state.tpidrro_el0 = tls;
    state.x[1] = MAIN_THREAD_HANDLE;
    executable::run(cpu, state, capture, None, timeout, line)
}
