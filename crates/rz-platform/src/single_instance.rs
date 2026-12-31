//! Local per-user single-instance IPC transport.
//!
//! - Unix (macOS / Linux): Unix domain socket inside a `0700` user-private directory
//!   with `0600` socket permissions.
//! - Windows: local-only named pipe (`PIPE_REJECT_REMOTE_CLIENTS`) scoped to the
//!   current user account.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

/// Maximum IPC message size accepted from a secondary launch (1 MiB).
pub const MAX_IPC_PAYLOAD: usize = 1024 * 1024;
const ACK_BYTE: u8 = b'K';

fn sanitize_tag(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(32)
        .collect();
    if clean.is_empty() {
        "rustzip".into()
    } else {
        clean
    }
}

/// Returns the default per-user IPC endpoint path for `app_id`.
pub fn default_endpoint(app_id: &str) -> PathBuf {
    let tag = sanitize_tag(app_id);
    #[cfg(unix)]
    {
        let uid = current_uid();
        if let Some(dir) = dirs::runtime_dir() {
            let candidate = dir.join(format!("{tag}-ipc")).join("ipc.sock");
            // Keep well below the 104-byte Unix `sun_path` limit.
            if candidate.as_os_str().len() <= 90 {
                return candidate;
            }
        }
        PathBuf::from(format!("/tmp/{tag}-ipc-{uid}/ipc.sock"))
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        PathBuf::from(format!(
            r"\\.\pipe\{tag}-single-instance-{}",
            sanitize_tag(&user)
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::env::temp_dir().join(format!("{tag}-ipc.sock"))
    }
}

fn write_framed(mut stream: impl Write + Read, payload: &[u8]) -> io::Result<bool> {
    if payload.len() > MAX_IPC_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC payload exceeds maximum size",
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "IPC payload too large"))?;
    stream.write_all(&len.to_le_bytes())?;
    stream.write_all(payload)?;
    stream.flush()?;
    let mut ack = [0u8; 1];
    match stream.read_exact(&mut ack) {
        Ok(()) => Ok(ack[0] == ACK_BYTE),
        Err(_) => Ok(false),
    }
}

fn read_framed(mut stream: impl Read + Write) -> io::Result<Vec<u8>> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header)?;
    let len = u32::from_le_bytes(header) as usize;
    if len > MAX_IPC_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC payload exceeds maximum size",
        ));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    let _ = stream.write_all(&[ACK_BYTE]);
    let _ = stream.flush();
    Ok(payload)
}

/// Attempts to deliver `payload` to an already-running instance at `endpoint`.
///
/// Returns `Ok(true)` when a live listener accepted and acknowledged the message,
/// or `Ok(false)` when no listener is currently running at `endpoint`.
pub fn try_send(endpoint: &Path, payload: &[u8]) -> io::Result<bool> {
    if payload.len() > MAX_IPC_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC payload exceeds maximum size",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        use std::time::Duration;
        match UnixStream::connect(endpoint) {
            Ok(stream) => {
                let timeout = Some(Duration::from_millis(800));
                let _ = stream.set_read_timeout(timeout);
                let _ = stream.set_write_timeout(timeout);
                write_framed(stream, payload)
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(windows)]
    {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint)
        {
            Ok(file) => write_framed(file, payload),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (endpoint, payload);
        Ok(false)
    }
}

/// Keeps the primary instance's local IPC listener alive until dropped.
pub struct SingleInstanceGuard {
    endpoint: PathBuf,
    shutdown: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SingleInstanceGuard {
    /// Binds a local single-instance listener at `endpoint` and forwards incoming
    /// payloads to `on_message` on a dedicated background thread.
    pub fn bind(
        endpoint: &Path,
        on_message: impl Fn(Vec<u8>) + Send + 'static,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        {
            bind_unix(endpoint, on_message)
        }
        #[cfg(windows)]
        {
            bind_windows(endpoint, on_message)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (endpoint, on_message);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "single-instance IPC is not supported on this platform",
            ))
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        #[cfg(unix)]
        {
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            let _ = std::fs::remove_file(&self.endpoint);
        }
        #[cfg(windows)]
        {
            let _ = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.endpoint);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn current_uid() -> u32 {
    // SAFETY: `geteuid` takes no pointers and is always safe to call on Unix.
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
fn bind_unix(
    endpoint: &Path,
    on_message: impl Fn(Vec<u8>) + Send + 'static,
) -> io::Result<SingleInstanceGuard> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    if let Some(parent) = endpoint.parent() {
        std::fs::create_dir_all(parent)?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    if endpoint.exists() {
        match UnixStream::connect(endpoint) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "another RustZIP instance is already running",
                ));
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                ) =>
            {
                let _ = std::fs::remove_file(endpoint);
            }
            Err(err) => return Err(err),
        }
    }
    let listener = UnixListener::bind(endpoint)?;
    std::fs::set_permissions(endpoint, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;

    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_bg = shutdown.clone();
    let worker = thread::Builder::new()
        .name("rustzip-single-instance".into())
        .spawn(move || {
            while !shutdown_bg.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if shutdown_bg.load(Ordering::Acquire) {
                            break;
                        }
                        let _ = stream.set_nonblocking(false);
                        let timeout = Some(Duration::from_secs(1));
                        let _ = stream.set_read_timeout(timeout);
                        let _ = stream.set_write_timeout(timeout);
                        if let Ok(payload) = read_framed(stream) {
                            if !payload.is_empty() {
                                on_message(payload);
                            }
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
        })?;
    Ok(SingleInstanceGuard {
        endpoint: endpoint.to_path_buf(),
        shutdown,
        worker: Some(worker),
    })
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn bind_windows(
    endpoint: &Path,
    on_message: impl Fn(Vec<u8>) + Send + 'static,
) -> io::Result<SingleInstanceGuard> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    let wide: Vec<u16> = endpoint
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let create_pipe = |first: bool| -> io::Result<isize> {
        let access = if first {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            PIPE_ACCESS_DUPLEX
        };
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 pipe name; null security attributes
        // inherit the current user's default DACL and `PIPE_REJECT_REMOTE_CLIENTS` restricts
        // connections strictly to the local machine.
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                access,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                0,
                std::ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(handle as isize)
        }
    };

    // Reserve the first instance synchronously so callers learn immediately if one exists.
    let initial_handle = create_pipe(true)?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_bg = shutdown.clone();
    let worker = thread::Builder::new()
        .name("rustzip-single-instance".into())
        .spawn(move || {
            let mut next_handle = Some(initial_handle);
            while !shutdown_bg.load(Ordering::Acquire) {
                let handle = match next_handle.take() {
                    Some(h) => h,
                    None => match create_pipe(false) {
                        Ok(h) => h,
                        Err(_) => break,
                    },
                };
                // SAFETY: `handle` is a valid open named pipe handle owned by this thread.
                let connected = unsafe { ConnectNamedPipe(handle as _, std::ptr::null_mut()) };
                let ok = connected != 0
                    || io::Error::last_os_error().raw_os_error()
                        == Some(ERROR_PIPE_CONNECTED as i32);
                if shutdown_bg.load(Ordering::Acquire) {
                    // SAFETY: `handle` is closed cleanly on shutdown.
                    unsafe {
                        DisconnectNamedPipe(handle as _);
                        CloseHandle(handle as _);
                    }
                    break;
                }
                if ok {
                    // SAFETY: `handle` is exclusively owned here; wrapping in `File` ensures
                    // `CloseHandle` runs on drop after `DisconnectNamedPipe`.
                    let file = unsafe { std::fs::File::from_raw_handle(handle as RawHandle) };
                    if let Ok(payload) = read_framed(&file) {
                        if !payload.is_empty() {
                            on_message(payload);
                        }
                    }
                    // SAFETY: handle is still valid until `file` drops immediately after.
                    unsafe {
                        DisconnectNamedPipe(handle as _);
                    }
                    drop(file);
                } else {
                    // SAFETY: failed pipe instance handle must be closed to avoid leaking.
                    unsafe {
                        CloseHandle(handle as _);
                    }
                }
            }
        })?;
    Ok(SingleInstanceGuard {
        endpoint: endpoint.to_path_buf(),
        shutdown,
        worker: Some(worker),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn single_instance_delivers_payload_and_rejects_duplicate_bind() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("test.sock");
        assert!(!try_send(&endpoint, b"ping").unwrap());

        let (tx, rx) = mpsc::channel();
        let guard = SingleInstanceGuard::bind(&endpoint, move |bytes| {
            let _ = tx.send(bytes);
        })
        .unwrap();

        assert!(SingleInstanceGuard::bind(&endpoint, |_| {}).is_err());
        assert!(try_send(&endpoint, b"hello rustzip").unwrap());
        let received = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(received, b"hello rustzip");

        drop(guard);
        assert!(!try_send(&endpoint, b"after drop").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn stale_unix_socket_is_reclaimed_automatically() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("stale.sock");
        let stale = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
        drop(stale);
        assert!(endpoint.exists());

        let (tx, rx) = mpsc::channel();
        let _guard = SingleInstanceGuard::bind(&endpoint, move |bytes| {
            let _ = tx.send(bytes);
        })
        .unwrap();
        assert!(try_send(&endpoint, b"recovered").unwrap());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            b"recovered"
        );
    }
}
