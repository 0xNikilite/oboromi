//! Horizon kernel calls for the ExeFS runner's guest process.

mod ipc;

use super::cpu_manager::MEMORY_SIZE;
use rapid_arm_emu::{
    address_space::{AddrSpace, MemProt, PAGE_SIZE, PageNumber, Sharing},
    handler::TaskMutator,
};
use std::{
    num::NonZero,
    sync::{Arc, Mutex},
};

pub(super) const MAIN_THREAD_HANDLE: u64 = 0x8001;
pub(super) const STACK_REGION_SIZE: u64 = 2 << 30;
// The TLS page and the guard below it occupy the top of the stack region.
pub(super) const MAIN_STACK_TOP_OFFSET: u64 = 2 * PAGE_SIZE;
const CURRENT_THREAD: u32 = 0xffff_8000;
const CURRENT_PROCESS: u32 = 0xffff_8001;

const fn kernel_error(description: u64) -> u64 {
    (description << 9) | 1
}

const NOT_IMPLEMENTED: u64 = kernel_error(33);
const INVALID_SIZE: u64 = kernel_error(101);
const INVALID_ADDRESS: u64 = kernel_error(102);
const OUT_OF_MEMORY: u64 = kernel_error(104);
const INVALID_MEMORY_REGION: u64 = kernel_error(110);
const OUT_OF_ADDRESS_SPACE: u64 = kernel_error(112);
const INVALID_HANDLE: u64 = kernel_error(114);
const INVALID_POINTER: u64 = kernel_error(115);
const INVALID_COMBINATION: u64 = kernel_error(116);
const INVALID_STATE: u64 = kernel_error(125);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum MemoryType {
    Unmapped = 0,
    CodeStatic = 3,
    CodeMutable = 4,
    Normal = 5,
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

    fn normal(start: u64, size: u64) -> Self {
        Self {
            start,
            size,
            kind: MemoryType::Normal,
            permissions: MemProt::READ | MemProt::WRITE,
        }
    }
}

pub(super) struct Process {
    limit: u64,
    regions: Arc<Mutex<Vec<Region>>>,
    entropy: [u64; 4],
    main_priority: u8,
    system_resource_size: u64,
    ipc: ipc::Sessions,
}

impl Process {
    pub(super) fn new(
        limit: u64,
        main_priority: u8,
        system_resource_size: u64,
    ) -> Result<Self, getrandom::Error> {
        let mut entropy = [0; 4];
        for word in &mut entropy {
            *word = getrandom::u64()?;
        }
        Ok(Self {
            limit,
            regions: Arc::default(),
            entropy,
            main_priority,
            system_resource_size,
            ipc: ipc::Sessions::default(),
        })
    }

    pub(super) fn heap_base(&self) -> u64 {
        self.limit / 4
    }

    fn heap_capacity(&self) -> u64 {
        if self.limit == 1 << 36 {
            8 << 30
        } else {
            16 << 30
        }
    }

    fn alias_base(&self) -> u64 {
        self.limit / 2
    }

    fn alias_size(&self) -> u64 {
        if self.limit == 1 << 36 {
            6 << 30
        } else {
            64 << 30
        }
    }

    pub(super) fn record(&self, start: u64, size: u64, kind: MemoryType, permissions: MemProt) {
        debug_assert!(size != 0 && start + size <= self.limit);
        let mut regions = self.regions.lock().unwrap();
        if let Some(last) = regions.last_mut() {
            debug_assert!(last.end() <= start);
            if last.end() == start && last.kind == kind && last.permissions == permissions {
                last.size += size;
                return;
            }
        }
        regions.push(Region {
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
        let regions = self.regions.lock().unwrap();
        let index = regions.partition_point(|region| region.end() <= address);
        let next = regions.get(index);
        if let Some(region) = next
            && region.start <= address
        {
            return *region;
        }

        let start = if index == 0 {
            0
        } else {
            regions[index - 1].end()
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

    async fn resize_heap(&self, space: &AddrSpace, size: u64) -> Result<u64, u64> {
        if !size.is_multiple_of(2 << 20) || size >= MEMORY_SIZE {
            return Err(INVALID_SIZE);
        }
        if size > self.heap_capacity() {
            return Err(OUT_OF_ADDRESS_SPACE);
        }
        let base = self.heap_base();
        let regions = self.regions.clone();
        space
            .modify(move |space| {
                let mut regions = regions.lock().unwrap();
                let index = regions.partition_point(|region| region.start < base);
                let current = regions.get(index).filter(|region| region.start == base);
                let old_size = current.map_or(0, |region| region.size);
                let used: u64 = regions
                    .iter()
                    .filter(|region| region.start != base)
                    .map(|region| region.size)
                    .sum();
                if size > MEMORY_SIZE.saturating_sub(used) {
                    return Err(OUT_OF_MEMORY);
                }
                let rw = MemProt::READ | MemProt::WRITE;
                if let Some(count) = NonZero::new(size.abs_diff(old_size) / PAGE_SIZE) {
                    let page = PageNumber::from_vaddr(base + size.min(old_size));
                    if size > old_size {
                        space
                            .map(page, count, rw, Sharing::PrivateLazy)
                            .map_err(|_| OUT_OF_MEMORY)?;
                    } else {
                        space.unmap(page, count).map_err(|_| OUT_OF_ADDRESS_SPACE)?;
                    }
                }
                match (old_size, size) {
                    (0, 0) => (),
                    (0, _) => regions.insert(index, Region::normal(base, size)),
                    (_, 0) => {
                        regions.remove(index);
                    }
                    _ => regions[index].size = size,
                }
                Ok(base)
            })
            .await
    }

    async fn alias_memory(
        &self,
        space: &AddrSpace,
        address: u64,
        size: u64,
        map: bool,
    ) -> Result<(), u64> {
        if !address.is_multiple_of(PAGE_SIZE) {
            return Err(INVALID_ADDRESS);
        }
        let Some(count) = NonZero::new(size / PAGE_SIZE).filter(|_| size.is_multiple_of(PAGE_SIZE))
        else {
            return Err(INVALID_SIZE);
        };
        let end = address.checked_add(size).ok_or(INVALID_MEMORY_REGION)?;
        if address < self.alias_base() || end > self.alias_base() + self.alias_size() {
            return Err(INVALID_MEMORY_REGION);
        }
        if self.system_resource_size == 0 {
            return Err(INVALID_STATE);
        }
        let regions = self.regions.clone();
        space
            .modify(move |space| {
                let mut regions = regions.lock().unwrap();
                let first = regions.partition_point(|region| region.end() < address);
                let last = regions.partition_point(|region| region.start <= end);
                let touched = &regions[first..last];
                if !map {
                    space
                        .unmap(PageNumber::from_vaddr(address), count)
                        .map_err(|_| INVALID_MEMORY_REGION)?;
                    let before = touched
                        .first()
                        .filter(|region| region.start < address)
                        .map(|region| Region::normal(region.start, address - region.start));
                    let after = touched
                        .last()
                        .filter(|region| region.end() > end)
                        .map(|region| Region::normal(end, region.end() - end));
                    regions.splice(first..last, before.into_iter().chain(after));
                    return Ok(());
                }

                let mut gaps = Vec::new();
                let mut cursor = address;
                for region in touched {
                    if cursor < region.start {
                        gaps.push(cursor..region.start);
                    }
                    cursor = cursor.max(region.end());
                }
                if cursor < end {
                    gaps.push(cursor..end);
                }
                let used: u64 = regions.iter().map(|region| region.size).sum();
                let added: u64 = gaps.iter().map(|gap| gap.end - gap.start).sum();
                if added > MEMORY_SIZE.saturating_sub(used) {
                    return Err(OUT_OF_MEMORY);
                }
                for (index, gap) in gaps.iter().enumerate() {
                    let page = PageNumber::from_vaddr(gap.start);
                    let count = NonZero::new((gap.end - gap.start) / PAGE_SIZE).unwrap();
                    let rw = MemProt::READ | MemProt::WRITE;
                    if space.map(page, count, rw, Sharing::PrivateLazy).is_err() {
                        for gap in &gaps[..index] {
                            let page = PageNumber::from_vaddr(gap.start);
                            let count = NonZero::new((gap.end - gap.start) / PAGE_SIZE).unwrap();
                            space
                                .unmap(page, count)
                                .expect("new alias mapping can be rolled back");
                        }
                        return Err(OUT_OF_MEMORY);
                    }
                }
                let start = touched
                    .first()
                    .map_or(address, |region| address.min(region.start));
                let end = touched.last().map_or(end, |region| end.max(region.end()));
                regions.splice(first..last, [Region::normal(start, end - start)]);
                Ok(())
            })
            .await
    }

    fn get_info(&self, kind: u32, handle: u32, index: u64) -> Result<u64, u64> {
        if kind == 11 {
            if handle != 0 {
                return Err(INVALID_HANDLE);
            }
            if index >= self.entropy.len() as u64 {
                return Err(INVALID_COMBINATION);
            }
            return Ok(self.entropy[index as usize]);
        }
        if handle != CURRENT_PROCESS {
            return Err(INVALID_HANDLE);
        }
        if index != 0 {
            return Err(INVALID_COMBINATION);
        }
        match kind {
            0 => Ok(1),
            2 => Ok(self.alias_base()),
            3 => Ok(self.alias_size()),
            4 => Ok(self.heap_base()),
            5 => Ok(self.heap_capacity()),
            6 | 21 => Ok(MEMORY_SIZE),
            7 | 22 => Ok(self
                .regions
                .lock()
                .unwrap()
                .iter()
                .map(|region| region.size)
                .sum()),
            12 => Ok(0),
            13 => Ok(self.limit),
            14 => Ok(self.limit - STACK_REGION_SIZE),
            15 => Ok(STACK_REGION_SIZE),
            16 => Ok(self.system_resource_size),
            28 => Ok(0),
            29 => Ok(self.limit / 4 * 3),
            30 => Ok(8 << 30),
            33 => Ok(PAGE_SIZE),
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) async fn handle_svc(
        &self,
        id: u32,
        space: &AddrSpace,
        task: &mut TaskMutator<'_>,
    ) -> bool {
        let [x0, x1, x2, x3] = task.with_state(|state| state.x[..4].try_into().unwrap());
        let main_thread =
            matches!(x1 as u32, CURRENT_THREAD) || x1 as u32 == MAIN_THREAD_HANDLE as u32;
        let (result, value) = match id {
            0x01 => match self.resize_heap(space, x1).await {
                Ok(base) => (0, base),
                Err(result) => (result, 0),
            },
            0x06 => (self.query_memory(task, x0, x2).await, 0),
            0x0c if main_thread => (0, u64::from(self.main_priority)),
            0x25 if main_thread => (0, 1),
            0x0c | 0x25 => (INVALID_HANDLE, 0),
            0x16 => (self.ipc.close(x0 as u32), 0),
            0x1f => match self.ipc.connect(task, x1).await {
                Ok(handle) => (0, u64::from(handle)),
                Err(result) => (result, 0),
            },
            0x21 => (self.ipc.request(task, x0 as u32).await, 0),
            0x29 => match self.get_info(x1 as u32, x2 as u32, x3) {
                Ok(value) => (0, value),
                Err(result) => (result, 0),
            },
            0x2c | 0x2d => (
                self.alias_memory(space, x0, x1, id == 0x2c)
                    .await
                    .err()
                    .unwrap_or(0),
                0,
            ),
            _ => return false,
        };
        task.with_state(|state| {
            state.x[0] = result;
            if !matches!(id, 0x16 | 0x21 | 0x2c | 0x2d) {
                state.x[1] = value;
            }
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_reports_merged_mappings_gaps_and_the_address_space_end() {
        let memory = Process::new(1 << 42, 44, 0).unwrap();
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
