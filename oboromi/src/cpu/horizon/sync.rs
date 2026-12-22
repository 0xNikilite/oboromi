use super::{
    CURRENT_THREAD, INVALID_ADDRESS, INVALID_CURRENT_MEMORY, INVALID_HANDLE, INVALID_POINTER,
    MAIN_THREAD_HANDLE, Process, kernel_error,
};
use event_listener::{Event, IntoNotification};
use rapid_arm_emu::handler::{TaskCtx, TaskMutator};
use std::{
    future::poll_fn,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
    time::Duration,
};

const TIMED_OUT: u64 = kernel_error(117);
const OUT_OF_RANGE: u64 = kernel_error(119);
const MAX_HANDLES: usize = 64;

#[derive(Default)]
pub(super) struct Signal {
    ready: AtomicBool,
    changed: Event,
}

impl Signal {
    pub(super) fn set(&self) {
        if !self.ready.swap(true, Ordering::Release) {
            self.changed.notify(usize::MAX);
        }
    }

    pub(super) fn clear(&self) -> bool {
        self.ready.swap(false, Ordering::AcqRel)
    }
}

async fn wait_any(signals: &[Arc<Signal>], timeout: i64) -> Result<usize, u64> {
    if let Some(index) = signals.iter().position(|s| s.ready.load(Ordering::Acquire)) {
        return Ok(index);
    }
    if timeout == 0 {
        return Err(TIMED_OUT);
    }

    let timer = (timeout > 0).then(|| {
        tokio::time::sleep(Duration::from_nanos(timeout as u64))
    });

    let timer = std::pin::pin!(timer);
    let mut timer = timer.as_pin_mut();

    // Register before rechecking so a signal between the fast path and sleep isn't lost.
    let mut waits: Vec<_> = signals.iter().map(|s| s.changed.listen()).collect();
    poll_fn(|cx| {
        for (index, wait) in waits.iter_mut().enumerate() {
            if signals[index].ready.load(Ordering::Acquire) || Pin::new(wait).poll(cx).is_ready() {
                return Poll::Ready(Ok(index));
            }
        }
        if let Some(ref mut delay) = timer
            && delay.as_mut().poll(cx).is_ready()
        {
            return Poll::Ready(Err(TIMED_OUT));
        }
        Poll::Pending
    })
    .await
}

impl Process {
    fn signal_for_handle(&self, handle: u32) -> Option<Arc<Signal>> {
        if let Some(event) = self.ipc.event(handle) {
            return Some(event);
        }
        let threads = self.threads.lock().unwrap();
        if handle == MAIN_THREAD_HANDLE as u32 && threads.main_handle_open {
            return Some(threads.main_exit.clone());
        }
        threads
            .entries
            .get(&handle)
            .filter(|entry| entry.handle_open)
            .map(|entry| entry.exit.clone())
    }

    pub(super) async fn wait_synchronization(
        &self,
        task: &TaskMutator<'_>,
        address: u64,
        count: u32,
        timeout: i64,
    ) -> Result<usize, u64> {
        let mut bytes = [0; MAX_HANDLES * 4];
        if count as usize > MAX_HANDLES {
            return Err(OUT_OF_RANGE);
        }
        let bytes = &mut bytes[..count as usize * 4];
        if !bytes.is_empty()
            && (address.checked_add(bytes.len() as u64).is_none()
                || task.load_bytes(address, bytes).await.is_err())
        {
            return Err(INVALID_POINTER);
        }
        // Keep the objects alive even if another thread closes a handle during the wait.
        let signals = bytes
            .chunks_exact(4)
            .map(|word| {
                let handle = u32::from_le_bytes(word.try_into().unwrap());
                self.signal_for_handle(handle).ok_or(INVALID_HANDLE)
            })
            .collect::<Result<Vec<_>, _>>()?;
        wait_any(&signals, timeout).await
    }
}

const WAITERS: u32 = 1 << 30;

pub(super) struct LockWaiter {
    address: u64,
    owner: u64,
    thread: u64,
    priority: u8,
    tag: u32,
    wake: Event<u64>,
}

async fn handoff(
    waiters: &mut Vec<LockWaiter>,
    owner: u64,
    address: u64,
    store: impl AsyncFnOnce(u32) -> Result<(), u64>,
) -> Result<Option<LockWaiter>, u64> {
    let matches = |w: &LockWaiter| w.owner == owner && w.address == address;
    let candidates = waiters.iter().enumerate().filter(|(_, w)| matches(w));
    let Some((index, next)) = candidates.min_by_key(|(_, w)| w.priority) else {
        store(0).await?;
        return Ok(None);
    };
    let more = waiters.iter().filter(|w| matches(w)).nth(1).is_some();
    let word = next.tag | if more { WAITERS } else { 0 };
    // A failed guest store must leave the original owner and queue intact.
    store(word).await?;
    let next = waiters.remove(index);
    for waiter in waiters.iter_mut().filter(|w| matches(w)) {
        waiter.owner = next.thread;
    }
    Ok(Some(next))
}

impl Process {
    pub(super) async fn arbitrate_lock(
        &self,
        ctx: &TaskCtx<'_>,
        task: &TaskMutator<'_>,
        owner: u32,
        address: u64,
        tag: u32,
    ) -> u64 {
        if !address.is_multiple_of(4) {
            return INVALID_ADDRESS;
        }
        // Unlock must not race the check of the guest word and insertion into the queue.
        let mut waiters = self.waiters.lock().await;
        let Ok(value) = task.load::<u32>(address).await else {
            return INVALID_CURRENT_MEMORY;
        };
        if value != owner | WAITERS {
            return 0;
        }
        let Some((owner, _)) = self
            .thread_info(ctx, owner)
            .filter(|_| owner != CURRENT_THREAD)
        else {
            return INVALID_HANDLE;
        };
        let (thread, priority) = self.thread_info(ctx, CURRENT_THREAD).unwrap();
        let wake = Event::with_tag();
        let listener = wake.listen();
        waiters.push(LockWaiter {
            address,
            owner,
            thread,
            priority,
            tag,
            wake,
        });
        drop(waiters);
        listener.await
    }

    pub(super) async fn arbitrate_unlock(
        &self,
        ctx: &TaskCtx<'_>,
        task: &TaskMutator<'_>,
        address: u64,
    ) -> u64 {
        if !address.is_multiple_of(4) {
            return INVALID_ADDRESS;
        }
        let mut waiters = self.waiters.lock().await;
        let (owner, _) = self.thread_info(ctx, CURRENT_THREAD).unwrap();
        let next = handoff(&mut waiters, owner, address, async |word| {
            task.store(address, word)
                .await
                .map_err(|_| INVALID_CURRENT_MEMORY)
        })
        .await;
        drop(waiters);
        match next {
            Ok(Some(next)) => {
                next.wake.notify(1.tag(0));
                0
            }
            Ok(None) => 0,
            Err(error) => error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        pin::pin,
        task::{Context, Waker},
    };

    #[tokio::test]
    async fn lock_handoff_preserves_fifo_within_a_priority() {
        let waiter = |thread, priority, address| LockWaiter {
            address,
            owner: 1,
            thread,
            priority,
            tag: thread as u32 + 100,
            wake: Event::with_tag(),
        };
        let mut queue = vec![
            waiter(2, 20, 8),
            waiter(3, 10, 8),
            waiter(4, 10, 8),
            waiter(5, 1, 16),
        ];
        let failed = handoff(&mut queue, 1, 8, async |_| {
            Err(INVALID_CURRENT_MEMORY)
        }).await;
        assert!(matches!(failed, Err(INVALID_CURRENT_MEMORY)));
        assert_eq!(queue.len(), 4);
        assert!(queue.iter().all(|w| w.owner == 1));

        for (owner, address, expected) in [
            (1, 8, 103 | WAITERS),
            (1, 8, 0),
            (3, 8, 104 | WAITERS),
            (4, 8, 102),
            (1, 16, 105),
        ] {
            let next = handoff(&mut queue, owner, address, async |word| {
                assert_eq!(word, expected);
                Ok(())
            })
            .await
            .unwrap();
            assert_eq!(next.is_some(), expected != 0);
        }
        assert!(queue.is_empty());
    }

    #[tokio::test]
    async fn wait_returns_the_first_ready_index_without_consuming_the_signal() {
        let objects = [Arc::new(Signal::default()), Arc::new(Signal::default())];
        assert_eq!(wait_any(&objects, 0).await, Err(TIMED_OUT));
        objects[1].set();
        objects[0].set();
        assert_eq!(wait_any(&objects, 0).await, Ok(0));
        assert!(objects[0].clear());
        assert_eq!(wait_any(&objects, -1).await, Ok(1));
        assert!(objects[1].clear());
        assert_eq!(wait_any(&objects, 100_000).await, Err(TIMED_OUT));
    }

    #[tokio::test]
    async fn clearing_an_event_does_not_cancel_an_existing_wakeup() {
        let objects = [Arc::new(Signal::default())];
        let mut wait = pin!(wait_any(&objects, -1));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        objects[0].set();
        assert!(objects[0].clear());
        assert_eq!(wait.as_mut().poll(&mut cx), Poll::Ready(Ok(0)));
        assert_eq!(wait_any(&objects, 0).await, Err(TIMED_OUT));
    }
}
