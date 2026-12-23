use std::fs::File;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use ui_protocol::{read_frame, write_frame, UiCommand, UiEvent, PROTOCOL_VERSION};
use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PeekNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::CreateMutexW;

use crate::model::UiShared;

const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
const IDLE_POLL: Duration = Duration::from_millis(5);
const PIPE_CREATE_RETRIES: u32 = 3;
const PIPE_CREATE_RETRY_DELAY: Duration = Duration::from_millis(250);

/// Keeps the per-session helper singleton mutex alive for the process lifetime.
pub struct SingletonGuard(HANDLE);

impl Drop for SingletonGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Acquires the per-pipe helper mutex.
///
/// Only one helper may own a pipe name: a second `CreateNamedPipeW` for the
/// same name fails with `ERROR_ACCESS_DENIED`. The mutex makes that failure a
/// normal, immediate exit instead of a lingering process with a GPUI window.
pub fn acquire_singleton(pipe_name: &str) -> Option<SingletonGuard> {
    let base = pipe_name.strip_prefix(r"\\.\pipe\").unwrap_or(pipe_name);
    let name = HSTRING::from(format!(r"Local\{base}-singleton"));
    match unsafe { CreateMutexW(None, true, &name) } {
        Ok(handle) => {
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                crate::log::log(&format!("another helper already owns {pipe_name}"));
                None
            } else {
                Some(SingletonGuard(handle))
            }
        }
        Err(error) => {
            crate::log::log(&format!("CreateMutexW failed: {error}"));
            None
        }
    }
}

pub fn spawn(pipe_name: String, shared: Arc<UiShared>) {
    let _ = thread::Builder::new()
        .name("ui-pipe-accept".to_owned())
        .spawn(move || accept_loop(pipe_name, shared));
}

fn accept_loop(pipe_name: String, shared: Arc<UiShared>) {
    let name = HSTRING::from(pipe_name);
    let mut create_failures = 0_u32;
    loop {
        let handle = unsafe {
            CreateNamedPipeW(
                &name,
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUFFER_BYTES,
                PIPE_BUFFER_BYTES,
                0,
                None,
            )
        };
        if handle.is_invalid() {
            create_failures += 1;
            crate::log::log(&format!(
                "CreateNamedPipeW failed: {}",
                windows::core::Error::from_thread()
            ));
            if create_failures >= PIPE_CREATE_RETRIES {
                crate::log::log("giving up on pipe creation; requesting quit");
                shared.request_quit();
                return;
            }
            thread::sleep(PIPE_CREATE_RETRY_DELAY);
            continue;
        }
        create_failures = 0;

        match unsafe { ConnectNamedPipe(handle, None) } {
            Ok(()) => {}
            Err(error) if error.code().0 as u32 == ERROR_PIPE_CONNECTED.0 => {}
            Err(error) => {
                crate::log::log(&format!("ConnectNamedPipe failed: {error}"));
                unsafe {
                    let _ = CloseHandle(handle);
                }
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        }

        let file = unsafe { File::from_raw_handle(handle.0) };
        let client_shared = Arc::clone(&shared);
        let _ = thread::Builder::new()
            .name("ui-pipe-client".to_owned())
            .spawn(move || serve_client(file, client_shared));
    }
}

fn serve_client(mut file: File, shared: Arc<UiShared>) {
    let hello = match read_frame::<_, UiCommand>(&mut file) {
        Ok(Some(UiCommand::Hello { version, client_id })) if version == PROTOCOL_VERSION => client_id,
        Ok(Some(UiCommand::Hello { version, .. })) => {
            crate::log::log(&format!("protocol mismatch: client={version} ui={PROTOCOL_VERSION}"));
            return;
        }
        _ => return,
    };
    crate::log::log(&format!("client connected id={hello}"));

    let (event_tx, event_rx) = flume::unbounded();
    shared.attach_client(hello, event_tx);
    if write_frame(
        &mut file,
        &UiEvent::Ready {
            version: PROTOCOL_VERSION,
        },
    )
    .is_err()
    {
        shared.detach_client(hello);
        return;
    }
    crate::log::log("read loop start");

    loop {
        while let Ok(event) = event_rx.try_recv() {
            if write_frame(&mut file, &event).is_err() {
                crate::log::log("client event write failed");
                shared.detach_client(hello);
                return;
            }
        }

        let available = match available_bytes(&file) {
            Ok(available) => available,
            Err(error) => {
                crate::log::log(&format!("peek failed: {error}"));
                break;
            }
        };
        if available == 0 {
            thread::sleep(IDLE_POLL);
            continue;
        }

        match read_frame::<_, UiCommand>(&mut file) {
            Ok(Some(UiCommand::Show(snapshot))) => {
                crate::log::log(&format!(
                    "show generation={} candidates={} anchor={},{}",
                    snapshot.generation,
                    snapshot.candidates.len(),
                    snapshot.anchor_x,
                    snapshot.anchor_y
                ));
                shared.show(hello, snapshot);
            }
            Ok(Some(UiCommand::Update(snapshot))) => {
                crate::log::log(&format!(
                    "update generation={} candidates={} anchor={},{}",
                    snapshot.generation,
                    snapshot.candidates.len(),
                    snapshot.anchor_x,
                    snapshot.anchor_y
                ));
                shared.update(hello, snapshot);
            }
            Ok(Some(UiCommand::Hide)) => {
                crate::log::log("hide");
                shared.hide(hello);
            }
            Ok(Some(UiCommand::Theme(theme))) => shared.set_theme(theme),
            Ok(Some(UiCommand::Shutdown)) => {
                shared.request_quit();
                break;
            }
            Ok(Some(UiCommand::Hello { .. })) => {}
            Ok(None) => {
                crate::log::log("client disconnected");
                break;
            }
            Err(error) => {
                crate::log::log(&format!("client read failed: {error}"));
                break;
            }
        }
    }
    shared.detach_client(hello);
}

fn available_bytes(file: &File) -> std::io::Result<u32> {
    let mut available = 0_u32;
    unsafe {
        PeekNamedPipe(HANDLE(file.as_raw_handle()), None, 0, None, Some(&mut available), None)?;
    }
    Ok(available)
}
