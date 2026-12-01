//! Horizon bootstrap queries for the ExeFS runner's single guest process.

use rapid_arm_emu::{address_space::MemProt, handler::TaskMutator};

pub(super) const MAIN_THREAD_HANDLE: u64 = 0x8001;
const CURRENT_THREAD: u32 = 0xffff_8000;
const CURRENT_PROCESS: u32 = 0xffff_8001;

const fn kernel_error(description: u64) -> u64 {
    (description << 9) | 1
}

const NOT_IMPLEMENTED: u64 = kernel_error(33);
const INVALID_HANDLE: u64 = kernel_error(114);
const INVALID_POINTER: u64 = kernel_error(115);
const INVALID_COMBINATION: u64 = kernel_error(116);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum MemoryType {
    Unmapped = 0,
    CodeStatic = 3,
    CodeMutable = 4,
    Stack = 0xb,
    ThreadLocal = 0xc,
    Inaccessible = 0x10,
}

#[derive(Clone, Copy)]
struct Region {
    start: u64,
    size: u64,
    kind: MemoryType,
    permissions: MemProt,
}

impl Region {
    fn end(self) -> u64 {
        self.start + self.size
    }

    fn encode(self) -> [u8; 0x28] {
        let mut bytes = [0; 0x28];
        bytes[..8].copy_from_slice(&self.start.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.size.to_le_bytes());
        bytes[16..20].copy_from_slice(&(self.kind as u32).to_le_bytes());
        bytes[24..28].copy_from_slice(&u32::from(self.permissions.bits()).to_le_bytes());
        bytes
    }
}

pub(super) struct ProcessMemory {
    limit: u64,
    regions: Vec<Region>,
}

impl ProcessMemory {
    pub(super) fn new(limit: u64) -> Self {
        Self {
            limit,
            regions: Vec::new(),
        }
    }

    pub(super) fn record(&mut self, start: u64, size: u64, kind: MemoryType, permissions: MemProt) {
        debug_assert!(size != 0 && start + size <= self.limit);
        if let Some(last) = self.regions.last_mut() {
            debug_assert!(last.end() <= start);
            if last.end() == start && last.kind == kind && last.permissions == permissions {
                last.size += size;
                return;
            }
        }
        self.regions.push(Region {
            start,
            size,
            kind,
            permissions,
        });
    }

    fn query(&self, address: u64) -> Region {
        if address >= self.limit {
            return Region {
                start: self.limit,
                size: self.limit.wrapping_neg(),
                kind: MemoryType::Inaccessible,
                permissions: MemProt::NONE,
            };
        }
        let index = self
            .regions
            .partition_point(|region| region.end() <= address);
        let next = self.regions.get(index);
        if let Some(region) = next
            && region.start <= address
        {
            return *region;
        }

        let start = if index == 0 {
            0
        } else {
            self.regions[index - 1].end()
        };
        let end = next.map_or(self.limit, |region| region.start);
        Region {
            start,
            size: end - start,
            kind: MemoryType::Unmapped,
            permissions: MemProt::NONE,
        }
    }

    async fn query_memory(&self, task: &mut TaskMutator<'_>, output: u64, address: u64) -> u64 {
        let info = self.query(address).encode();
        if output.checked_add(info.len() as u64).is_none()
            || task.store_bytes(output, &info).await.is_err()
        {
            return INVALID_POINTER;
        }
        0
    }

    pub(super) async fn handle_svc(&self, id: u32, task: &mut TaskMutator<'_>) -> bool {
        let [x0, x1, x2, x3] = task.with_state(|state| state.x[..4].try_into().unwrap());
        let (result, value) = match id {
            0x06 => (self.query_memory(task, x0, x2).await, 0),
            0x25 if x1 as u32 == CURRENT_THREAD || x1 as u32 == MAIN_THREAD_HANDLE as u32 => (0, 1),
            0x25 => (INVALID_HANDLE, 0),
            0x29 if x2 as u32 != CURRENT_PROCESS => (INVALID_HANDLE, 0),
            0x29 if x3 != 0 => (INVALID_COMBINATION, 0),
            0x29 => match x1 as u32 {
                0 => (0, 1),
                12 => (0, 0),
                13 => (0, self.limit),
                _ => (NOT_IMPLEMENTED, 0),
            },
            _ => return false,
        };
        task.with_state(|state| {
            state.x[0] = result;
            state.x[1] = value;
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_reports_merged_mappings_gaps_and_the_address_space_end() {
        let mut memory = ProcessMemory::new(1 << 42);
        let rw = MemProt::READ | MemProt::WRITE;
        memory.record(0x1000, 0x1000, MemoryType::CodeMutable, rw);
        memory.record(0x2000, 0x1000, MemoryType::CodeMutable, rw);
        memory.record(0x5000, 0x1000, MemoryType::Stack, rw);

        let mapped = memory.query(0x2001);
        assert_eq!(
            (mapped.start, mapped.size, mapped.kind as u32),
            (0x1000, 0x2000, 4)
        );
        let gap = memory.query(0x4000);
        assert_eq!((gap.start, gap.size, gap.kind as u32), (0x3000, 0x2000, 0));
        let inaccessible = memory.query(memory.limit);
        assert_eq!(inaccessible.start, memory.limit);
        assert_eq!(inaccessible.start.wrapping_add(inaccessible.size), 0);
        assert_eq!(inaccessible.kind as u32, 0x10);
    }
}
