//! ffi bridge for the qt/c++ gui. panics are caught and forwarded to the
//! log callback to avoid unwinding across the c boundary.

use std::ffi::CString;
use std::os::raw::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// called once per output line. the pointer is only valid during the call.
type LineCallback = extern "C" fn(*const c_char);

fn emit(cb: LineCallback, line: &str) {
    // silently drop lines containing nul bytes, they can't be passed to c.
    if let Ok(c) = CString::new(line) {
        cb(c.as_ptr());
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// runs the arm64 cpu test suite. blocks the calling thread, so call it from
/// a worker thread on the gui side, never from the ui thread.
#[unsafe(no_mangle)]
pub extern "C" fn oboromi_run_cpu_tests(cb: LineCallback) {
    match catch_unwind(AssertUnwindSafe(crate::tests::run::run_tests)) {
        Ok(lines) => {
            for line in lines {
                emit(cb, &line);
            }
        }
        Err(payload) => {
            emit(
                cb,
                &format!(
                    "fatal: cpu test runner panicked: {}",
                    panic_message(&payload)
                ),
            );
        }
    }
}

/// runs the sm86 gpu decoder/translation test suite. same threading rules
/// as "oboromi_run_cpu_tests"
#[unsafe(no_mangle)]
pub extern "C" fn oboromi_run_gpu_tests(cb: LineCallback) {
    match catch_unwind(AssertUnwindSafe(crate::tests::run_gpu_tests)) {
        Ok(lines) => {
            for line in lines {
                emit(cb, &line);
            }
        }
        Err(payload) => {
            emit(
                cb,
                &format!(
                    "fatal: gpu test runner panicked: {}",
                    panic_message(&payload)
                ),
            );
        }
    }
}

/// Runs an NRO or the bundled demo. Call from a worker thread.
///
/// # Safety
/// If non-null, `path` must point to a null-terminated UTF-8 path valid for
/// the duration of the call. A null pointer selects the bundled demo.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oboromi_run_homebrew(path: *const c_char, cb: LineCallback) -> bool {
    use crate::cpu::nro;
    use std::{ffi::CStr, fs::File, time::Duration};

    let run = || -> Result<(), crate::cpu::cpu_manager::BackendError> {
        let timeout = Duration::from_secs(10);
        let line = |line: &str| emit(cb, line);
        if path.is_null() {
            return nro::run_demo(timeout, line);
        }
        let path = unsafe { CStr::from_ptr(path) }.to_str()?;
        nro::run(File::open(path)?, timeout, line)
    };

    guest_result(catch_unwind(run), cb)
}

/// Runs one texture demo upload or readback.
/// # Safety
/// Input and output must each address len bytes for the duration of the call.
/// Output must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oboromi_texture_transfer(
    input: *const u8,
    output: *mut u8,
    len: usize,
    width: u32,
    height: u32,
    upload: bool,
) -> bool {
    if input.is_null() || output.is_null() || len > 512 * 512 * 4 {
        return false;
    }
    catch_unwind(|| {
        let bytes = unsafe { std::slice::from_raw_parts(input, len) };
        let Some(result) = crate::gpu::texture_demo::transfer(bytes, width, height, upload) else {
            return false;
        };
        unsafe {
            std::ptr::copy_nonoverlapping(result.as_ptr(), output, len);
        }
        true
    })
    .unwrap_or(false)
}

/// Runs an extracted ExeFS with an optional RomFS image.
///
/// # Safety
/// The directory and any non-null image path must be valid UTF-8 C strings
/// for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oboromi_run_exefs(
    directory: *const c_char,
    image: *const c_char,
    seconds: u32,
    cb: LineCallback,
) -> bool {
    use std::{ffi::CStr, fs::File, path::Path, time::Duration};

    let run = || -> Result<(), crate::cpu::cpu_manager::BackendError> {
        if directory.is_null() || seconds == 0 {
            return Err("Missing ExeFS directory or timeout".into());
        }
        let path = unsafe { CStr::from_ptr(directory) }.to_str()?;
        let romfs = if image.is_null() {
            None
        } else {
            Some(File::open(unsafe { CStr::from_ptr(image) }.to_str()?)?)
        };
        crate::cpu::exefs::run_with_romfs(
            Path::new(path),
            romfs,
            Duration::from_secs(seconds.into()),
            |line| emit(cb, line),
        )
    };
    guest_result(catch_unwind(run), cb)
}

fn guest_result(
    result: std::thread::Result<Result<(), crate::cpu::cpu_manager::BackendError>>,
    cb: LineCallback,
) -> bool {
    match result {
        Ok(Ok(())) => return true,
        Ok(Err(error)) => emit(cb, &format!("Stopped: {error}")),
        Err(payload) => emit(cb, &format!("Stopped: {}", panic_message(&payload))),
    }
    false
}

fn open_nup(
    path: &std::ffi::CStr,
) -> Result<crate::cpu::nup::Package, crate::cpu::cpu_manager::BackendError> {
    crate::cpu::nup::Package::open(std::fs::File::open(path.to_str()?)?)
}

/// # Safety
/// `path` must be a valid C string. The callback must copy any data it retains
/// and may only use `context` during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oboromi_nup_info(
    path: *const c_char,
    context: *mut std::ffi::c_void,
    field: extern "C" fn(*mut std::ffi::c_void, u16, *const u8, usize),
) -> bool {
    if path.is_null() {
        return false;
    }
    catch_unwind(|| {
        let Ok(package) = open_nup(unsafe { std::ffi::CStr::from_ptr(path) }) else {
            return false;
        };
        let id = format!("{:016X}", package.id);
        field(context, 0, id.as_ptr(), id.len());
        for (tag, bytes) in package.metadata {
            field(context, tag, bytes.as_ptr(), bytes.len());
        }
        true
    })
    .unwrap_or(false)
}

/// # Safety
/// `path` must point to a valid UTF-8 C string for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oboromi_run_nup(
    path: *const c_char,
    seconds: u32,
    cb: LineCallback,
) -> bool {
    guest_result(
        catch_unwind(|| {
            if path.is_null() || seconds == 0 {
                return Err("Missing NUP path or timeout".into());
            }
            let package = open_nup(unsafe { std::ffi::CStr::from_ptr(path) })?;
            package.run(std::time::Duration::from_secs(seconds.into()), |line| {
                emit(cb, line)
            })
        }),
        cb,
    )
}
