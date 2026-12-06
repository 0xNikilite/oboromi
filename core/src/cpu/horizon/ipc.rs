use super::{
    CURRENT_PROCESS, INVALID_COMBINATION, INVALID_HANDLE, INVALID_POINTER, INVALID_STATE,
    NOT_IMPLEMENTED, OUT_OF_HANDLES, kernel_error,
};
use crate::nn::hipc::HeaderData;
use rapid_arm_emu::handler::TaskMutator;
use std::{collections::HashMap, sync::Mutex};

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
}

struct SessionTable {
    next: u32,
    external_handles: usize,
    sessions: HashMap<u32, Session>,
    events: HashMap<u32, ReadableEvent>,
    suspended_tick_signaled: bool,
    gpu_error_signaled: bool,
    running: bool,
    foreground: bool,
    master_volume: [f32; 2],
    exit_to_library_applet: bool,
}

impl Default for SessionTable {
    fn default() -> Self {
        Self {
            next: 0x8002,
            external_handles: 0,
            sessions: HashMap::new(),
            events: HashMap::new(),
            suspended_tick_signaled: false,
            gpu_error_signaled: false,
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
    closed: bool,
}

struct Domain {
    next: u32,
    objects: HashMap<u32, Service>,
}

#[derive(Clone, Copy)]
enum ReadableEvent {
    SuspendedTick,
    GpuError,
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
    LibraryAppletCreator,
    ApplicationFunctions,
    PerformanceFunctions,
    GraphicsScale,
    CommonState,
    AddOnContent,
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
}

impl Reply {
    fn encode(self, request: &Request<'_>) -> [u8; IPC_BUFFER_SIZE] {
        let mut words = [0; IPC_BUFFER_SIZE / 4];
        if let Some(handle) = self.handle {
            words[1] = 1 << 31;
            words[2] = match handle {
                ReplyHandle::Copy(_) => 1 << 1,
                ReplyHandle::Move(_) => 1 << 5,
            };
            words[3] = handle.raw();
        }
        if !matches!(
            request.target,
            Target::CloseSession | Target::CloseObject(_)
        ) {
            match request.protocol {
                Protocol::Cmif { version, token } => {
                    let mut at = 4;
                    if matches!(request.target, Target::Object(_)) {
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
                    if let Some(word) = self.word.or(self.object) {
                        words[1] += 1 + self.trailing_zero_words;
                        words[at + 4] = word;
                    }
                }
                Protocol::Tipc => {
                    words[1] |= 1;
                    words[if self.handle.is_some() { 4 } else { 2 }] = self.result as u32;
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

fn parse_request(buffer: &[u8], domain: bool) -> Option<Request<'_>> {
    let [first, second] = HeaderData::from_bytes(buffer)?.header;
    if first & 0xff0f_0000 != 0 || second & 0x3c00 != 0 {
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
    let limit = raw + ((second & 0x3ff) as usize) * 4;
    let buffer = buffer.get(..limit)?;
    let mut request = Request {
        protocol: Protocol::Tipc,
        target: Target::Root,
        id: 0,
        send_pid,
        copied_process,
        send_buffers,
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
        if self.sessions.len() + self.events.len() + self.external_handles >= MAX_HANDLES {
            return None;
        }
        let handle = self.next;
        self.next = handle.checked_add(1).filter(|next| *next < 0x4000_0000)?;
        Some(handle)
    }

    fn open(&mut self, root: Service) -> Option<u32> {
        let handle = self.allocate_handle()?;
        self.sessions.insert(
            handle,
            Session {
                root,
                domain: None,
                closed: false,
            },
        );
        Some(handle)
    }

    fn copy_event(&mut self, event: ReadableEvent) -> Reply {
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

    fn dispatch(&mut self, handle: u32, request: &Request<'_>) -> Result<Reply, u64> {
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
                return Ok(Reply {
                    result: NOT_IMPLEMENTED,
                    ..Reply::default()
                });
            }
            Target::CloseSession => {
                session.closed = true;
                session.domain = None;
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
        match (*service, request.id) {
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
                reply.word = Some(u32::from(request.id == 1));
                reply.trailing_zero_words = 1;
            }
            (Service::WindowController, 10 | 11) => self.foreground = request.id == 10,
            (Service::SelfController, 90) => {
                // This runner never suspends the applet.
                reply.word = Some(0);
                reply.trailing_zero_words = 1;
            }
            (Service::SelfController, 91) => {
                return Ok(self.copy_event(ReadableEvent::SuspendedTick));
            }
            (Service::SelfController, 2000) => {
                // The graphics supervisor receives TIPC on a separate session.
                return Ok(self.new_object(handle, Target::Root, Service::GraphicsSupervisor));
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
            (Service::ApplicationFunctions, 40) => {
                reply.word = Some(u32::from(!std::mem::replace(&mut self.running, true)));
            }
            (Service::ApplicationFunctions, 130) => {
                return Ok(self.copy_event(ReadableEvent::GpuError));
            }
            (Service::CommonState, 5 | 6 | 8) => reply.word = Some(0),
            (Service::CommonState, 9) => reply.word = Some(if self.foreground { 1 } else { 2 }),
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

impl Sessions {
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
        if table.sessions.remove(&handle).is_some() || table.events.remove(&handle).is_some() {
            0
        } else {
            INVALID_HANDLE
        }
    }

    pub(super) fn clear_event(&self, handle: u32, require_signal: bool) -> u64 {
        let mut table = self.state.lock().unwrap();
        let Some(event) = table.events.get(&handle).copied() else {
            return INVALID_HANDLE;
        };
        let signaled = match event {
            ReadableEvent::SuspendedTick => &mut table.suspended_tick_signaled,
            ReadableEvent::GpuError => &mut table.gpu_error_signaled,
        };
        let was_signaled = std::mem::take(signaled);
        if require_signal && !was_signaled {
            INVALID_STATE
        } else {
            0
        }
    }

    fn discard_session(&self, handle: u32) {
        self.state.lock().unwrap().sessions.remove(&handle);
    }

    pub(super) async fn request(&self, task: &mut TaskMutator<'_>, handle: u32) -> u64 {
        let tls = task.with_state(|state| state.tpidrro_el0);
        let mut buffer = [0; IPC_BUFFER_SIZE];
        if task.load_bytes(tls, &mut buffer).await.is_err() {
            self.discard_session(handle);
            return INVALID_POINTER;
        }
        let result = {
            let mut table = self.state.lock().unwrap();
            match table.sessions.get(&handle) {
                Some(session) if session.closed => Err(SESSION_CLOSED),
                Some(session) => match parse_request(&buffer, session.domain.is_some()) {
                    Some(request) => table
                        .dispatch(handle, &request)
                        .map(|reply| (reply.handle, reply.encode(&request))),
                    None => {
                        log::debug!("unsupported HIPC message on handle {handle:#x}");
                        Err(INVALID_COMBINATION)
                    }
                },
                None => Err(INVALID_HANDLE),
            }
        };
        match result {
            Ok((reply_handle, reply)) => {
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
        sessions.state.lock().unwrap().suspended_tick_signaled = true;
        assert_eq!(sessions.clear_event(second, true), 0);
        assert_eq!(sessions.clear_event(first, true), INVALID_STATE);
        assert_eq!(sessions.close(first), 0);
        assert_eq!(sessions.clear_event(first, false), INVALID_HANDLE);
        assert_eq!(sessions.clear_event(second, false), 0);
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
            table.suspended_tick_signaled = true;
            handle
        };
        assert_eq!(sessions.clear_event(handle, true), INVALID_STATE);
        sessions.state.lock().unwrap().gpu_error_signaled = true;
        assert_eq!(sessions.clear_event(handle, true), 0);
        assert!(sessions.state.lock().unwrap().suspended_tick_signaled);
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
