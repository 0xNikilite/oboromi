use super::{
    INVALID_COMBINATION, INVALID_STATE, NOT_IMPLEMENTED, OUT_OF_HANDLES, Reply, ReplyHandle,
    Request, Service, SessionTable, kernel_error, read_word,
};
use crate::gpu::ampere::profile::Profile;

const INVALID_ARGUMENT: u64 = kernel_error(14);
pub(super) const APPLET_ID: u32 = 1;

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Created,
    Initialized,
    ProcessBound,
    Ready,
}

#[derive(Default, PartialEq)]
enum Context {
    #[default]
    Closed,
    Initialized,
    Active,
}

#[derive(Default)]
pub(super) struct Supervisor {
    phase: Phase,
    profile: Option<Profile>,
    gpu: Context,
    frame: Context,
    image: Context,
    display: bool,
    pub(super) syncpoints: bool,
}

impl Supervisor {
    fn can_open_driver(&self) -> bool {
        self.phase == Phase::Ready && self.image == Context::Active
    }

    fn dispatch(&mut self, request: &Request<'_>) -> Result<Reply, u64> {
        let mut reply = Reply::default();

        let process = request.copied_process;
        match (request.id, process, request.payload.len()) {
            (4, true, 48) => {
                let applet = u64::from_le_bytes(request.payload[..8].try_into().unwrap());
                let flags = u64::from_le_bytes(request.payload[8..16].try_into().unwrap());
                tracing::debug!("GraphicsSupervisor.Initialize (applet {applet}, flags {flags:#x})");
                if self.phase != Phase::Created {
                    reply.result = INVALID_STATE;
                } else if applet != u64::from(APPLET_ID) {
                    reply.result = INVALID_ARGUMENT;
                } else if Profile::from_flags(flags).is_none()
                    || request.payload[16..].iter().any(|&byte| byte != 0)
                {
                    reply.result = NOT_IMPLEMENTED;
                } else {
                    self.profile = Profile::from_flags(flags);
                    self.phase = Phase::Initialized;
                }
            }
            (11, true, 0) if self.phase == Phase::Initialized => self.phase = Phase::ProcessBound,
            (101, false, 0) if self.phase == Phase::ProcessBound => self.phase = Phase::Ready,
            (115, false, 8) if self.phase == Phase::Ready => {
                let requested = u64::from_le_bytes(request.payload.try_into().unwrap());
                tracing::debug!("Graphics features requested {requested:#x}, granted 0");
                reply.double_word = Some(0);
            }
            (115, false, 8) => reply.result = INVALID_STATE,
            (115, _, _) => return Err(INVALID_COMBINATION),
            (126, false, 0) if self.phase == Phase::Ready => reply.word = Some(0), // Local memory.
            (201 | 301 | 303 | 401 | 402 | 1101 | 1102 | 1501 | 1502, false, 0) => {
                if self.phase != Phase::Ready {
                    reply.result = INVALID_STATE;
                } else {
                    match request.id {
                        201 => self.syncpoints = true,
                        301 => self.display = true,
                        303 => self.display = false,
                        401 => self.gpu = Context::Initialized,
                        402 if self.gpu == Context::Initialized => self.gpu = Context::Active,
                        1101 => self.frame = Context::Initialized,
                        1102 if self.frame == Context::Initialized => self.frame = Context::Active,
                        1501 => self.image = Context::Initialized,
                        1502 if self.image == Context::Initialized => self.image = Context::Active,
                        _ => reply.result = INVALID_STATE,
                    }
                }
            }
            (11, true, 0) | (101 | 126, false, 0) => reply.result = INVALID_STATE,
            (
                4 | 11 | 101 | 126 | 201 | 301 | 303 | 401 | 402 | 1101 | 1102 | 1501 | 1502,
                _,
                _,
            ) => return Err(INVALID_COMBINATION),
            _ => {
                tracing::debug!(
                    "unsupported graphics request {} (process={process}, {} bytes)",
                    request.id,
                    request.payload.len()
                );
                reply.result = NOT_IMPLEMENTED;
            }
        }
        Ok(reply)
    }
}

impl SessionTable {
    pub(super) fn control(&mut self, id: u32, request: &Request<'_>) -> Result<Reply, u64> {
        if request.copied_process || request.send_pid || request.send_buffers != 0 {
            return Err(INVALID_COMBINATION);
        }
        let session = self.sessions.get_mut(&id).ok_or(INVALID_STATE)?;
        let mut reply = Reply::default();
        const SYNC_EVENTS: usize = 63;
        const GPU_EVENTS: usize = 64;
        let index = || {
            read_word(request.payload, 0)
                .ok_or(INVALID_COMBINATION)
                .map(|v| v as usize)
        };
        match (session.root, request.id, request.payload.len()) {
            (Service::Display, 263..=272, 12) if &request.payload[..8] == b"default\0" => {
                let group = read_word(request.payload, 8).unwrap() as usize;
                let monitor = session.monitors.get_mut(group).ok_or(INVALID_COMBINATION)?;
                let event = session
                    .slots
                    .get(group + 1)
                    .and_then(Option::as_ref)
                    .ok_or(INVALID_STATE)?;
                if request.id % 2 == 1 {
                    if monitor.is_some() || session.display_refs == 0 {
                        return Err(INVALID_STATE);
                    }
                    *monitor = Some(request.id);
                    event.set();
                } else if *monitor == Some(request.id - 1) {
                    *monitor = None;
                }
            }
            (Service::Display, 103, 8)
                if request.payload == b"default\0" && session.display_refs != 0 =>
            {
                reply.double_word = Some(60)
            }
            (Service::Display, 101, 12) if request.payload == b"default\0\x01\0\0\0" => {
                session.display_refs = session.display_refs.checked_add(1).ok_or(OUT_OF_HANDLES)?;
            }
            (Service::Display, 102, 8) if request.payload == b"default\0" => {
                session.display_refs = session.display_refs.checked_sub(1).ok_or(INVALID_STATE)?;
            }
            (Service::Display, 1 | 3, 0) => reply.word = Some(0),
            (Service::Display, 5, 0) => reply.word = Some(7),
            (Service::Display, 11 | 13 | 31 | 32, 4) => {
                let slot = match (request.id, index()?) {
                    (11 | 13, 0) => 0,
                    (31 | 32, group @ 0..8) => group + 1,
                    _ => return Err(INVALID_COMBINATION),
                };
                session.slots.resize_with(9, Default::default);
                let event = &mut session.slots[slot];
                match request.id {
                    13 => {
                        *event = None;
                    }
                    31 if event.is_some() => reply.result = INVALID_STATE,
                    32 if event.is_none() => reply.result = INVALID_STATE,
                    _ => {
                        let signal = event.get_or_insert_with(Default::default).clone();
                        reply = self.copy_event(signal);
                        reply.handle = reply.handle.map(|h| ReplyHandle::Move(h.raw()));
                    }
                }
            }
            (Service::Syncpoint, 1, 0) => reply.word = Some(SYNC_EVENTS as u32),
            (Service::Syncpoint, 21, 4) => {
                let count = index()?;
                if count > SYNC_EVENTS {
                    return Err(INVALID_COMBINATION);
                }
                session.slots.resize_with(count, Default::default);
            }
            (Service::GpuControl, 11, 0) => {
                session.slots.resize_with(GPU_EVENTS, Default::default);
                reply.double_word = Some((GPU_EVENTS as u64 - 1) << 32);
            }
            (Service::Syncpoint, 22, 4) | (Service::GpuControl, 12, 4) => {
                let slot = session.slots.get_mut(index()?).ok_or(INVALID_COMBINATION)?;
                let signal = slot.get_or_insert_with(Default::default).clone();
                reply = self.copy_event(signal);
                reply.handle = reply.handle.map(|h| ReplyHandle::Move(h.raw()));
            }
            (Service::GpuControl, 21, 4) => {
                let signal = session
                    .slots
                    .get(index()?)
                    .ok_or(INVALID_COMBINATION)?
                    .clone()
                    .ok_or(INVALID_STATE)?;
                if session.worker.is_none() {
                    let worker = self
                        .create_session(Service::GpuWorker)
                        .ok_or(OUT_OF_HANDLES)?;
                    self.sessions.get_mut(&id).unwrap().worker = Some(worker);
                }
                signal.set();
            }
            (Service::GpuControl, 22, 0) => {
                let worker = session.worker.ok_or(INVALID_STATE)?;
                reply.handle = Some(ReplyHandle::Move(
                    self.duplicate_client(worker).ok_or(OUT_OF_HANDLES)?,
                ));
            }
            _ => {
                tracing::debug!(
                    "unsupported {:?} request {} ({} bytes)",
                    session.root,
                    request.id,
                    request.payload.len()
                );
                reply.result = NOT_IMPLEMENTED;
            }
        }
        Ok(reply)
    }

    pub(super) fn supervisor(&mut self, handle: u32, request: &Request<'_>) -> Result<Reply, u64> {
        if request.send_pid || request.send_buffers != 0 {
            return Err(INVALID_COMBINATION);
        }
        let service = match request.id {
            497 | 305 => {
                let flags = u64::from_le_bytes(
                    request
                        .payload
                        .try_into()
                        .map_err(|_| INVALID_COMBINATION)?,
                );
                match (request.id, flags) {
                    (497, 4) if self.graphics.can_open_driver() => Service::GpuControl,
                    (305, 0x300020000 | 0x300030000 | 0x300040000) if self.graphics.display => {
                        Service::Display
                    }
                    _ => return Err(INVALID_COMBINATION),
                }
            }
            202 | 1402 if !request.payload.is_empty() => return Err(INVALID_COMBINATION),
            202 if self.graphics.syncpoints && self.graphics.can_open_driver() => {
                Service::Syncpoint
            }
            1402 if self.graphics.can_open_driver() => Service::NvDrv {
                firmware_margin: false,
            },
            202 | 1402 => {
                return Ok(Reply {
                    result: INVALID_STATE,
                    ..Reply::default()
                });
            }
            _ => return self.graphics.dispatch(request),
        };
        if request.copied_process {
            return Err(INVALID_COMBINATION);
        }
        Ok(self.new_object(handle, request.target, service))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Device {
    GpuControl,
}

impl Device {
    pub(super) async fn read(task: &super::TaskMutator<'_>, message: &[u8]) -> Option<Self> {
        let buffer = super::OutputBuffer::parse(message, 8)?;
        let mut path = [0; 64];
        let bytes = path.get_mut(..usize::try_from(buffer.size).ok()?)?;
        task.load_bytes(buffer.address, bytes).await.ok()?;
        match bytes.strip_suffix(&[0]).unwrap_or(bytes) {
            b"/dev/nvhost-ctrl-gpu" => Some(Self::GpuControl),
            _ => None,
        }
    }
}

// CMIF request with one send static, one input buffer and two output buffers.
pub(super) const IOCTL3_HEADER: u32 = 0x0211_0006;

impl super::Sessions {
    pub(super) async fn ioctl3(
        &self,
        task: &super::TaskMutator<'_>,
        handle: u32,
        buffer: &[u8],
    ) -> Result<[u8; super::IPC_BUFFER_SIZE], u64> {
        use super::{INVALID_HANDLE, INVALID_POINTER, OutputBuffer, Protocol, Target};
        if read_word(buffer, 8) != Some(0)
            || read_word(buffer, 12) != Some(0)
            || read_word(buffer, 4) != Some(0x100b)
            || read_word(buffer, 64) != Some(super::CMIF_IN_MAGIC)
            || read_word(buffer, 72) != Some(12)
        {
            return Err(INVALID_COMBINATION);
        }
        let fd = read_word(buffer, 80).ok_or(INVALID_COMBINATION)?;
        let cmd = read_word(buffer, 84).ok_or(INVALID_COMBINATION)?;
        tracing::debug!("nvhost-ctrl-gpu ioctl3 {cmd:#x} fd {fd}");
        let profile = {
            let table = self.state.lock().unwrap();
            let id = table
                .clients
                .get(&handle)
                .copied()
                .flatten()
                .ok_or(INVALID_HANDLE)?;
            let session = table.sessions.get(&id).ok_or(INVALID_HANDLE)?;
            if session.domain.is_some()
                || !matches!(session.root, Service::NvDrv { .. })
                || !session.devices.contains(&fd)
            {
                return Err(INVALID_HANDLE);
            }
            table.graphics.profile.ok_or(INVALID_STATE)?
        };
        let descriptor = |at| OutputBuffer::parse(buffer, at).ok_or(INVALID_COMBINATION);
        let input = descriptor(16)?;
        let output = descriptor(28)?;
        let inline = descriptor(40)?;
        if cmd != 0xc0e04705 {
            return Err(NOT_IMPLEMENTED);
        }
        if input.size != 0xe0 || output.size != 0xe0 || inline.size != 0xd0 {
            return Err(INVALID_COMBINATION);
        }
        let mut data = [0; 0xe0];
        task.load_bytes(input.address, &mut data[..16])
            .await
            .map_err(|_| INVALID_POINTER)?;
        data[..8].copy_from_slice(&0xd0u64.to_le_bytes());
        data[16..].copy_from_slice(&profile.characteristics());
        task.store_bytes(output.address, &data)
            .await
            .map_err(|_| INVALID_POINTER)?;
        task.store_bytes(inline.address, &data[16..])
            .await
            .map_err(|_| INVALID_POINTER)?;
        tracing::debug!("Returned GPU characteristics for {profile:?}");
        let protocol = Protocol::Cmif {
            version: read_word(buffer, 68).unwrap(),
            token: read_word(buffer, 76).unwrap(),
        };
        Ok(Reply {
            word: Some(0),
            ..Reply::default()
        }
        .encode_for(protocol, Target::Root))
    }
}
