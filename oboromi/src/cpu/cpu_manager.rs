//! A64 tasks running in a shared guest address space.

use super::horizon::Process;
use rapid_arm_emu::address_space::{
    AddrSpace, GuestVaBits, MemProt, PAGE_SIZE, PageNumber, Sharing,
};
use rapid_arm_emu::handler::{
    ContextHandler, Exception, InterruptHandler, SpawnCtx, TaskCtx, TaskMutator,
};
use rapid_arm_emu::state::{ExecState, PState};
use rapid_arm_emu::{
    Affinity, CoreId, Cpu, CpuBuilder, Isa, ProcessHandle, TaskHandle, TaskOptions,
};
use std::{
    collections::HashMap,
    error::Error,
    fmt,
    fs::File,
    num::NonZero,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

pub const CORE_COUNT: usize = 8;
pub const MEMORY_SIZE: u64 = 12 * 1024 * 1024 * 1024;
pub const MEMORY_BASE: u64 = 0;
const SWITCH_2_COUNTER_HZ: NonZero<u32> = NonZero::new(31_250_000).unwrap();

pub struct Stop {
    pub exception: Exception,
    pub state: ExecState,
    pub exit_code: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutError;

impl fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("guest task timed out")
    }
}

impl Error for TimeoutError {}

type StopSlot = Arc<Mutex<Option<(Exception, ExecState)>>>;
type TaskStops = Arc<Mutex<HashMap<TaskHandle, StopSlot>>>;
type ProcessStops = Arc<Mutex<HashMap<ProcessHandle, StopSlot>>>;
type Processes = Arc<RwLock<HashMap<ProcessHandle, Arc<Process>>>>;

const MAX_DEBUG_OUTPUT: usize = 64 * 1024;
const INVALID_SIZE: u64 = 0xca01;
const INVALID_CURRENT_MEMORY: u64 = 0xd401;

#[derive(Default)]
pub(super) struct DebugOutput {
    pub bytes: Vec<u8>,
    pub truncated: bool,
}

pub(super) type DebugCapture = Arc<Mutex<DebugOutput>>;

struct RawHandler {
    stops: TaskStops,
    debug: Option<DebugCapture>,
}

struct HorizonHandler {
    stops: ProcessStops,
    debug: DebugCapture,
    processes: Processes,
}

async fn output_debug_string(task: &mut TaskMutator<'_>, capture: &DebugCapture) -> u64 {
    let (address, size) = task.with_state(|state| (state.x[0], state.x[1]));
    if size == 0 {
        return 0;
    }
    if size > MAX_DEBUG_OUTPUT as u64 {
        return INVALID_SIZE;
    }
    if address.checked_add(size).is_none() {
        return INVALID_CURRENT_MEMORY;
    }

    let mut bytes = vec![0; size as usize];
    if task.load_bytes(address, &mut bytes).await.is_err() {
        return INVALID_CURRENT_MEMORY;
    }

    let mut log = capture.lock().unwrap();
    let available = MAX_DEBUG_OUTPUT - log.bytes.len();
    log.truncated |= bytes.len() > available;
    log.bytes
        .extend_from_slice(&bytes[..bytes.len().min(available)]);
    0
}

impl InterruptHandler for RawHandler {
    fn on_exception<'t, 'a: 't>(
        &'a self,
        ctx: TaskCtx<'t>,
        mut task: TaskMutator<'t>,
        exception: Exception,
    ) -> impl ContextHandler + 't {
        async move {
            if matches!(exception, Exception::UserHalt(_)) {
                return;
            }
            if matches!(exception, Exception::Svc(0x27))
                && let Some(capture) = &self.debug
            {
                let result = output_debug_string(&mut task, capture).await;
                task.with_state(|state| state.x[0] = result);
                return;
            }
            let slot = self.stops.lock().unwrap().get(ctx.task()).cloned();
            if let Some(slot) = slot {
                let state = task.with_state(|state| state.clone());
                slot.lock().unwrap().get_or_insert((exception, state));
            }
            task.exit_task(0).await;
        }
    }

    fn on_task_spawn(&self, ctx: &mut SpawnCtx<'_>) {
        self.stops
            .lock()
            .unwrap()
            .insert(ctx.task().clone(), Arc::new(Mutex::new(None)));
    }
}

impl InterruptHandler for HorizonHandler {
    fn on_exception<'t, 'a: 't>(
        &'a self,
        ctx: TaskCtx<'t>,
        mut task: TaskMutator<'t>,
        exception: Exception,
    ) -> impl ContextHandler + 't {
        async move {
            if matches!(exception, Exception::UserHalt(_)) {
                return;
            }
            if let Exception::Svc(id) = exception {
                if id == 0x27 {
                    let result = output_debug_string(&mut task, &self.debug).await;
                    task.with_state(|state| state.x[0] = result);
                    return;
                }
                let process = self.processes.read().unwrap().get(ctx.process()).cloned();
                if let Some(process) = process
                    && process.handle_svc(id, &ctx, &mut task).await
                {
                    return;
                }
            }
            let slot = self.stops.lock().unwrap().get(ctx.process()).cloned();
            if let Some(slot) = slot {
                let state = task.with_state(|state| state.clone());
                slot.lock().unwrap().get_or_insert((exception, state));
            }
            task.exit_process(0).await;
        }
    }

    fn on_process_exit(&self, process: &ProcessHandle, _: i64) {
        self.stops.lock().unwrap().remove(process);
        self.processes.write().unwrap().remove(process);
    }
}

pub type BackendError = Box<dyn Error + Send + Sync>;

fn page_range(base: u64, size: u64) -> Result<(PageNumber, NonZero<u64>), BackendError> {
    if !base.is_multiple_of(PAGE_SIZE) || !size.is_multiple_of(PAGE_SIZE) {
        return Err("guest mapping must be page aligned".into());
    }
    let count = NonZero::new(size / PAGE_SIZE).ok_or("guest mapping must be nonempty")?;
    Ok((PageNumber::from_vaddr(base), count))
}

fn validate_a64(state: &ExecState) -> Result<(), BackendError> {
    if state.pstate.0 & (PState::nRW.0 | PState::T.0) != 0 {
        return Err("expected A64 register state".into());
    }
    Ok(())
}

fn pinned_to(core: usize, count: NonZero<usize>) -> Result<TaskOptions, BackendError> {
    let core = CoreId::new(core)
        .filter(|id| id.index() < count.get())
        .ok_or("core index out of range")?;
    Ok(TaskOptions {
        affinity: Affinity::Pinned(core),
        ..TaskOptions::default()
    })
}

fn take_stop(slot: &StopSlot, exit_code: i64) -> Result<Stop, BackendError> {
    let (exception, state) = slot
        .lock()
        .unwrap()
        .take()
        .ok_or("guest task exited without reporting a stop")?;
    Ok(Stop {
        exception,
        state,
        exit_code,
    })
}

fn with_paused_task_state<R>(
    task: &TaskHandle,
    edit: impl FnOnce(&mut ExecState) -> R,
) -> Result<R, BackendError> {
    let mut paused = task.cpu().block_on(task.pause())?;
    let mut state = paused.state().clone();
    let result = edit(&mut state);
    validate_a64(&state)?;
    *paused.state_mut() = state;
    Ok(result)
}

/// Thin wrapper around a running [`TaskHandle`]. Dropping kills the task.
pub struct RapidTask {
    task: TaskHandle,
    stop: StopSlot,
    task_stops: TaskStops,
}

impl RapidTask {
    pub fn handle(&self) -> &TaskHandle {
        &self.task
    }

    /// Pause at an instruction boundary and resume after applying the register edits.
    pub fn with_paused_state<R>(
        &self,
        edit: impl FnOnce(&mut ExecState) -> R,
    ) -> Result<R, BackendError> {
        with_paused_task_state(&self.task, edit)
    }

    /// Wait for the task to exit and return its final exception, registers, and exit code.
    pub fn wait(self) -> Result<Stop, BackendError> {
        let exit_code = self.task.cpu().block_on(self.task.exit_signal());
        take_stop(&self.stop, exit_code)
    }

    /// Cancel the task if it does not reach an exception within the deadline.
    pub fn wait_timeout(self, timeout: Duration) -> Result<Stop, BackendError> {
        let exit_code = self
            .task
            .cpu()
            .block_on(async { tokio::time::timeout(timeout, self.task.exit_signal()).await })
            .map_err(|_| TimeoutError)?;
        take_stop(&self.stop, exit_code)
    }
}

impl Drop for RapidTask {
    fn drop(&mut self) {
        self.task_stops.lock().unwrap().remove(&self.task);
        let _ = self.task.kill(-1);
    }
}

/// Thin wrapper around a running [`ProcessHandle`]. Dropping kills the process.
pub struct RapidProcess {
    process: ProcessHandle,
    main_task: TaskHandle,
    stop: StopSlot,
    task_stops: Option<TaskStops>,
}

impl RapidProcess {
    pub fn handle(&self) -> &ProcessHandle {
        &self.process
    }

    pub fn main_task(&self) -> &TaskHandle {
        &self.main_task
    }

    /// Start another thread in this guest process.
    pub fn spawn_task(&self, core: usize, initial: ExecState) -> Result<RapidTask, BackendError> {
        let task_stops = self
            .task_stops
            .as_ref()
            .ok_or("cannot spawn raw RapidTask inside a Horizon process")?;
        validate_a64(&initial)?;
        let options = pinned_to(core, self.process.cpu().core_count())?;
        let task = self.process.spawn_task(options, |state| *state = initial)?;
        let stop = task_stops
            .lock()
            .unwrap()
            .get(&task)
            .cloned()
            .expect("on_task_spawn registers a stop slot for every task");
        Ok(RapidTask {
            task,
            stop,
            task_stops: task_stops.clone(),
        })
    }

    /// Pause the main task at an instruction boundary and resume after applying register edits.
    pub fn with_paused_state<R>(
        &self,
        edit: impl FnOnce(&mut ExecState) -> R,
    ) -> Result<R, BackendError> {
        with_paused_task_state(&self.main_task, edit)
    }

    /// Wait for the process to exit and return its final exception, registers, and exit code.
    pub fn wait(self) -> Result<Stop, BackendError> {
        let exit_code = self.process.cpu().block_on(self.process.exit_signal());
        take_stop(&self.stop, exit_code)
    }

    /// Cancel the process if it does not exit within the deadline.
    pub fn wait_timeout(self, timeout: Duration) -> Result<Stop, BackendError> {
        let exit_code = self
            .process
            .cpu()
            .block_on(async { tokio::time::timeout(timeout, self.process.exit_signal()).await })
            .map_err(|_| TimeoutError)?;
        take_stop(&self.stop, exit_code)
    }
}

impl Drop for RapidProcess {
    fn drop(&mut self) {
        if let Some(task_stops) = &self.task_stops {
            task_stops.lock().unwrap().remove(&self.main_task);
        }
        let _ = self.process.kill(-1);
    }
}

/// Convenience helpers for populating a guest [`AddrSpace`] before spawning a process.
pub trait AddrSpaceExt {
    fn map_code_blocking(&mut self, base: u64, image: File) -> Result<(), BackendError>;

    fn map_image_blocking(
        &mut self,
        base: u64,
        image: File,
        permissions: MemProt,
    ) -> Result<(), BackendError>;

    /// Map zeroed RAM, allocating backing pages on first write.
    fn map_ram_blocking(&mut self, base: u64, size: u64) -> Result<(), BackendError>;
}

impl AddrSpaceExt for AddrSpace {
    fn map_code_blocking(&mut self, base: u64, image: File) -> Result<(), BackendError> {
        self.map_image_blocking(base, image, MemProt::READ | MemProt::EXECUTE)
    }

    fn map_image_blocking(
        &mut self,
        base: u64,
        image: File,
        permissions: MemProt,
    ) -> Result<(), BackendError> {
        let size = image.metadata()?.len();
        let (page, count) = page_range(base, size)?;
        self.modify_blocking(|space| space.map_object(page, count, image, false, permissions))?;
        Ok(())
    }

    fn map_ram_blocking(&mut self, base: u64, size: u64) -> Result<(), BackendError> {
        let (page, count) = page_range(base, size)?;
        self.modify_blocking(|space| {
            space.map(
                page,
                count,
                MemProt::READ | MemProt::WRITE,
                Sharing::PrivateLazy,
            )
        })?;
        Ok(())
    }
}

enum CpuState {
    Raw(TaskStops),
    Horizon {
        stops: ProcessStops,
        processes: Processes,
    },
}

/// Emulated CPU instance managing cores and guest processes.
pub struct CpuManager {
    cpu: Cpu,
    state: CpuState,
}

impl CpuManager {
    /// Start the console's CPU cores.
    pub fn new() -> Result<Self, BackendError> {
        Self::with_cores(NonZero::new(CORE_COUNT).unwrap())
    }

    pub fn with_cores(cores: NonZero<usize>) -> Result<Self, BackendError> {
        Self::with_debug_capture(cores, None)
    }

    pub(super) fn with_debug_capture(
        cores: NonZero<usize>,
        debug: Option<DebugCapture>,
    ) -> Result<Self, BackendError> {
        let builder = Cpu::builder()
            .core_count(cores)
            .ram_bytes(usize::try_from(MEMORY_SIZE)?);
        Self::build_raw(builder, debug)
    }

    pub(super) fn for_exefs(
        debug: DebugCapture,
        address_limit: u64,
    ) -> Result<Self, BackendError> {
        let mut builder = Cpu::builder()
            .core_count(NonZero::new(CORE_COUNT).unwrap())
            .ram_bytes(usize::try_from(MEMORY_SIZE)?)
            .counter_frequency(SWITCH_2_COUNTER_HZ);
        if address_limit == 1 << GuestVaBits::Bits39.bits() {
            builder = builder.guest_va_bits(GuestVaBits::Bits39);
        }
        let stops = Arc::new(Mutex::new(HashMap::new()));
        let processes = Arc::new(RwLock::new(HashMap::new()));
        let cpu = builder.build(HorizonHandler {
            stops: stops.clone(),
            debug,
            processes: processes.clone(),
        })?;
        Ok(Self {
            cpu,
            state: CpuState::Horizon { stops, processes },
        })
    }

    pub(crate) fn with_ram_size(cores: NonZero<usize>, bytes: usize) -> Result<Self, BackendError> {
        Self::build_raw(Cpu::builder().core_count(cores).ram_bytes(bytes), None)
    }

    fn build_raw(builder: CpuBuilder, debug: Option<DebugCapture>) -> Result<Self, BackendError> {
        let stops = Arc::new(Mutex::new(HashMap::new()));
        let cpu = builder.build(RawHandler {
            stops: stops.clone(),
            debug,
        })?;
        Ok(Self {
            cpu,
            state: CpuState::Raw(stops),
        })
    }

    /// Create a fresh, isolated guest address space for a process.
    pub fn create_address_space(&self) -> AddrSpace {
        self.cpu.handle().create_addr_space()
    }

    pub fn core_count(&self) -> NonZero<usize> {
        self.cpu.handle().core_count()
    }

    /// Start a new guest process pinned to `core`, taking ownership of `space`.
    pub fn spawn_process(
        &self,
        space: AddrSpace,
        core: usize,
        initial: ExecState,
    ) -> Result<RapidProcess, BackendError> {
        let CpuState::Raw(task_stops) = &self.state else {
            return Err("CPU was constructed with a Horizon handler".into());
        };
        validate_a64(&initial)?;
        let options = pinned_to(core, self.core_count())?;
        let (process, main_task) =
            self.cpu
                .handle()
                .spawn_process(space, Isa::A64, options, |state| *state = initial)?;
        let stop = task_stops
            .lock()
            .unwrap()
            .get(&main_task)
            .cloned()
            .expect("on_task_spawn registers a stop slot for every task");
        Ok(RapidProcess {
            process,
            main_task,
            stop,
            task_stops: Some(task_stops.clone()),
        })
    }

    /// Start a new Horizon OS guest process pinned to `core`, taking ownership
    /// of `space` and registering `horizon` before the first instruction runs.
    pub(super) fn spawn_horizon_process(
        &self,
        space: AddrSpace,
        horizon: Arc<Process>,
        core: usize,
        initial: ExecState,
    ) -> Result<RapidProcess, BackendError> {
        let CpuState::Horizon { stops, processes } = &self.state else {
            return Err("CPU was not constructed with a Horizon handler".into());
        };
        validate_a64(&initial)?;
        let options = pinned_to(core, self.core_count())?;
        let (process, paused) =
            self.cpu
                .handle()
                .spawn_process_paused(space, Isa::A64, options, |state| *state = initial)?;
        let stop = Arc::new(Mutex::new(None));
        stops.lock().unwrap().insert(process.clone(), stop.clone());
        processes.write().unwrap().insert(process.clone(), horizon);
        let main_task = paused.resume();
        Ok(RapidProcess {
            process,
            main_task,
            stop,
            task_stops: None,
        })
    }
}
