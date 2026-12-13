use super::{
    AddrSpace, INVALID_ADDRESS, INVALID_HANDLE, INVALID_MEMORY_REGION, INVALID_PERMISSION,
    INVALID_SIZE, INVALID_STATE, MemProt, MemoryType, NonZero, OUT_OF_MEMORY, PAGE_SIZE,
    PageNumber, Process, Region,
};
use std::{fs::File, io::Write, sync::Arc, time::SystemTime};

// The guest adds elapsed counter time to the steady clock base. Local time
// uses the same epoch. The network clock stays uninitialized while offline.
fn time_page(epoch_ns: u64, source: [u8; 16]) -> [u8; 4096] {
    let mut page = [0; 4096];
    // Each field has a sequence counter followed by two slots. Sequence zero selects slot zero.
    page[0x08..0x10].copy_from_slice(&epoch_ns.to_le_bytes());
    page[0x10..0x20].copy_from_slice(&source);
    page[0x48..0x50].copy_from_slice(&(epoch_ns / 1_000_000_000).to_le_bytes());
    page[0x50..0x60].copy_from_slice(&source);
    // Equal adjustment bounds keep the clock rate constant.
    page[0xf0..0xf8].copy_from_slice(&epoch_ns.to_le_bytes());
    page[0xf8..0x100].copy_from_slice(&epoch_ns.to_le_bytes());
    page[0x100..0x110].copy_from_slice(&source);
    page
}

pub(super) fn clock_memory() -> std::io::Result<Arc<File>> {
    let mut source = [0; 16];
    getrandom::fill(&mut source).map_err(std::io::Error::other)?;
    let epoch = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(std::io::Error::other)?;
    let mut file = tempfile::tempfile()?;
    file.write_all(&time_page(epoch.as_nanos() as u64, source))?;
    Ok(Arc::new(file))
}

impl Process {
    pub(super) async fn map_clock(
        &self,
        space: &AddrSpace,
        handle: u32,
        address: u64,
        size: u64,
        permission: Option<u32>,
    ) -> u64 {
        if !address.is_multiple_of(PAGE_SIZE) {
            return INVALID_ADDRESS;
        }
        if size != PAGE_SIZE {
            return INVALID_SIZE;
        }
        if permission.is_some_and(|p| p != 1) {
            return INVALID_PERMISSION;
        }
        if !self.ipc.is_time_handle(handle) {
            return INVALID_HANDLE;
        }
        if address < 0x0800_0000
            || (self.heap_base()..self.heap_base() + self.heap_capacity()).contains(&address)
            || address >= self.limit - super::STACK_REGION_SIZE
            || (self.alias_base()..self.alias_base() + self.alias_size()).contains(&address)
        {
            return INVALID_MEMORY_REGION;
        }
        let regions = self.regions.clone();
        let file = self.clock.clone();
        space
            .modify(move |space| {
                let mut regions = regions.lock().unwrap();
                let index = regions.partition_point(|region| region.end() <= address);
                let page = PageNumber::from_vaddr(address);
                let count = NonZero::new(1).unwrap();
                if permission.is_some() {
                    if regions.get(index).is_some_and(|r| r.start < address + size) {
                        return INVALID_STATE;
                    }
                    if space
                        .map_object_dyn(page, count, file, true, MemProt::READ)
                        .is_err()
                    {
                        return OUT_OF_MEMORY;
                    }
                    regions.insert(
                        index,
                        Region {
                            start: address,
                            size,
                            kind: MemoryType::Shared,
                            permissions: MemProt::READ,
                            borrowed: false,
                            permission_locked: false,
                        },
                    );
                } else {
                    if !regions
                        .get(index)
                        .is_some_and(|r| r.start == address && r.kind == MemoryType::Shared)
                        || space.unmap(page, count).is_err()
                    {
                        return INVALID_STATE;
                    }
                    regions.remove(index);
                }
                0
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_steady_clocks_share_a_source_and_epoch() {
        let epoch = 1_800_000_000_500_000_000;
        let page = time_page(epoch, [7; 16]);
        let read = |at| u64::from_le_bytes(page[at..at + 8].try_into().unwrap());
        assert_eq!(read(8), epoch);
        assert_eq!(read(0x40), 0);
        assert_eq!(read(0x48), epoch / 1_000_000_000);
        assert_eq!(&page[0x10..0x20], &[7; 16]);
        assert_eq!(&page[0x50..0x60], &page[0x10..0x20]);
        assert_eq!(read(0xf0), epoch);
        assert_eq!(read(0xf8), epoch);
    }
}
