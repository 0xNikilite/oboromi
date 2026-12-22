use super::{
    AddrSpace, INVALID_ADDRESS, INVALID_CURRENT_MEMORY, INVALID_HANDLE, INVALID_PERMISSION,
    INVALID_POINTER, INVALID_SIZE, INVALID_STATE, MemProt, MemoryType, NonZero, OUT_OF_HANDLES,
    PAGE_SIZE, PageNumber, Process, Region, Signal, TaskMutator, replace_region,
};

use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Transfers {
    ranges: HashMap<u32, TransferRange>,
    cache: Option<SyncCache>,
}

#[derive(Clone, Copy)]
struct TransferRange {
    address: u64,
    size: u64,
    access: MemProt,
}

struct SyncCache {
    rw: u64,
    ro: u64,
    request: Option<u32>,
    acknowledged: u64,
    complete: Arc<Signal>,
}

const COUNTERS: usize = 192;
const VALUES: usize = 0x40;
const ACK: usize = VALUES + COUNTERS * 8;

impl Process {
    async fn set_transfer_permissions(
        &self,
        space: &AddrSpace,
        address: u64,
        size: u64,
        access: Option<MemProt>,
    ) -> Result<(), u64> {
        if !address.is_multiple_of(PAGE_SIZE) {
            return Err(INVALID_ADDRESS);
        }
        let count = NonZero::new(size / PAGE_SIZE)
            .filter(|_| size.is_multiple_of(PAGE_SIZE))
            .ok_or(INVALID_SIZE)?;
        let end = address
            .checked_add(size)
            .filter(|end| *end <= self.limit)
            .ok_or(INVALID_CURRENT_MEMORY)?;
        let regions = self.regions.clone();
        space
            .modify(move |space| {
                let mut regions = regions.lock().unwrap();
                let index = regions.partition_point(|r| r.end() <= address);
                let region = *regions.get(index).ok_or(INVALID_CURRENT_MEMORY)?;
                let rw = MemProt::READ | MemProt::WRITE;
                let expected = match access {
                    Some(_) => None,
                    None => Some(super::Borrow::Transfer),
                };
                if region.start > address
                    || region.end() < end
                    || region.kind != MemoryType::CodeMutable
                    || region.permission_locked
                    || region.borrowed != expected
                    || (access.is_some() && region.permissions != rw)
                {
                    return Err(INVALID_CURRENT_MEMORY);
                }
                let permissions = access.unwrap_or(rw);
                if permissions != region.permissions {
                    space
                        .protect(PageNumber::from_vaddr(address), count, permissions)
                        .map_err(|_| INVALID_CURRENT_MEMORY)?;
                }
                replace_region(
                    &mut regions,
                    index,
                    Region {
                        start: address,
                        size,
                        permissions,
                        borrowed: access.is_some().then_some(super::Borrow::Transfer),
                        ..region
                    },
                );
                Ok(())
            })
            .await
    }

    pub(super) async fn create_transfer(
        &self,
        space: &AddrSpace,
        address: u64,
        size: u64,
        perm: u32,
    ) -> Result<u32, u64> {
        let access = match perm {
            0 => MemProt::NONE,
            1 => MemProt::READ,
            3 => MemProt::READ | MemProt::WRITE,
            _ => return Err(INVALID_PERMISSION),
        };
        let handle = self.ipc.allocate_external_handle().ok_or(OUT_OF_HANDLES)?;
        if let Err(error) = self
            .set_transfer_permissions(space, address, size, Some(access))
            .await
        {
            self.ipc.release_external_handle();
            return Err(error);
        }
        self.transfers.lock().await.ranges.insert(
            handle,
            TransferRange {
                address,
                size,
                access,
            },
        );
        tracing::debug!(
            "Created transfer memory {handle:#x} at {address:#x}, size {size:#x}, permission {perm}"
        );
        Ok(handle)
    }

    pub(super) async fn close_transfer(&self, space: &AddrSpace, handle: u32) -> Option<u64> {
        let mut transfers = self.transfers.lock().await;
        if let Some(cache) = transfers
            .cache
            .as_mut()
            .filter(|c| c.request == Some(handle))
        {
            cache.request = None;
            self.ipc.release_external_handle();
            return Some(0);
        }
        let range = transfers.ranges.remove(&handle)?;
        if transfers
            .cache
            .as_ref()
            .is_some_and(|c| c.rw == range.address || c.ro == range.address)
        {
            self.ipc.release_external_handle();
            return Some(0);
        }
        match self
            .set_transfer_permissions(space, range.address, range.size, None)
            .await
        {
            Ok(()) => {
                self.ipc.release_external_handle();
                Some(0)
            }
            Err(error) => {
                transfers.ranges.insert(handle, range);
                Some(error)
            }
        }
    }
}

fn initial_cache() -> [u8; 8192] {
    let mut page = [0; 8192];
    let header = [
        1u32,
        0,
        COUNTERS as u32 - 1,
        VALUES as u32,
        0,
        ACK as u32,
        8,
        ACK as u32 + 8,
    ];
    for (dst, word) in page.chunks_exact_mut(4).zip(header) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    // Unallocated counters have no completed fence value.
    page[VALUES..ACK].fill(0xff);
    page
}

impl Process {
    pub(super) async fn bind_cache(
        &self,
        task: &TaskMutator<'_>,
        tls: u64,
        handles: [u32; 2],
    ) -> Result<(), u64> {
        let mut transfers = self.transfers.lock().await;
        if transfers.cache.is_some() {
            return Err(INVALID_STATE);
        }
        let [rw, ro] = handles.map(|h| transfers.ranges.get(&h).copied());
        let rw = rw.ok_or(INVALID_HANDLE)?;
        let ro = ro.ok_or(INVALID_HANDLE)?;
        if rw.size != PAGE_SIZE || ro.size != PAGE_SIZE * 2 {
            return Err(INVALID_SIZE);
        }
        if rw.access != (MemProt::READ | MemProt::WRITE) || ro.access != MemProt::READ {
            return Err(INVALID_PERMISSION);
        }
        let (rw, ro) = (rw.address, ro.address);
        task.store_bytes(rw, &[0; 4096])
            .await
            .map_err(|_| INVALID_POINTER)?;
        task.store_bytes_force(ro, &initial_cache())
            .await
            .map_err(|_| INVALID_POINTER)?;
        let complete = Arc::new(Signal::default());
        let [request, done] = self.ipc.cache_events(complete.clone())?;
        let mut reply = [0; 24];
        for (dst, word) in reply
            .chunks_exact_mut(4)
            .zip([0, 0x8000_0001, 4 << 4, request, done, 0])
        {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        if task.store_bytes(tls, &reply).await.is_err() {
            self.ipc.release_external_handle();
            self.ipc.close(done);
            return Err(INVALID_POINTER);
        }
        transfers.cache = Some(SyncCache {
            rw,
            ro,
            request: Some(request),
            acknowledged: 0,
            complete,
        });
        Ok(())
    }

    pub(super) async fn signal_cache(&self, task: &TaskMutator<'_>, handle: u32) -> u64 {
        let mut transfers = self.transfers.lock().await;
        let Some(cache) = transfers
            .cache
            .as_mut()
            .filter(|c| c.request == Some(handle))
        else {
            return INVALID_HANDLE;
        };
        let mut requests = [0; 32];
        if task.load_bytes(cache.rw, &mut requests).await.is_err() {
            return INVALID_POINTER;
        }
        let groups = u64::from_le_bytes(requests[..8].try_into().unwrap());
        let changed = (groups ^ cache.acknowledged) & 7;
        if changed == 0 {
            return 0;
        }
        // The guest toggles a group bit after writing its slot mask.
        for group in 0..COUNTERS / 64 {
            if changed & (1 << group) == 0 {
                continue;
            }
            let offset = 8 * (group + 1);
            if task
                .store_bytes_force(
                    cache.ro + (ACK + offset) as u64,
                    &requests[offset..offset + 8],
                )
                .await
                .is_err()
            {
                return INVALID_POINTER;
            }
        }
        if task
            .store_bytes_force(cache.ro + ACK as u64, &requests[..8])
            .await
            .is_err()
        {
            return INVALID_POINTER;
        }
        cache.acknowledged = groups;
        cache.complete.set();
        0
    }
}

#[test]
fn sync_cache_starts_with_unallocated_counters_and_no_acknowledgements() {
    let cache = initial_cache();
    assert_eq!(u32::from_le_bytes(cache[8..12].try_into().unwrap()), 191);
    assert_eq!(u32::from_le_bytes(cache[20..24].try_into().unwrap()), 0x640);
    assert!(cache[0x40..0x640].iter().all(|&b| b == 0xff));
    assert!(cache[0x640..].iter().all(|&b| b == 0));
}
