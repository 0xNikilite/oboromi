//! Horizon kernel calls for the ExeFS runner's guest process.

mod clock;
mod ipc;
mod sync;
mod transfer;

use self::sync::Signal;

use super::cpu_manager::MEMORY_SIZE;
use rapid_arm_emu::{
    Affinity, CoreId, PausedTask, TaskHandle, TaskOptions,
    address_space::{AddrSpace, MemProt, PAGE_SIZE, PageNumber, Sharing},
    handler::{TaskCtx, TaskMutator},
};
use std::{
    collections::HashMap,
    num::NonZero,
    sync::{Arc, Mutex},
};

pub(super) const MAIN_THREAD_HANDLE: u64 = 0x8001;
pub(super) const STACK_REGION_SIZE: u64 = 2 << 30;
// The TLS page and the guard below it occupy the top of the stack region.
pub(super) const MAIN_STACK_TOP_OFFSET: u64 = 2 * PAGE_SIZE;
const PERMISSION_LOCKED: u32 = 1 << 4;
const CURRENT_THREAD: u32 = 0xffff_8000;
const CURRENT_PROCESS: u32 = 0xffff_8001;
const IDEAL_CORE_USE_PROCESS: i32 = -2;

const fn kernel_error(description: u64) -> u64 {
    (description << 9) | 1
}

const NOT_IMPLEMENTED: u64 = kernel_error(33);
const INVALID_SIZE: u64 = kernel_error(101);
const INVALID_ADDRESS: u64 = kernel_error(102);
const OUT_OF_MEMORY: u64 = kernel_error(104);
pub(super) const OUT_OF_HANDLES: u64 = kernel_error(105);
const INVALID_CURRENT_MEMORY: u64 = kernel_error(106);
const INVALID_PERMISSION: u64 = kernel_error(108);
const INVALID_MEMORY_REGION: u64 = kernel_error(110);
const OUT_OF_ADDRESS_SPACE: u64 = kernel_error(259);
const INVALID_PRIORITY: u64 = kernel_error(112);
const INVALID_PROCESSOR_ID: u64 = kernel_error(113);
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
    Shared = 6,
    Stack = 0xb,
    ThreadLocal = 0xc,
    Inaccessible = 0x10,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Borrow {
    StackAlias,
    Transfer,
}

#[derive(Clone, Copy)]
struct Region {
    start: u64,
    size: u64,
    kind: MemoryType,
    permissions: MemProt,
    borrowed: Option<Borrow>,
    permission_locked: bool,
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
        bytes[20..24].copy_from_slice(
            &(u32::from(self.borrowed.is_some())
                | if self.permission_locked {
                    PERMISSION_LOCKED
                } else {
                    0
                })
            .to_le_bytes(),
        );
        bytes[24..28].copy_from_slice(&u32::from(self.permissions.bits()).to_le_bytes());
        bytes
    }

    fn normal(start: u64, size: u64) -> Self {
        Self {
            start,
            size,
            kind: MemoryType::Normal,
            permissions: MemProt::READ | MemProt::WRITE,
            borrowed: None,
            permission_locked: false,
        }
    }
}

fn replace_region(regions: &mut Vec<Region>, index: usize, changed: Region) {
    let old = regions[index];
    let start = changed.start;
    let end = changed.end();
    debug_assert!(old.start <= start && end <= old.end());
    let before = (old.start < start).then(|| Region {
        size: start - old.start,
        ..old
    });
    let after = (end < old.end()).then(|| Region {
        start: end,
        size: old.end() - end,
        ..old
    });
    regions.splice(
        index..=index,
        before.into_iter().chain([changed]).chain(after),
    );

    // Borrowed ranges must stay separate for the matching UnmapMemory call.
    if changed.borrowed.is_some() {
        return;
    }
    let same = |r: &Region| {
        r.kind == changed.kind
            && r.borrowed.is_none()
            && r.permission_locked == changed.permission_locked
            && r.permissions == changed.permissions
    };
    let mut at = index + usize::from(before.is_some());
    if at > 0 && regions[at - 1].end() == start && same(&regions[at - 1]) {
        regions[at - 1].size += regions.remove(at).size;
        at -= 1;
    }
    if regions
        .get(at + 1)
        .is_some_and(|r| r.start == end && same(r))
    {
        regions[at].size += regions.remove(at + 1).size;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StackAlias {
    src: u64,
    dst: u64,
    size: u64,
}

enum ThreadState {
    Created(PausedTask),
    Started(TaskHandle),
    Exited,
}

impl ThreadState {
    fn task(&self) -> Option<&TaskHandle> {
        match self {
            Self::Created(paused) => Some(paused.task()),
            Self::Started(task) => Some(task),
            Self::Exited => None,
        }
    }
}

struct ThreadEntry {
    id: u64,
    priority: u8,
    tls: u64,
    handle_open: bool,
    exit: Arc<Signal>,
    ideal_core: Option<CoreId>,
    state: ThreadState,
}

struct ThreadTable {
    next_id: u64,
    main_handle_open: bool,
    main_exit: Arc<Signal>,
    entries: HashMap<u32, ThreadEntry>,
}

impl Default for ThreadTable {
    fn default() -> Self {
        Self {
            next_id: 2,
            main_handle_open: true,
            main_exit: Arc::default(),
            entries: HashMap::new(),
        }
    }
}

impl Drop for ThreadTable {
    fn drop(&mut self) {
        for (_, entry) in self.entries.drain() {
            if let ThreadState::Created(paused) = entry.state {
                // PausedTask resumes on drop unless the task has already ended.
                let _ = paused.task().kill(0);
            }
        }
    }
}

pub(super) struct Process {
    limit: u64,
    regions: Arc<Mutex<Vec<Region>>>,
    stack_aliases: Arc<Mutex<Vec<StackAlias>>>,
    threads: Mutex<ThreadTable>,
    transfers: tokio::sync::Mutex<transfer::Transfers>,
    waiters: tokio::sync::Mutex<Vec<sync::LockWaiter>>,
    entropy: [u64; 4],
    main_priority: u8,
    system_resource_size: u64,
    ipc: ipc::Sessions,
    clock: Arc<std::fs::File>,
}

impl Process {
    pub(super) fn new(
        limit: u64,
        main_priority: u8,
        system_resource_size: u64,
    ) -> std::io::Result<Self> {
        let mut entropy = [0; 4];
        for word in &mut entropy {
            *word = getrandom::u64().map_err(std::io::Error::other)?;
        }
        Ok(Self {
            limit,
            regions: Arc::default(),
            transfers: Default::default(),
            stack_aliases: Arc::default(),
            threads: Mutex::default(),
            waiters: tokio::sync::Mutex::default(),
            entropy,
            main_priority,
            system_resource_size,
            ipc: ipc::Sessions::default(),
            clock: clock::clock_memory()?,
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
            borrowed: None,
            permission_locked: false,
        });
    }

    fn query(&self, address: u64) -> Region {
        if address >= self.limit {
            return Region {
                start: self.limit,
                size: self.limit.wrapping_neg(),
                kind: MemoryType::Inaccessible,
                permissions: MemProt::NONE,
                borrowed: None,
                permission_locked: false,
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
            borrowed: None,
            permission_locked: false,
        }
    }

    async fn stack_alias(
        &self,
        space: &AddrSpace,
        alias: StackAlias,
        map: bool,
    ) -> Result<(), u64> {
        let StackAlias { src, dst, size } = alias;
        if !src.is_multiple_of(PAGE_SIZE) || !dst.is_multiple_of(PAGE_SIZE) {
            return Err(INVALID_ADDRESS);
        }
        let Some(count) = NonZero::new(size / PAGE_SIZE).filter(|_| size.is_multiple_of(PAGE_SIZE))
        else {
            return Err(INVALID_SIZE);
        };
        let src_end = src.checked_add(size).ok_or(INVALID_MEMORY_REGION)?;
        let dst_end = dst.checked_add(size).ok_or(INVALID_MEMORY_REGION)?;
        let stack_base = self.limit - STACK_REGION_SIZE;
        if src_end > stack_base || dst < stack_base || dst_end > self.limit - MAIN_STACK_TOP_OFFSET
        {
            return Err(INVALID_MEMORY_REGION);
        }
        let regions = self.regions.clone();
        let aliases = self.stack_aliases.clone();
        space
            .modify(move |space| {
                let mut regions = regions.lock().unwrap();
                let mut aliases = aliases.lock().unwrap();
                let src_page = PageNumber::from_vaddr(src);
                let dst_page = PageNumber::from_vaddr(dst);
                let source_index = regions.partition_point(|region| region.end() <= src);
                let Some(source) = regions.get(source_index).copied() else {
                    return Err(INVALID_STATE);
                };
                let rw = MemProt::READ | MemProt::WRITE;
                if map {
                    if source.borrowed.is_some()
                        || source.kind != MemoryType::CodeMutable
                        || source.permission_locked
                        || source.permissions != rw
                        || src < source.start
                        || src_end > source.end()
                    {
                        return Err(INVALID_STATE);
                    }
                    let dst_index = regions.partition_point(|region| region.end() <= dst);
                    if regions
                        .get(dst_index)
                        .is_some_and(|region| region.start < dst_end)
                        || !space.move_private_pages(src_page, dst_page, count)
                    {
                        return Err(INVALID_STATE);
                    }
                    regions.insert(
                        dst_index,
                        Region {
                            start: dst,
                            size,
                            kind: MemoryType::Stack,
                            permissions: rw,
                            borrowed: None,
                            permission_locked: false,
                        },
                    );
                    replace_region(
                        &mut regions,
                        source_index,
                        Region {
                            start: src,
                            size,
                            permissions: MemProt::NONE,
                            borrowed: Some(Borrow::StackAlias),
                            ..source
                        },
                    );
                    aliases.push(alias);
                } else {
                    let Some(index) = aliases.iter().position(|active| *active == alias) else {
                        return Err(INVALID_STATE);
                    };
                    let dst_index = regions.partition_point(|region| region.end() <= dst);
                    if !space.move_private_pages(dst_page, src_page, count) {
                        return Err(INVALID_STATE);
                    }
                    aliases.swap_remove(index);
                    regions.remove(dst_index);
                    replace_region(
                        &mut regions,
                        source_index,
                        Region {
                            permissions: rw,
                            borrowed: None,
                            ..source
                        },
                    );
                }
                Ok(())
            })
            .await
    }

    async fn protect_data(
        &self,
        space: &AddrSpace,
        address: u64,
        size: u64,
        permission: Option<u32>,
    ) -> u64 {
        if !address.is_multiple_of(PAGE_SIZE) {
            return INVALID_ADDRESS;
        }
        let Some(count) = NonZero::new(size / PAGE_SIZE).filter(|_| size.is_multiple_of(PAGE_SIZE))
        else {
            return INVALID_SIZE;
        };
        let Some(end) = address.checked_add(size).filter(|end| *end <= self.limit) else {
            return INVALID_CURRENT_MEMORY;
        };

        let regions = self.regions.clone();
        space
            .modify(move |space| {
                let mut regions = regions.lock().unwrap();
                let index = regions.partition_point(|r| r.end() <= address);
                let Some(region) = regions.get(index).copied() else {
                    return INVALID_CURRENT_MEMORY;
                };
                if region.start > address
                    || region.end() < end
                    || region.borrowed.is_some()
                    || region.kind != MemoryType::CodeMutable
                {
                    return INVALID_CURRENT_MEMORY;
                }
                let permissions = match permission {
                    None => {
                        replace_region(
                            &mut regions,
                            index,
                            Region {
                                start: address,
                                size,
                                permission_locked: true,
                                ..region
                            },
                        );
                        return 0;
                    }
                    Some(0) => MemProt::NONE,
                    Some(1) => MemProt::READ,
                    Some(3) => MemProt::READ | MemProt::WRITE,
                    _ => return INVALID_PERMISSION,
                };
                if region.permission_locked {
                    return INVALID_CURRENT_MEMORY;
                }
                if region.permissions == permissions {
                    return 0;
                }
                if space
                    .protect(PageNumber::from_vaddr(address), count, permissions)
                    .is_err()
                {
                    return INVALID_CURRENT_MEMORY;
                }
                replace_region(
                    &mut regions,
                    index,
                    Region {
                        start: address,
                        size,
                        permissions,
                        ..region
                    },
                );
                0
            })
            .await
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
                    .filter(|region| region.borrowed != Some(Borrow::StackAlias))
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
                let used: u64 = regions
                    .iter()
                    .filter(|region| region.borrowed != Some(Borrow::StackAlias))
                    .map(|region| region.size)
                    .sum();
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
                .filter(|region| region.borrowed != Some(Borrow::StackAlias))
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
            // All process memory is local. No remote pool is allocated.
            31 | 32 => Ok(0),
            33 => Ok(PAGE_SIZE),
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    async fn allocate_tls(&self, space: &AddrSpace) -> Result<u64, u64> {
        let stack_base = self.limit - STACK_REGION_SIZE;
        let tls_limit = self.limit - MAIN_STACK_TOP_OFFSET;
        let regions = self.regions.clone();
        space
            .modify(move |space| {
                let mut regions = regions.lock().unwrap();
                let used: u64 = regions
                    .iter()
                    .filter(|region| region.borrowed != Some(Borrow::StackAlias))
                    .map(|region| region.size)
                    .sum();
                if PAGE_SIZE > MEMORY_SIZE.saturating_sub(used) {
                    return Err(OUT_OF_MEMORY);
                }

                let mut candidate = tls_limit - PAGE_SIZE;
                let mut insert_at = regions.partition_point(|region| region.start < tls_limit);
                for region in regions[..insert_at].iter().rev() {
                    if region.end() <= candidate {
                        break;
                    }
                    if region.start < stack_base + PAGE_SIZE {
                        return Err(OUT_OF_MEMORY);
                    }
                    candidate = candidate.min(region.start - PAGE_SIZE);
                    insert_at -= 1;
                }
                if candidate < stack_base {
                    return Err(OUT_OF_MEMORY);
                }

                let rw = MemProt::READ | MemProt::WRITE;
                space
                    .map(
                        PageNumber::from_vaddr(candidate),
                        NonZero::new(1).unwrap(),
                        rw,
                        Sharing::PrivateLazy,
                    )
                    .map_err(|_| OUT_OF_MEMORY)?;
                regions.insert(
                    insert_at,
                    Region {
                        start: candidate,
                        size: PAGE_SIZE,
                        kind: MemoryType::ThreadLocal,
                        permissions: rw,
                        borrowed: None,
                        permission_locked: false,
                    },
                );
                Ok(candidate)
            })
            .await
    }

    async fn release_tls(&self, space: &AddrSpace, tls: u64) {
        let regions = self.regions.clone();
        space
            .modify(move |space| {
                let _ = space.unmap(PageNumber::from_vaddr(tls), NonZero::new(1).unwrap());
                let mut regions = regions.lock().unwrap();
                if let Some(index) = regions.iter().position(|region| region.start == tls) {
                    regions.remove(index);
                }
            })
            .await;
    }

    async fn create_thread(
        &self,
        ctx: &TaskCtx<'_>,
        task: &mut TaskMutator<'_>,
        entry: u64,
        arg: u64,
        stack_top: u64,
        priority: i32,
        processor_id: i32,
    ) -> Result<u32, u64> {
        let priority = u8::try_from(priority)
            .ok()
            .filter(|&value| value <= 63)
            .ok_or(INVALID_PRIORITY)?;
        let core_count = ctx.cpu().core_count();
        let affinity = if processor_id == IDEAL_CORE_USE_PROCESS {
            Affinity::Any
        } else if let Ok(core) = usize::try_from(processor_id)
            && let Some(core_id) = CoreId::new(core).filter(|id| id.index() < core_count.get())
        {
            Affinity::Pinned(core_id)
        } else {
            return Err(INVALID_PROCESSOR_ID);
        };

        let handle = self.ipc.allocate_external_handle().ok_or(OUT_OF_HANDLES)?;
        let tls = match self.allocate_tls(ctx.process().addr_space()).await {
            Ok(tls) => tls,
            Err(error) => {
                self.ipc.release_external_handle();
                return Err(error);
            }
        };

        let pauth_keys = task.with_state(|state| state.pauth_keys);
        let options = TaskOptions {
            affinity,
            ..TaskOptions::default()
        };
        let paused = match ctx.process().spawn_task_paused(options, move |state| {
            state.pc = entry;
            state.sp = stack_top;
            state.tpidrro_el0 = tls;
            state.x[0] = arg;
            state.pauth_keys = pauth_keys;
        }) {
            Ok(paused) => paused,
            Err(_) => {
                self.release_tls(ctx.process().addr_space(), tls).await;
                self.ipc.release_external_handle();
                return Err(INVALID_STATE);
            }
        };

        let mut threads = self.threads.lock().unwrap();
        let id = threads.next_id;
        threads.next_id += 1;
        threads.entries.insert(
            handle,
            ThreadEntry {
                id,
                priority,
                tls,
                handle_open: true,
                exit: Arc::default(),
                ideal_core: match affinity {
                    Affinity::Pinned(core) => Some(core),
                    Affinity::Any => None,
                },
                state: ThreadState::Created(paused),
            },
        );
        Ok(handle)
    }

    fn start_thread(&self, handle: u32) -> u64 {
        let mut threads = self.threads.lock().unwrap();
        let main_handle_open = threads.main_handle_open;
        let Some(entry) = threads
            .entries
            .get_mut(&handle)
            .filter(|entry| entry.handle_open)
        else {
            return if handle == MAIN_THREAD_HANDLE as u32 && main_handle_open {
                INVALID_STATE
            } else {
                INVALID_HANDLE
            };
        };
        let placeholder = ThreadState::Started(match &entry.state {
            ThreadState::Created(paused) => paused.task().clone(),
            ThreadState::Started(_) | ThreadState::Exited => return INVALID_STATE,
        });
        let ThreadState::Created(paused) = std::mem::replace(&mut entry.state, placeholder) else {
            unreachable!();
        };
        drop(threads);
        let _ = paused.resume();
        0
    }

    fn thread_info(&self, ctx: &TaskCtx<'_>, handle: u32) -> Option<(u64, u8)> {
        let threads = self.threads.lock().unwrap();
        if handle == CURRENT_THREAD {
            return Some(
                threads
                    .entries
                    .values()
                    .find(|entry| entry.state.task() == Some(ctx.task()))
                    .map_or((1, self.main_priority), |entry| (entry.id, entry.priority)),
            );
        }
        if handle == MAIN_THREAD_HANDLE as u32 {
            return threads.main_handle_open.then_some((1, self.main_priority));
        }
        threads
            .entries
            .get(&handle)
            .filter(|entry| entry.handle_open)
            .map(|entry| (entry.id, entry.priority))
    }

    fn set_thread_core_mask(&self, handle: u32, ideal: i32, mask: u64) -> u64 {
        let mut threads = self.threads.lock().unwrap();
        let Some(entry) = threads
            .entries
            .get_mut(&handle)
            .filter(|entry| entry.handle_open)
        else {
            return INVALID_HANDLE;
        };
        let Some(task) = entry.state.task() else {
            return INVALID_STATE;
        };
        let count = task.cpu().core_count().get();
        let (ideal, mask) = if ideal == IDEAL_CORE_USE_PROCESS {
            (0, 1)
        } else {
            (ideal, mask)
        };
        if mask == 0 {
            return INVALID_COMBINATION;
        }
        if mask.checked_shr(count as u32).unwrap_or(0) != 0 {
            return INVALID_PROCESSOR_ID;
        }
        let core = CoreId::new(mask.trailing_zeros() as usize).unwrap();
        let preferred = match ideal {
            -1 => None,
            -3 => entry.ideal_core,
            index if index >= 0 && (index as usize) < count => CoreId::new(index as usize),
            _ => return INVALID_PROCESSOR_ID,
        };
        if preferred.is_some_and(|id| mask & (1 << id.index()) == 0) {
            return INVALID_COMBINATION;
        }
        if !mask.is_power_of_two() {
            return NOT_IMPLEMENTED;
        }
        if task
            .set_options(TaskOptions {
                affinity: Affinity::Pinned(core),
                ..TaskOptions::default()
            })
            .is_err()
        {
            return INVALID_STATE;
        }
        entry.ideal_core = preferred;
        0
    }

    fn close_thread_handle(&self, handle: u32) -> Result<Option<ThreadEntry>, u64> {
        let mut threads = self.threads.lock().unwrap();
        if handle == MAIN_THREAD_HANDLE as u32 {
            if std::mem::take(&mut threads.main_handle_open) {
                return Ok(None);
            }
            return Err(INVALID_HANDLE);
        }
        let Some(entry) = threads.entries.get_mut(&handle) else {
            return Err(INVALID_HANDLE);
        };
        if !std::mem::take(&mut entry.handle_open) {
            return Err(INVALID_HANDLE);
        }
        if matches!(entry.state, ThreadState::Started(_)) {
            Ok(None)
        } else {
            Ok(threads.entries.remove(&handle))
        }
    }

    async fn close_handle(&self, space: &AddrSpace, handle: u32) -> u64 {
        if let Some(result) = self.close_transfer(space, handle).await {
            return result;
        }
        match self.close_thread_handle(handle) {
            Ok(entry) => {
                if handle != MAIN_THREAD_HANDLE as u32 {
                    self.ipc.release_external_handle();
                }
                if let Some(ThreadEntry {
                    state: ThreadState::Created(paused),
                    tls,
                    ..
                }) = entry
                {
                    let _ = paused.task().kill(0);
                    drop(paused);
                    self.release_tls(space, tls).await;
                }
                0
            }
            Err(_) => self.ipc.close(handle),
        }
    }

    fn retire_thread(&self, task: &TaskHandle) -> (Option<u64>, Arc<Signal>) {
        let mut threads = self.threads.lock().unwrap();
        let Some((&handle, entry)) = threads
            .entries
            .iter_mut()
            .find(|(_, entry)| entry.state.task() == Some(task))
        else {
            return (None, threads.main_exit.clone());
        };
        entry.state = ThreadState::Exited;
        let tls = entry.tls;
        let exit = entry.exit.clone();
        if !entry.handle_open {
            threads.entries.remove(&handle);
        }
        (Some(tls), exit)
    }

    pub(super) async fn handle_svc(
        &self,
        id: u32,
        ctx: &TaskCtx<'_>,
        task: &mut TaskMutator<'_>,
    ) -> bool {
        let space = ctx.process().addr_space();
        let [x0, x1, x2, x3, x4, x5] = task.with_state(|state| state.x[..6].try_into().unwrap());
        let (result, value) = match id {
            0x01 => match self.resize_heap(space, x1).await {
                Ok(base) => (0, base),
                Err(result) => (result, 0),
            },
            0x02 => (self.protect_data(space, x0, x1, Some(x2 as u32)).await, 0),
            0x03 if x2 as u32 == PERMISSION_LOCKED => {
                if x3 as u32 != PERMISSION_LOCKED {
                    (INVALID_COMBINATION, 0)
                } else {
                    (self.protect_data(space, x0, x1, None).await, 0)
                }
            }
            0x04 | 0x05 => (
                self.stack_alias(
                    space,
                    StackAlias {
                        dst: x0,
                        src: x1,
                        size: x2,
                    },
                    id == 0x04,
                )
                .await
                .err()
                .unwrap_or(0),
                0,
            ),
            0x06 => (self.query_memory(task, x0, x2).await, 0),
            0x08 => match self
                .create_thread(ctx, task, x1, x2, x3, x4 as i32, x5 as i32)
                .await
            {
                Ok(handle) => (0, u64::from(handle)),
                Err(result) => (result, 0),
            },
            0x09 => (self.start_thread(x0 as u32), 0),
            0x0a => {
                let (tls, exit) = self.retire_thread(ctx.task());
                if let Some(tls) = tls {
                    self.release_tls(space, tls).await;
                }
                exit.set();
                task.exit_task(0).await;
            }
            0x0c => match self.thread_info(ctx, x1 as u32) {
                Some((_, priority)) => (0, u64::from(priority)),
                None => (INVALID_HANDLE, 0),
            },
            0x0f => (self.set_thread_core_mask(x0 as u32, x1 as i32, x2), 0),
            0x25 => match self.thread_info(ctx, x1 as u32) {
                Some((id, _)) => (0, id),
                None => (INVALID_HANDLE, 0),
            },
            0x10 => (task.core().index() as u64, 0),
            0x11 => (self.signal_cache(task, x0 as u32).await, 0),
            0x12 | 0x17 => (self.ipc.clear_event(x0 as u32, id == 0x17), 0),
            0x13 | 0x14 => (
                self.map_clock(space, x0 as u32, x1, x2, (id == 0x13).then_some(x3 as u32))
                    .await,
                0,
            ),
            0x15 => match self.create_transfer(space, x1, x2, x3 as u32).await {
                Ok(handle) => (0, u64::from(handle)),
                Err(result) => (result, 0),
            },
            0x16 => (self.close_handle(space, x0 as u32).await, 0),
            0x18 => match self
                .wait_synchronization(task, x1, x2 as u32, x3 as i64)
                .await
            {
                Ok(index) => (0, index as u64),
                Err(result) => (result, u32::MAX as u64),
            },
            0x1a => (
                self.arbitrate_lock(ctx, task, x0 as u32, x1, x2 as u32)
                    .await,
                0,
            ),
            0x1b => (self.arbitrate_unlock(ctx, task, x0).await, 0),
            0x1e => (ctx.cpu().system_tick(), 0),
            0x1f => match self.ipc.connect(task, x1).await {
                Ok(handle) => (0, u64::from(handle)),
                Err(result) => (result, 0),
            },
            0x21 => (self.ipc.request(self, task, x0 as u32).await, 0),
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
            if matches!(
                id,
                0x01 | 0x06 | 0x08 | 0x0c | 0x15 | 0x18 | 0x1f | 0x25 | 0x29
            ) {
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
