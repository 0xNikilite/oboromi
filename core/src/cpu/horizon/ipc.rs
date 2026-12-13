mod graphics;

use super::{
    CURRENT_PROCESS, INVALID_COMBINATION, INVALID_HANDLE, INVALID_POINTER, INVALID_STATE,
    NOT_IMPLEMENTED, OUT_OF_HANDLES, Signal, kernel_error,
};
use crate::nn::hipc::HeaderData;
use rapid_arm_emu::handler::TaskMutator;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    sync::{Arc, Mutex},
};

const NOT_FOUND: u64 = kernel_error(121);
const SESSION_CLOSED: u64 = kernel_error(123);
const SM_INVALID_CLIENT: u64 = (2 << 9) | 21;
const SM_NOT_REGISTERED: u64 = (7 << 9) | 21;
const CMIF_IN_MAGIC: u32 = u32::from_le_bytes(*b"SFCI");
const CMIF_OUT_MAGIC: u32 = u32::from_le_bytes(*b"SFCO");
const IPC_BUFFER_SIZE: usize = 0x100;
const MAX_HANDLES: usize = 1024;
const MAX_DOMAIN_OBJECTS: usize = 1024;
const ROOT_OBJECT: u32 = 1;

#[derive(Default)]
pub(super) struct Sessions {
    state: Mutex<SessionTable>,
    romfs: Option<Mutex<File>>,
}

struct SessionTable {
    next: u32,
    external_handles: usize,
    // A disconnected client keeps its handle until CloseHandle.
    clients: HashMap<u32, Option<u32>>,
    sessions: HashMap<u32, Session>,
    events: HashMap<u32, Arc<Signal>>,
    time_handles: HashSet<u32>,
    applet_message: Arc<Signal>,
    graphics_session: Option<u32>,
    graphics: graphics::Supervisor,
    romfs_size: Option<u64>,
    cpu_boost: u32,
    focus_changed: bool,
    focus_notifications: bool,
    suspend_out_of_focus: bool,
    rtc_screen_sharing_audio: bool,
    suspended_tick: Arc<Signal>,
    gpu_error: Arc<Signal>,
    running: bool,
    foreground: bool,
    master_volume: [f32; 2],
    exit_to_library_applet: bool,
}

impl Default for SessionTable {
    fn default() -> Self {
        let applet_message = Arc::new(Signal::default());
        applet_message.set();
        Self {
            applet_message,
            graphics_session: None,
            graphics: Default::default(),
            romfs_size: None,
            cpu_boost: 0,
            focus_changed: true,
            focus_notifications: true,
            suspend_out_of_focus: false,
            rtc_screen_sharing_audio: false,
            next: 0x8002,
            external_handles: 0,
            clients: HashMap::new(),
            sessions: HashMap::new(),
            events: HashMap::new(),
            time_handles: HashSet::new(),
            suspended_tick: Arc::default(),
            gpu_error: Arc::default(),
            running: false,
            foreground: true,
            master_volume: [1.0; 2],
            exit_to_library_applet: false,
        }
    }
}

struct Session {
    root: Service,
    domain: Option<Domain>,
    clients: usize,
    slots: Vec<Option<Arc<Signal>>>,
    worker: Option<u32>,
    devices: HashSet<u32>,
    display_refs: u32,
    monitors: [Option<u32>; 8],
}

struct Domain {
    next: u32,
    objects: HashMap<u32, Service>,
}

#[derive(Clone, Copy, Debug)]
enum Service {
    Manager { registered: bool },
    LogService,
    Logger,
    AppletService,
    ApplicationProxy,
    SelfController,
    WindowController,
    AudioController,
    DisplayController,
    DebugFunctions,
    GraphicsSupervisor,
    GpuControl,
    GpuWorker,
    Display,
    Syncpoint,
    NvDrv { firmware_margin: bool },
    LibraryAppletCreator,
    ApplicationFunctions,
    PerformanceFunctions,
    GraphicsScale,
    CommonState,
    AddOnContent,
    ErrorContext,
    Random,
    DataStorage,
    ContextRegistrar,
    FileSystemProxy { registered: bool },
    Time,
    ParentalControlFactory,
    ParentalControl { initialized: bool },
    TimeZone,
}

#[derive(Clone, Copy)]
enum Protocol {
    Cmif { version: u32, token: u32 },
    Tipc,
}

#[derive(Clone, Copy)]
enum Target {
    Root,
    Control,
    Object(u32),
    CloseObject(u32),
    CloseSession,
}

struct Request<'a> {
    protocol: Protocol,
    target: Target,
    id: u32,
    send_pid: bool,
    copied_process: bool,
    send_buffers: u32,
    device: Option<graphics::Device>,
    receive: Option<OutputBuffer>,
    payload: &'a [u8],
}

#[derive(Clone, Copy)]
enum ReplyHandle {
    Copy(u32),
    Move(u32),
}

impl ReplyHandle {
    fn raw(self) -> u32 {
        match self {
            Self::Copy(handle) | Self::Move(handle) => handle,
        }
    }
}

#[derive(Default)]
struct Reply {
    result: u64,
    handle: Option<ReplyHandle>,
    object: Option<u32>,
    word: Option<u32>,
    trailing_zero_words: u32,
    output: Option<Transfer>,
    double_word: Option<u64>,
}

impl Reply {
    fn encode(self, request: &Request<'_>) -> [u8; IPC_BUFFER_SIZE] {
        self.encode_for(request.protocol, request.target)
    }

    fn encode_for(self, protocol: Protocol, target: Target) -> [u8; IPC_BUFFER_SIZE] {
        let mut words = [0; IPC_BUFFER_SIZE / 4];
        if let Some(handle) = self.handle {
            words[1] = 1 << 31;
            words[2] = match handle {
                ReplyHandle::Copy(_) => 1 << 1,
                ReplyHandle::Move(_) => 1 << 5,
            };
            words[3] = handle.raw();
        }
        if !matches!(target, Target::CloseSession | Target::CloseObject(_)) {
            match protocol {
                Protocol::Cmif { version, token } => {
                    let mut at = 4;
                    if matches!(target, Target::Object(_)) {
                        words[at] = u32::from(self.object.is_some());
                        at += 4;
                        words[1] |= 4;
                    }
                    words[1] |= 8;
                    words[at..at + 4].copy_from_slice(&[
                        CMIF_OUT_MAGIC,
                        version,
                        self.result as u32,
                        token,
                    ]);
                    if let Some(size) = self.double_word {
                        words[1] += 2;
                        words[at + 4] = size as u32;
                        words[at + 5] = (size >> 32) as u32;
                    } else if let Some(word) = self.word.or(self.object) {
                        words[1] += 1 + self.trailing_zero_words;
                        words[at + 4] = word;
                    }
                }
                Protocol::Tipc => {
                    words[1] |= 1;
                    let at = if self.handle.is_some() { 4 } else { 2 };
                    words[at] = self.result as u32;
                    if let Some(value) = self.double_word {
                        words[1] += 2;
                        words[at + 1] = value as u32;
                        words[at + 2] = (value >> 32) as u32;
                    } else if let Some(word) = self.word {
                        words[1] += 1;
                        words[at + 1] = word;
                    }
                }
            }
        }
        let mut bytes = [0; IPC_BUFFER_SIZE];
        for (slot, word) in bytes.chunks_exact_mut(4).zip(words) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }
}

fn read_word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

#[derive(Clone, Copy)]
enum Transfer {
    Random(OutputBuffer),
    Read { buffer: OutputBuffer, offset: u64 },
}

#[derive(Clone, Copy)]
struct OutputBuffer {
    address: u64,
    size: u64,
    non_secure: bool,
}

impl OutputBuffer {
    fn parse(buffer: &[u8], at: usize) -> Option<Self> {
        let size = u64::from(read_word(buffer, at)?);
        let address = u64::from(read_word(buffer, at + 4)?);
        let high = u64::from(read_word(buffer, at + 8)?);
        if high & 0x00ff_ffe2 != 0 {
            return None;
        }
        Some(Self {
            non_secure: high & 1 != 0,
            address: address | ((high >> 28) << 32) | (((high >> 2) & 7) << 36),
            size: size | (((high >> 24) & 15) << 32),
        })
    }

    async fn fill(
        self,
        task: &TaskMutator<'_>,
        mut read: impl FnMut(u64, &mut [u8]) -> Result<(), u64>,
    ) -> Result<(), u64> {
        let mut bytes = [0; 4096];
        let mut offset = 0;
        while offset < self.size {
            let count = (self.size - offset).min(bytes.len() as u64) as usize;
            let chunk = &mut bytes[..count];
            read(offset, chunk)?;
            task.store_bytes(self.address + offset, chunk)
                .await
                .map_err(|_| INVALID_POINTER)?;
            offset += count as u64;
        }
        Ok(())
    }
}

fn parse_request(buffer: &[u8], domain: bool) -> Option<Request<'_>> {
    let [first, second] = HeaderData::from_bytes(buffer)?.header;
    if first & 0xfe0f_0000 != 0 || second & 0x3c00 != 0 {
        return None;
    }
    let tag = first & 0xffff;
    let send_buffers = (first >> 20) & 0xf;
    let mut raw = 8;
    let mut send_pid = false;
    let mut copied_process = false;
    if second >> 31 != 0 {
        let special = read_word(buffer, raw)?;
        if special & !3 != 0 {
            return None;
        }
        send_pid = special & 1 != 0;
        raw += 4 + usize::from(send_pid) * 8;
        if special & 2 != 0 {
            if read_word(buffer, raw)? != CURRENT_PROCESS {
                return None;
            }
            copied_process = true;
            raw += 4;
        }
    }
    raw += send_buffers as usize * 12;
    let receive = if first & (1 << 24) != 0 {
        if !matches!(tag, 4 | 6) || send_buffers != 0 {
            return None;
        }
        let output = OutputBuffer::parse(buffer, raw)?;
        raw += 12;
        Some(output)
    } else {
        None
    };
    let limit = raw + ((second & 0x3ff) as usize) * 4;
    let buffer = buffer.get(..limit)?;
    let mut request = Request {
        protocol: Protocol::Tipc,
        target: Target::Root,
        id: 0,
        send_pid,
        copied_process,
        send_buffers,
        device: None,
        receive,
        payload: &[],
    };
    match tag {
        2 | 15 if send_buffers == 0 => request.target = Target::CloseSession,
        4..=7 => {
            let mut start = raw.next_multiple_of(16);
            let mut end = limit;
            if matches!(tag, 5 | 7) {
                request.target = Target::Control;
            } else if domain {
                let format = read_word(buffer, start)?;
                let object = read_word(buffer, start + 4)?;
                match format & 0xffff {
                    1 => request.target = Target::Object(object),
                    2 => {
                        request.target = Target::CloseObject(object);
                        return Some(request);
                    }
                    _ => return None,
                }
                start += 16;
                end = start + (format >> 16) as usize;
            }
            if read_word(buffer, start)? != CMIF_IN_MAGIC {
                return None;
            }
            request.protocol = Protocol::Cmif {
                version: read_word(buffer, start + 4)?,
                token: read_word(buffer, start + 12)?,
            };
            request.id = read_word(buffer, start + 8)?;
            request.payload = buffer.get(start + 16..end)?;
        }
        16.. if !domain => {
            request.id = tag - 16;
            request.payload = buffer.get(raw..)?;
        }
        _ => return None,
    }
    Some(request)
}

impl SessionTable {
    fn allocate_handle(&mut self) -> Option<u32> {
        if self.clients.len() + self.events.len() + self.time_handles.len() + self.external_handles
            >= MAX_HANDLES
        {
            return None;
        }
        let handle = self.next;
        self.next = handle.checked_add(1).filter(|next| *next < 0x4000_0000)?;
        Some(handle)
    }

    fn open(&mut self, root: Service) -> Option<u32> {
        let handle = self.create_session(root)?;
        self.clients.insert(handle, Some(handle));
        Some(handle)
    }

    fn create_session(&mut self, root: Service) -> Option<u32> {
        let handle = self.allocate_handle()?;
        self.sessions.insert(
            handle,
            Session {
                root,
                domain: None,
                clients: 1,
                slots: Vec::new(),
                worker: None,
                devices: HashSet::new(),
                display_refs: 0,
                monitors: [None; 8],
            },
        );
        Some(handle)
    }

    fn duplicate_client(&mut self, id: u32) -> Option<u32> {
        let copy = self.allocate_handle()?;
        self.sessions.get_mut(&id)?.clients += 1;
        self.clients.insert(copy, Some(id));
        Some(copy)
    }

    fn disconnect(&mut self, client: u32) {
        if let Some(id) = self.clients.get_mut(&client).and_then(Option::take) {
            self.release_session(id);
        }
    }

    fn release_session(&mut self, id: u32) {
        let session = self.sessions.get_mut(&id).unwrap();
        session.clients -= 1;
        if session.clients == 0
            && self.graphics_session != Some(id)
            && let Some(worker) = self.sessions.remove(&id).and_then(|session| session.worker)
        {
            self.release_session(worker);
        }
    }

    fn close_session(&mut self, client: u32) -> bool {
        self.disconnect(client);
        self.clients.remove(&client).is_some()
    }

    fn copy_event(&mut self, event: Arc<Signal>) -> Reply {
        let Some(handle) = self.allocate_handle() else {
            return Reply {
                result: OUT_OF_HANDLES,
                ..Reply::default()
            };
        };
        self.events.insert(handle, event);
        Reply {
            handle: Some(ReplyHandle::Copy(handle)),
            ..Reply::default()
        }
    }

    fn new_object(&mut self, handle: u32, target: Target, service: Service) -> Reply {
        if matches!(target, Target::Object(_)) {
            let domain = self
                .sessions
                .get_mut(&handle)
                .unwrap()
                .domain
                .as_mut()
                .unwrap();
            if domain.objects.len() < MAX_DOMAIN_OBJECTS
                && let Some(next) = domain.next.checked_add(1)
            {
                let object = domain.next;
                domain.next = next;
                domain.objects.insert(object, service);
                return Reply {
                    object: Some(object),
                    ..Reply::default()
                };
            }
        } else if let Some(handle) = self.open(service) {
            return Reply {
                handle: Some(ReplyHandle::Move(handle)),
                ..Reply::default()
            };
        }
        Reply {
            result: OUT_OF_HANDLES,
            ..Reply::default()
        }
    }

    fn dispatch(&mut self, client: u32, request: &Request<'_>) -> Result<Reply, u64> {
        let handle = self
            .clients
            .get(&client)
            .ok_or(INVALID_HANDLE)?
            .ok_or(SESSION_CLOSED)?;
        if matches!(request.target, Target::Control) && matches!(request.id, 2 | 4) {
            let Some(copy) = self.duplicate_client(handle) else {
                return Ok(Reply {
                    result: OUT_OF_HANDLES,
                    ..Reply::default()
                });
            };
            return Ok(Reply {
                handle: Some(ReplyHandle::Move(copy)),
                ..Reply::default()
            });
        }
        let session = self.sessions.get_mut(&handle).ok_or(INVALID_HANDLE)?;
        let service = match request.target {
            Target::Control if request.id == 0 && session.domain.is_none() => {
                session.domain = Some(Domain {
                    next: ROOT_OBJECT + 1,
                    objects: HashMap::from([(ROOT_OBJECT, session.root)]),
                });
                return Ok(Reply {
                    word: Some(ROOT_OBJECT),
                    ..Reply::default()
                });
            }
            Target::Control if request.id == 3 => {
                return Ok(Reply {
                    word: Some(0),
                    ..Reply::default()
                });
            }
            Target::Control => {
                log::debug!(
                    "unsupported CMIF control {} on {:?}",
                    request.id,
                    session.root
                );
                return Ok(Reply {
                    result: NOT_IMPLEMENTED,
                    ..Reply::default()
                });
            }
            Target::CloseSession => {
                self.disconnect(client);
                return Ok(Reply::default());
            }
            Target::CloseObject(id) => {
                session
                    .domain
                    .as_mut()
                    .ok_or(INVALID_HANDLE)?
                    .objects
                    .remove(&id)
                    .ok_or(INVALID_HANDLE)?;
                return Ok(Reply::default());
            }
            Target::Root => &mut session.root,
            Target::Object(id) => session
                .domain
                .as_mut()
                .and_then(|domain| domain.objects.get_mut(&id))
                .ok_or(INVALID_HANDLE)?,
        };
        let mut reply = Reply::default();
        log::debug!("Horizon {service:?}:{}", request.id);
        if request.receive.is_some()
            && !matches!(
                (*service, request.id),
                (Service::Random | Service::DataStorage, 0)
            )
        {
            return Err(INVALID_COMBINATION);
        }
        match (*service, request.id) {
            (Service::Random, 0) => {
                let buffer = request
                    .receive
                    .filter(|b| !b.non_secure)
                    .ok_or(INVALID_COMBINATION)?;
                reply.output = Some(Transfer::Random(buffer));
            }
            (Service::Manager { .. }, 0) if request.send_pid && request.send_buffers == 0 => {
                *service = Service::Manager { registered: true };
            }
            (Service::Manager { registered: false }, 0 | 1) => reply.result = SM_INVALID_CLIENT,
            (Service::Manager { registered: true }, 1) if request.send_buffers == 0 => {
                let name = request.payload.get(..8).ok_or(INVALID_COMBINATION)?;
                let service = match name {
                    b"lm\0\0\0\0\0\0" => Some(Service::LogService),
                    b"appletOE" => Some(Service::AppletService),
                    b"aoc:u\0\0\0" => Some(Service::AddOnContent),
                    b"ectx:aw\0" => Some(Service::ErrorContext),
                    b"csrng\0\0\0" => Some(Service::Random),
                    b"fsp-srv\0" => Some(Service::FileSystemProxy { registered: false }),
                    b"time:u\0\0" => Some(Service::Time),
                    b"pctl\0\0\0\0" => Some(Service::ParentalControlFactory),
                    _ => None,
                };
                if let Some(service) = service {
                    return Ok(self.new_object(handle, request.target, service));
                }
                let name = String::from_utf8_lossy(name);
                log::debug!(
                    "unavailable guest service {:?}",
                    name.trim_end_matches('\0')
                );
                reply.result = SM_NOT_REGISTERED;
            }
            (Service::ErrorContext, 0) => {
                return Ok(self.new_object(handle, request.target, Service::ContextRegistrar));
            }
            (Service::FileSystemProxy { registered: false }, 1 | 210) if request.send_pid => {
                *service = Service::FileSystemProxy { registered: true };
            }
            (Service::FileSystemProxy { registered: true }, 200) => {
                if self.romfs_size.is_none() {
                    log::debug!("No RomFS attached to this process");
                    reply.result = (1 << 9) | 2;
                } else {
                    return Ok(self.new_object(handle, request.target, Service::DataStorage));
                }
            }
            (Service::DataStorage, 4) => {
                reply.double_word = Some(self.romfs_size.ok_or(INVALID_STATE)?)
            }
            (Service::DataStorage, 0) => {
                let mut buffer = request.receive.ok_or(INVALID_COMBINATION)?;
                let payload = request.payload.get(..16).ok_or(INVALID_COMBINATION)?;
                let offset = u64::from_le_bytes(payload[..8].try_into().unwrap());
                let size = u64::from_le_bytes(payload[8..].try_into().unwrap());
                let limit = self.romfs_size.ok_or(INVALID_STATE)?;
                if offset > limit {
                    reply.result = (6061 << 9) | 2;
                } else if size > buffer.size || size > limit - offset {
                    reply.result = (6062 << 9) | 2;
                } else {
                    buffer.size = size;
                    reply.output = Some(Transfer::Read { buffer, offset });
                }
            }
            // File access logging is disabled.
            (Service::FileSystemProxy { registered: true }, 1005) => reply.word = Some(0),
            (Service::ParentalControlFactory, 0 | 1) if request.send_pid => {
                return Ok(self.new_object(
                    handle,
                    request.target,
                    Service::ParentalControl {
                        initialized: request.id == 0,
                    },
                ));
            }
            (Service::ParentalControl { initialized: false }, 1) => {
                *service = Service::ParentalControl { initialized: true };
            }

            (Service::Time, 20) => {
                if let Some(handle) = self.allocate_handle() {
                    self.time_handles.insert(handle);
                    reply.handle = Some(ReplyHandle::Copy(handle));
                } else {
                    reply.result = OUT_OF_HANDLES;
                }
            }
            (Service::Time, 3) => {
                return Ok(self.new_object(handle, request.target, Service::TimeZone));
            }
            (Service::LogService, 0)
                if request.send_buffers == 0
                    && (request.payload.len() >= 8 || request.send_pid) =>
            {
                return Ok(self.new_object(handle, request.target, Service::Logger));
            }
            // Retail firmware acknowledges log messages without a host output sink.
            (Service::Logger, 0) if request.send_buffers == 1 => (),
            (Service::Logger, 1) if request.send_buffers == 0 && request.payload.len() >= 4 => (),
            (Service::AppletService, 0 | 10) if request.send_pid && request.copied_process => {
                return Ok(self.new_object(handle, request.target, Service::ApplicationProxy));
            }
            (Service::ApplicationProxy, 0) => {
                return Ok(self.new_object(handle, request.target, Service::CommonState));
            }
            (Service::ApplicationProxy, 1) => {
                return Ok(self.new_object(handle, request.target, Service::SelfController));
            }
            (Service::ApplicationProxy, 2) => {
                return Ok(self.new_object(handle, request.target, Service::WindowController));
            }
            (Service::ApplicationProxy, 3) => {
                return Ok(self.new_object(handle, request.target, Service::AudioController));
            }
            (Service::ApplicationProxy, 4) => {
                return Ok(self.new_object(handle, request.target, Service::DisplayController));
            }
            (Service::AudioController, 0) => {
                let main =
                    f32::from_bits(read_word(request.payload, 0).ok_or(INVALID_COMBINATION)?);
                let library =
                    f32::from_bits(read_word(request.payload, 4).ok_or(INVALID_COMBINATION)?);
                if !main.is_finite() || !library.is_finite() {
                    return Err(INVALID_COMBINATION);
                }
                self.master_volume = [main.clamp(0.0, 1.0), library.clamp(0.0, 1.0)];
            }
            (Service::AudioController, 1 | 2) => {
                reply.word = Some(self.master_volume[(request.id - 1) as usize].to_bits());
            }
            (Service::WindowController, 1 | 2) => {
                // The bootstrap process is the only applet and has no caller.
                reply.word = Some(if request.id == 1 {
                    graphics::APPLET_ID
                } else {
                    0
                });
                reply.trailing_zero_words = 1;
            }
            (Service::WindowController, 10 | 11) => {
                let foreground = request.id == 10;
                if self.foreground != foreground {
                    self.foreground = foreground;
                    self.focus_changed = true;
                    if self.focus_notifications {
                        self.applet_message.set();
                    }
                }
            }
            (Service::SelfController, 16 | 2400) => {
                let enabled = *request.payload.first().ok_or(INVALID_COMBINATION)? != 0;
                if request.id == 16 {
                    self.suspend_out_of_focus = enabled;
                } else {
                    self.rtc_screen_sharing_audio = enabled;
                }
            }
            (Service::SelfController, 13) => {
                let [notify, _, _, ..] = request.payload else {
                    return Err(INVALID_COMBINATION);
                };
                self.focus_notifications = *notify != 0;
                if self.focus_notifications && self.focus_changed {
                    self.applet_message.set();
                } else {
                    self.applet_message.clear();
                }
            }
            (Service::SelfController, 90) => {
                // This runner never suspends the applet.
                reply.word = Some(0);
                reply.trailing_zero_words = 1;
            }
            (Service::SelfController, 91) => {
                return Ok(self.copy_event(self.suspended_tick.clone()));
            }
            (Service::SelfController, 2000) => {
                // The applet retains its TIPC session and hands clients copies.
                let client = match self.graphics_session {
                    Some(id) => self.duplicate_client(id),
                    None => {
                        self.graphics_session = self.open(Service::GraphicsSupervisor);
                        self.graphics_session
                    }
                };
                match client {
                    Some(client) => reply.handle = Some(ReplyHandle::Copy(client)),
                    None => reply.result = OUT_OF_HANDLES,
                }
            }
            (Service::NvDrv { .. }, 0) if matches!(request.protocol, Protocol::Cmif { .. }) => {
                let Some(graphics::Device::GpuControl) = request.device else {
                    return Err(NOT_IMPLEMENTED);
                };
                let fd = (1..=64)
                    .find(|fd| !session.devices.contains(fd))
                    .ok_or(OUT_OF_HANDLES)?;
                session.devices.insert(fd);
                reply.double_word = Some(u64::from(fd));
            }
            (Service::NvDrv { .. }, 2) if matches!(request.protocol, Protocol::Cmif { .. }) => {
                let fd = read_word(request.payload, 0).ok_or(INVALID_COMBINATION)?;
                if !session.devices.remove(&fd) {
                    return Err(INVALID_HANDLE);
                }
                reply.word = Some(0);
            }
            (Service::NvDrv { firmware_margin }, 13)
                if matches!(request.protocol, Protocol::Cmif { .. }) =>
            {
                if request.copied_process || request.send_pid || request.send_buffers != 0 {
                    return Err(INVALID_COMBINATION);
                }
                let enabled = match request.payload.first() {
                    Some(0) => false,
                    Some(1) => true,
                    _ => return Err(INVALID_COMBINATION),
                };
                if firmware_margin != enabled {
                    *service = Service::NvDrv {
                        firmware_margin: enabled,
                    };
                }
            }
            (Service::Syncpoint | Service::GpuControl | Service::Display, _)
                if matches!(request.protocol, Protocol::Tipc) =>
            {
                return self.control(handle, request);
            }
            (Service::GraphicsSupervisor, _) if matches!(request.protocol, Protocol::Tipc) => {
                return self.supervisor(handle, request);
            }
            (Service::ApplicationProxy, 11) => {
                return Ok(self.new_object(handle, request.target, Service::LibraryAppletCreator));
            }
            (Service::ApplicationProxy, 20) => {
                return Ok(self.new_object(handle, request.target, Service::ApplicationFunctions));
            }
            (Service::ApplicationProxy, 40) => {
                return Ok(self.new_object(handle, request.target, Service::PerformanceFunctions));
            }
            (Service::ApplicationProxy, 60) => {
                return Ok(self.new_object(handle, request.target, Service::GraphicsScale));
            }
            (Service::ApplicationProxy, 1000) => {
                return Ok(self.new_object(handle, request.target, Service::DebugFunctions));
            }
            (Service::GraphicsScale, 10) => {
                reply.word = Some(10);
                reply.trailing_zero_words = 2;
            }
            (Service::ApplicationFunctions, 21) => {
                // Default system language until a user profile is available.
                reply.double_word = Some(u64::from_le_bytes(*b"en-US\0\0\0"));
            }
            (Service::ApplicationFunctions, 22) => {
                let result = read_word(request.payload, 0).ok_or(INVALID_COMBINATION)?;
                log::debug!("guest termination result {result:#x}");
            }
            (Service::ApplicationFunctions, 40) => {
                reply.word = Some(u32::from(!std::mem::replace(&mut self.running, true)));
            }
            (Service::ApplicationFunctions, 130) => {
                return Ok(self.copy_event(self.gpu_error.clone()));
            }
            // The headless runner starts with capture, recording and sharing disabled.
            (Service::ApplicationFunctions, 320 | 321) => reply.word = Some(0),
            (Service::CommonState, 0) => return Ok(self.copy_event(self.applet_message.clone())),
            (Service::CommonState, 1) => {
                if self.focus_notifications && std::mem::take(&mut self.focus_changed) {
                    reply.word = Some(15); // FocusStateChanged
                } else {
                    reply.result = (3 << 9) | 128;
                }
                self.applet_message.clear();
            }
            (Service::CommonState, 5 | 6 | 8) => reply.word = Some(0),
            (Service::CommonState, 9) => reply.word = Some(if self.foreground { 1 } else { 2 }),
            (Service::CommonState, 66) => {
                // A performance hint. The JIT runs uncapped and the system counter is fixed.
                let mode = read_word(request.payload, 0).ok_or(INVALID_COMBINATION)?;
                if mode > 2 {
                    return Err(INVALID_COMBINATION);
                }
                log::debug!("CPU boost mode {} -> {mode}", self.cpu_boost);
                self.cpu_boost = mode;
            }
            (Service::CommonState, 900) => self.exit_to_library_applet = true,
            (Service::AddOnContent, 2) if request.send_pid => reply.word = Some(0),
            _ => {
                log::debug!("unimplemented Horizon request {service:?}:{}", request.id);
                reply.result = NOT_IMPLEMENTED;
            }
        }
        Ok(reply)
    }
}

impl super::Process {
    pub(in crate::cpu) fn attach_romfs(&mut self, file: File) -> io::Result<()> {
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() < 0x50 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a RomFS image",
            ));
        }
        self.ipc.state.get_mut().unwrap().romfs_size = Some(metadata.len());
        self.ipc.romfs = Some(Mutex::new(file));
        Ok(())
    }
}

impl Sessions {
    async fn transfer(&self, task: &TaskMutator<'_>, output: Transfer) -> Result<(), u64> {
        match output {
            Transfer::Random(buffer) => {
                buffer
                    .fill(task, |_, data| {
                        getrandom::fill(data).map_err(|_| INVALID_STATE)
                    })
                    .await
            }
            Transfer::Read { buffer, offset } => {
                let file = self.romfs.as_ref().ok_or(INVALID_STATE)?;
                buffer
                    .fill(task, |at, data| {
                        let mut file = file.lock().unwrap();
                        file.seek(SeekFrom::Start(offset + at))
                            .map_err(|_| INVALID_STATE)?;
                        file.read_exact(data).map_err(|_| INVALID_STATE)
                    })
                    .await
            }
        }
    }

    pub(super) fn cache_events(&self, complete: Arc<Signal>) -> Result<[u32; 2], u64> {
        let mut table = self.state.lock().unwrap();
        let request = table.allocate_handle().ok_or(OUT_OF_HANDLES)?;
        table.external_handles += 1;
        let Some(done) = table.allocate_handle() else {
            table.external_handles -= 1;
            return Err(OUT_OF_HANDLES);
        };
        table.events.insert(done, complete);
        Ok([request, done])
    }

    pub(super) fn allocate_external_handle(&self) -> Option<u32> {
        let mut table = self.state.lock().unwrap();
        let handle = table.allocate_handle()?;
        table.external_handles += 1;
        Some(handle)
    }

    pub(super) fn release_external_handle(&self) {
        let mut table = self.state.lock().unwrap();
        table.external_handles = table.external_handles.saturating_sub(1);
    }

    pub(super) async fn connect(
        &self,
        task: &mut TaskMutator<'_>,
        address: u64,
    ) -> Result<u32, u64> {
        let mut name = [0; 4];
        if address.checked_add(3).is_none() || task.load_bytes(address, &mut name).await.is_err() {
            return Err(INVALID_POINTER);
        }
        if &name != b"sm:\0" {
            return Err(NOT_FOUND);
        }
        self.state
            .lock()
            .unwrap()
            .open(Service::Manager { registered: false })
            .ok_or(OUT_OF_HANDLES)
    }

    pub(super) fn close(&self, handle: u32) -> u64 {
        let mut table = self.state.lock().unwrap();
        if table.close_session(handle)
            || table.events.remove(&handle).is_some()
            || table.time_handles.remove(&handle)
        {
            0
        } else {
            INVALID_HANDLE
        }
    }

    pub(super) fn is_time_handle(&self, handle: u32) -> bool {
        self.state.lock().unwrap().time_handles.contains(&handle)
    }

    pub(super) fn event(&self, handle: u32) -> Option<Arc<Signal>> {
        self.state.lock().unwrap().events.get(&handle).cloned()
    }

    pub(super) fn clear_event(&self, handle: u32, require_signal: bool) -> u64 {
        let Some(event) = self.event(handle) else {
            return INVALID_HANDLE;
        };
        let was_signaled = event.clear();
        if require_signal && !was_signaled {
            INVALID_STATE
        } else {
            0
        }
    }

    fn discard_session(&self, handle: u32) {
        self.state.lock().unwrap().close_session(handle);
    }

    pub(super) async fn request(
        &self,
        process: &super::Process,
        task: &mut TaskMutator<'_>,
        handle: u32,
    ) -> u64 {
        let tls = task.with_state(|state| state.tpidrro_el0);
        let mut buffer = [0; IPC_BUFFER_SIZE];
        if task.load_bytes(tls, &mut buffer).await.is_err() {
            self.discard_session(handle);
            return INVALID_POINTER;
        }
        if read_word(&buffer, 0) == Some(graphics::IOCTL3_HEADER) {
            return match self.ioctl3(task, handle, &buffer).await {
                Ok(bytes) => task
                    .store_bytes(tls, &bytes)
                    .await
                    .map_or(INVALID_POINTER, |_| 0),
                Err(error) => error,
            };
        }
        let open_device = matches!(read_word(&buffer, 0), Some(0x100004 | 0x100006))
            && read_word(&buffer, 4).is_some_and(|w| w >> 31 == 0)
            && read_word(&buffer, 32) == Some(CMIF_IN_MAGIC)
            && read_word(&buffer, 40) == Some(0)
            && {
                let table = self.state.lock().unwrap();
                table
                    .clients
                    .get(&handle)
                    .copied()
                    .flatten()
                    .and_then(|id| table.sessions.get(&id))
                    .is_some_and(|session| {
                        matches!(session.root, Service::NvDrv { .. }) && session.domain.is_none()
                    })
            };
        let device = if open_device {
            graphics::Device::read(task, &buffer).await
        } else {
            None
        };
        if read_word(&buffer, 0) == Some(16 + 204) {
            let ready = {
                let table = self.state.lock().unwrap();
                table.graphics.syncpoints
                    && table.graphics_session.is_some()
                    && table.clients.get(&handle) == Some(&table.graphics_session)
            };
            if !ready {
                return INVALID_STATE;
            }
            log::debug!("Horizon GraphicsSupervisor:204");
            if read_word(&buffer, 4) != Some(0x8000_0006)
                || read_word(&buffer, 8) != Some(4)
                || [1, 0x1ff, 0x1000, 0, 0x2000, 0]
                    .into_iter()
                    .enumerate()
                    .any(|(i, v)| read_word(&buffer, 20 + i * 4) != Some(v))
            {
                return INVALID_COMBINATION;
            }
            return process
                .bind_cache(
                    task,
                    tls,
                    [
                        read_word(&buffer, 12).unwrap(),
                        read_word(&buffer, 16).unwrap(),
                    ],
                )
                .await
                .err()
                .unwrap_or(0);
        }
        let result = {
            let mut table = self.state.lock().unwrap();
            match table.clients.get(&handle) {
                Some(None) => Err(SESSION_CLOSED),
                Some(Some(id)) => match parse_request(&buffer, table.sessions[id].domain.is_some())
                {
                    Some(mut request) => {
                        request.device = device;
                        table
                            .dispatch(handle, &request)
                            .map(|reply| (reply.handle, reply.output, reply.encode(&request)))
                    }
                    None => {
                        log::debug!("unsupported HIPC message on handle {handle:#x}");
                        Err(INVALID_COMBINATION)
                    }
                },
                None => Err(INVALID_HANDLE),
            }
        };
        match result {
            Ok((reply_handle, output, reply)) => {
                if let Some(output) = output
                    && let Err(error) = self.transfer(task, output).await
                {
                    return error;
                }
                if task.store_bytes(tls, &reply).await.is_ok() {
                    return 0;
                }
                if let Some(reply_handle) = reply_handle {
                    self.close(reply_handle.raw());
                }
                self.discard_session(handle);
                INVALID_POINTER
            }
            Err(result) => {
                self.discard_session(handle);
                result
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message<const N: usize>(words: [u32; N]) -> Vec<u8> {
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    fn graphics_bootstrap_requires_a_local_process_and_ordered_commands() {
        let mut table = SessionTable::default();
        let client = table.open(Service::GraphicsSupervisor).unwrap();
        let mut send = |bytes: Vec<u8>| {
            let request = parse_request(&bytes, false).unwrap();
            let reply = table.dispatch(client, &request).unwrap();
            (reply.result, reply.encode(&request))
        };
        let bind = message([27, 0x8000_0000, 2, CURRENT_PROCESS]);
        let complete = message([117, 0]);
        let mode = message([142, 0]);
        assert_eq!(send(bind.clone()).0, INVALID_STATE);
        assert_eq!(send(mode.clone()).0, INVALID_STATE);
        let mut init = [0; 16];
        init[..8].copy_from_slice(&[20, 0x8000_000c, 2, CURRENT_PROCESS, 2, 0, 5, 0x8000_0000]);
        assert_eq!(send(message(init)).0, kernel_error(14));
        init[4] = 1;
        init[15] = 1;
        assert_eq!(send(message(init)).0, NOT_IMPLEMENTED);
        init[15] = 0;
        assert_eq!(send(message(init)).0, 0);
        assert_eq!(send(complete.clone()).0, INVALID_STATE);
        assert_eq!(send(bind).0, 0);
        assert_eq!(send(complete).0, 0);
        let (result, response) = send(mode);
        assert_eq!(result, 0);
        assert_eq!(response[..16], message([0, 2, 0, 0]));
        assert_eq!(send(message([0xffff, 0])).0, NOT_IMPLEMENTED);
    }

    #[test]
    fn gpu_worker_signal_and_session_follow_the_control_handle() {
        let mut table = SessionTable::default();
        let control = table.open(Service::GpuControl).unwrap();
        let send = |table: &mut SessionTable, packet: Vec<u8>| {
            table.dispatch(control, &parse_request(&packet, false).unwrap())
        };
        let range = send(&mut table, message([27, 0])).unwrap();
        assert_eq!(range.double_word, Some(63 << 32));
        assert!(matches!(
            send(&mut table, message([28, 1, 64])),
            Err(INVALID_COMBINATION)
        ));
        assert!(matches!(
            send(&mut table, message([38, 0])),
            Err(INVALID_STATE)
        ));
        let event = send(&mut table, message([28, 1, 3]))
            .unwrap()
            .handle
            .unwrap()
            .raw();
        assert!(!table.events[&event].clear());
        send(&mut table, message([37, 1, 3])).unwrap();
        assert!(table.events[&event].clear());
        let client = send(&mut table, message([38, 0]))
            .unwrap()
            .handle
            .unwrap()
            .raw();
        let worker = table.clients[&client].unwrap();
        assert!(!table.clients.contains_key(&worker));
        assert!(table.close_session(control));
        assert_eq!(table.sessions[&worker].clients, 1);
        assert!(table.close_session(client));
        assert!(table.sessions.is_empty());
    }

    #[test]
    fn display_monitor_signals_only_its_registered_group() {
        let mut table = SessionTable::default();
        let display = table.open(Service::Display).unwrap();
        let mut send =
            |packet: Vec<u8>| table.dispatch(display, &parse_request(&packet, false).unwrap());
        send(message([117, 3, 0x61666564, 0x00746c75, 1])).unwrap();
        let a = send(message([47, 1, 0])).unwrap().handle.unwrap().raw();
        let b = send(message([47, 1, 1])).unwrap().handle.unwrap().raw();
        send(message([279, 3, 0x61666564, 0x00746c75, 1])).unwrap();
        assert!(!table.events[&a].clear());
        assert!(table.events[&b].clear());
    }

    #[test]
    fn graphics_session_preserves_state_across_client_handles() {
        let mut table = SessionTable::default();
        let controller = table.open(Service::SelfController).unwrap();
        let open = message([4, 8, 0, 0, CMIF_IN_MAGIC, 0, 2000, 0, 0, 0]);
        let request = parse_request(&open, false).unwrap();
        let mut session = None;
        for expected in [0, INVALID_STATE] {
            let Some(ReplyHandle::Copy(client)) =
                table.dispatch(controller, &request).unwrap().handle
            else {
                panic!("expected a copied graphics session")
            };
            let id = table.clients[&client].unwrap();
            assert_eq!(*session.get_or_insert(id), id);
            let init = message([
                20,
                0x8000_000c,
                2,
                CURRENT_PROCESS,
                1,
                0,
                5,
                0x8000_0000,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
            ]);
            let command = parse_request(&init, false).unwrap();
            assert_eq!(table.dispatch(client, &command).unwrap().result, expected);
            let short = message([20, 0x8000_0000, 2, CURRENT_PROCESS]);
            assert!(matches!(
                table.dispatch(client, &parse_request(&short, false).unwrap()),
                Err(INVALID_COMBINATION)
            ));
            assert!(table.close_session(client));
        }
    }

    #[test]
    fn storage_read_checks_the_image_and_receive_buffer_bounds() {
        let mut table = SessionTable::default();
        table.romfs_size = Some(1024);
        let storage = table.open(Service::DataStorage).unwrap();
        let mut read = |offset, size| {
            let bytes = message([
                0x0100_0006,
                12,
                16,
                0x1000,
                1,
                0,
                0,
                0,
                CMIF_IN_MAGIC,
                1,
                0,
                0,
                offset,
                0,
                size,
                0,
                0,
            ]);
            table
                .dispatch(storage, &parse_request(&bytes, false).unwrap())
                .unwrap()
        };
        assert!(matches!(
            read(1008, 16).output,
            Some(Transfer::Read { offset: 1008, .. })
        ));
        for reply in [read(1009, 16), read(0, 17), read(1025, 0)] {
            assert_ne!(reply.result, 0);
            assert!(reply.output.is_none());
        }
    }

    #[test]
    fn csrng_receives_a_writable_map_alias_buffer() {
        let bytes = message([
            0x0100_0006,
            8,
            4,
            0xffff_debc,
            0xf000_001c,
            0,
            0,
            0,
            CMIF_IN_MAGIC,
            1,
            0,
            0,
            0,
        ]);
        let request = parse_request(&bytes, false).unwrap();
        let mut table = SessionTable::default();
        let random = table.open(Service::Random).unwrap();
        let Some(Transfer::Random(output)) = table.dispatch(random, &request).unwrap().output
        else {
            panic!("missing random transfer")
        };
        assert_eq!(output.address, 0x7f_ffff_debc);
        assert_eq!(output.size, 4);
        assert!(parse_request(&bytes[..bytes.len() - 4], false).is_none());
        let missing = message([4, 8, 0, 0, CMIF_IN_MAGIC, 0, 0, 0, 0, 0]);
        let request = parse_request(&missing, false).unwrap();
        assert!(matches!(
            table.dispatch(random, &request),
            Err(INVALID_COMBINATION)
        ));
    }

    #[test]
    fn tipc_registration_reads_the_special_pid_header() {
        let bytes = message([16, 1 << 31, 1, 0, 0]);
        let request = parse_request(&bytes, false).unwrap();
        assert!(matches!(request.protocol, Protocol::Tipc));
        assert_eq!(request.id, 0);
        assert!(request.send_pid);
        assert!(request.payload.is_empty());
        assert!(parse_request(&bytes[..bytes.len() - 1], false).is_none());
    }

    #[test]
    fn cmif_controls_preserve_the_response_context() {
        let bytes = message([7, 8, 0, 0, CMIF_IN_MAGIC, 1, 3, 42, 0, 0]);
        let request = parse_request(&bytes, false).unwrap();
        assert!(matches!(request.target, Target::Control));
        let reply = Reply {
            word: Some(0),
            ..Reply::default()
        }
        .encode(&request);
        assert_eq!(
            &reply[..36],
            message([0, 9, 0, 0, CMIF_OUT_MAGIC, 1, 0, 42, 0])
        );
    }

    #[test]
    fn cloned_clients_share_domain_objects_but_close_independently() {
        let mut table = SessionTable::default();
        let original = table.open(Service::CommonState).unwrap();
        let convert = message([5, 8, 0, 0, CMIF_IN_MAGIC, 0, 0, 0, 0, 0]);
        table
            .dispatch(original, &parse_request(&convert, false).unwrap())
            .unwrap();
        let clone = message([5, 8, 0, 0, CMIF_IN_MAGIC, 0, 2, 0, 0, 0]);
        let reply = table
            .dispatch(original, &parse_request(&clone, true).unwrap())
            .unwrap();
        let Some(ReplyHandle::Move(copy)) = reply.handle else {
            panic!("missing session handle")
        };
        assert_ne!(original, copy);
        assert!(table.close_session(original));
        let query = message([
            4,
            12,
            0,
            0,
            (16 << 16) | 1,
            ROOT_OBJECT,
            0,
            0,
            CMIF_IN_MAGIC,
            0,
            9,
            0,
            0,
            0,
            0,
            0,
        ]);
        let reply = table
            .dispatch(copy, &parse_request(&query, true).unwrap())
            .unwrap();
        assert_eq!(reply.word, Some(1));
        assert!(table.close_session(copy));
        assert!(table.sessions.is_empty());
    }

    #[test]
    fn sm_can_register_and_open_a_service_after_converting_to_a_domain() {
        let mut table = SessionTable::default();
        let sm = table.open(Service::Manager { registered: false }).unwrap();
        let convert = message([5, 8, 0, 0, CMIF_IN_MAGIC, 0, 0, 0, 0, 0]);
        let request = parse_request(&convert, false).unwrap();
        let root = table.dispatch(sm, &request).unwrap().word.unwrap();

        #[rustfmt::skip]
        let lookup = message([
            4, 14, 0, 0,
            (24 << 16) | 1, root, 0, 0,
            CMIF_IN_MAGIC, 0, 1, 0,
            u32::from_le_bytes(*b"lm\0\0"), 0, 0, 0,
        ]);
        let lookup = parse_request(&lookup, true).unwrap();
        assert_eq!(
            table.dispatch(sm, &lookup).unwrap().result,
            SM_INVALID_CLIENT
        );

        #[rustfmt::skip]
        let register = message([
            4, (1 << 31) | 14, 1, 0, 0, 0, 0, 0,
            (24 << 16) | 1, root, 0, 0,
            CMIF_IN_MAGIC, 0, 0, 0, 0, 0, 0,
        ]);
        let request = parse_request(&register, true).unwrap();
        assert_eq!(table.dispatch(sm, &request).unwrap().result, 0);

        let reply = table.dispatch(sm, &lookup).unwrap();
        assert_eq!(reply.result, 0);
        let object = reply.object.unwrap();
        assert!(matches!(
            table.sessions[&sm].domain.as_ref().unwrap().objects[&object],
            Service::LogService
        ));
    }

    #[test]
    fn suspended_tick_event_is_copied_out_of_a_domain() {
        let sessions = Sessions::default();
        let (first, second) = {
            let mut table = sessions.state.lock().unwrap();
            let controller = table.open(Service::SelfController).unwrap();
            let convert = message([5, 8, 0, 0, CMIF_IN_MAGIC, 0, 0, 0, 0, 0]);
            let request = parse_request(&convert, false).unwrap();
            let root = table.dispatch(controller, &request).unwrap().word.unwrap();
            #[rustfmt::skip]
            let copy = message([
                4, 12, 0, 0,
                (16 << 16) | 1, root, 0, 0,
                CMIF_IN_MAGIC, 0, 91, 0,
                0, 0, 0, 0,
            ]);
            let request = parse_request(&copy, true).unwrap();
            let reply = table.dispatch(controller, &request).unwrap();
            let first = reply.handle.unwrap().raw();
            assert_eq!(
                &reply.encode(&request)[..48],
                message([
                    0,
                    (1 << 31) | 12,
                    1 << 1,
                    first,
                    0,
                    0,
                    0,
                    0,
                    CMIF_OUT_MAGIC,
                    0,
                    0,
                    0
                ])
            );
            let second = table
                .dispatch(controller, &request)
                .unwrap()
                .handle
                .unwrap()
                .raw();
            assert_ne!(first, second);
            (first, second)
        };

        assert_eq!(sessions.clear_event(first, true), INVALID_STATE);
        sessions.state.lock().unwrap().suspended_tick.set();
        assert_eq!(sessions.clear_event(second, true), 0);
        assert_eq!(sessions.clear_event(first, true), INVALID_STATE);
        assert_eq!(sessions.close(first), 0);
        assert_eq!(sessions.clear_event(first, false), INVALID_HANDLE);
        assert_eq!(sessions.clear_event(second, false), 0);
    }

    #[test]
    fn focus_change_wakes_the_applet_once_and_leaves_the_gpu_event_idle() {
        let mut table = SessionTable::default();
        let state = table.open(Service::CommonState).unwrap();
        let window = table.open(Service::WindowController).unwrap();
        let mut command = |handle, id| {
            let buffer = message([4, 8, 0, 0, CMIF_IN_MAGIC, 0, id, 0, 0, 0]);
            table
                .dispatch(handle, &parse_request(&buffer, false).unwrap())
                .unwrap()
        };
        let event = command(state, 0).handle.unwrap().raw();
        assert_eq!(command(state, 1).word, Some(15));
        assert_eq!(command(state, 9).word, Some(1));
        assert_eq!(command(state, 1).result, (3 << 9) | 128);
        assert_eq!(command(window, 10).result, 0);
        assert_eq!(command(state, 1).result, (3 << 9) | 128);
        assert_eq!(command(window, 11).result, 0);
        assert_eq!(command(state, 9).word, Some(2));
        assert!(table.events[&event].clear());
        assert!(!table.gpu_error.clear());
    }

    #[test]
    fn gpu_error_event_has_its_own_signal() {
        let sessions = Sessions::default();
        let handle = {
            let mut table = sessions.state.lock().unwrap();
            let session = table.open(Service::ApplicationFunctions).unwrap();
            let get_event = message([4, 8, 0, 0, CMIF_IN_MAGIC, 0, 130, 0, 0, 0]);
            let request = parse_request(&get_event, false).unwrap();
            let reply = table.dispatch(session, &request).unwrap();
            let Some(ReplyHandle::Copy(handle)) = reply.handle else {
                panic!("expected a copied event handle");
            };
            table.suspended_tick.set();
            handle
        };
        assert_eq!(sessions.clear_event(handle, true), INVALID_STATE);
        sessions.state.lock().unwrap().gpu_error.set();
        assert_eq!(sessions.clear_event(handle, true), 0);
        assert!(sessions.state.lock().unwrap().suspended_tick.clear());
    }

    #[test]
    fn sm_opens_lm_and_cmif_returns_a_domain_object() {
        let mut table = SessionTable::default();
        let sm = table.open(Service::Manager { registered: false }).unwrap();
        let register = message([16, 1 << 31, 1, 0, 0]);
        let request = parse_request(&register, false).unwrap();
        assert_eq!(table.dispatch(sm, &request).unwrap().result, 0);

        let lookup = message([17, 2, u32::from_le_bytes(*b"lm\0\0"), 0]);
        let request = parse_request(&lookup, false).unwrap();
        let reply = table.dispatch(sm, &request).unwrap();
        let lm = reply.handle.unwrap().raw();
        assert_eq!(
            &reply.encode(&request)[..20],
            message([0, (1 << 31) | 1, 1 << 5, lm, 0])
        );

        let convert = message([5, 8, 0, 0, CMIF_IN_MAGIC, 0, 0, 0, 0, 0]);
        let request = parse_request(&convert, false).unwrap();
        let root = table.dispatch(lm, &request).unwrap().word.unwrap();
        assert_eq!(root, ROOT_OBJECT);

        let open = message([
            4,
            14,
            0,
            0,
            (24 << 16) | 1,
            root,
            0,
            0,
            CMIF_IN_MAGIC,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ]);
        let request = parse_request(&open, true).unwrap();
        let reply = table.dispatch(lm, &request).unwrap();
        let logger = reply.object.unwrap();
        assert!(matches!(
            table.sessions[&lm].domain.as_ref().unwrap().objects[&logger],
            Service::Logger
        ));
        assert_eq!(
            &reply.encode(&request)[..52],
            message([0, 13, 0, 0, 1, 0, 0, 0, CMIF_OUT_MAGIC, 0, 0, 0, logger])
        );
    }
}
