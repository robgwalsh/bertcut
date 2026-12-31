//! A named pipe's listening end, for the two conversations this app has with other processes:
//! a second launch handing over its file, and BertBrowser answering with a path.
//!
//! Open to this user only. What arrives is still checked by whoever reads it: the same user
//! runs plenty of things that are not the program expected.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, PIPE_ACCESS_INBOUND, ReadFile,
};
use windows::Win32::System::IO::CancelIoEx;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

struct Owned(HANDLE);

// SAFETY: a kernel handle is the same handle on any thread, and the calls made through it
// here are ones Windows allows from several at once.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's alone and is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub struct PipeServer {
    handle: Arc<Owned>,
    cancelled: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

/// Stops whatever the server is waiting on, from another thread.
#[derive(Clone)]
pub struct Canceller {
    handle: Arc<Owned>,
    cancelled: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

impl Canceller {
    /// Returns at once. The wait is abandoned shortly after, wherever it had got to.
    pub fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }

        let (handle, finished) = (Arc::clone(&self.handle), Arc::clone(&self.finished));

        // Asked more than once, because a cancel that lands between two waits cancels
        // nothing, and the server only looks at the flag before it starts one.
        std::thread::spawn(move || {
            for _ in 0..500 {
                if finished.load(Ordering::SeqCst) {
                    return;
                }

                // SAFETY: the handle is kept alive by the Arc for the length of the call.
                let _ = unsafe { CancelIoEx(handle.0, None) };
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl PipeServer {
    /// Makes the pipe `\\.\pipe\<name>`, the only instance of it. `inbound_only` is for a
    /// pipe nothing is ever written to from this end; the other kind exists so the far end
    /// can notice this one hanging up.
    pub fn create(name: &str, inbound_only: bool) -> io::Result<Self> {
        let path = HSTRING::from(format!(r"\\.\pipe\{name}"));
        let access = if inbound_only {
            PIPE_ACCESS_INBOUND
        } else {
            PIPE_ACCESS_DUPLEX
        };
        let descriptor = this_user_only()?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };

        // SAFETY: the name and the attributes outlive the call.
        let handle = unsafe {
            CreateNamedPipeW(
                &path,
                access | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                Some(&attributes),
            )
        };

        let failure = io::Error::last_os_error();

        // SAFETY: the descriptor was allocated by the conversion and is freed once.
        unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };

        if handle == INVALID_HANDLE_VALUE {
            return Err(failure);
        }

        Ok(Self {
            handle: Arc::new(Owned(handle)),
            cancelled: Arc::default(),
            finished: Arc::default(),
        })
    }

    pub fn canceller(&self) -> Canceller {
        Canceller {
            handle: Arc::clone(&self.handle),
            cancelled: Arc::clone(&self.cancelled),
            finished: Arc::clone(&self.finished),
        }
    }

    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }

        Ok(())
    }

    /// Waits for the other end.
    pub fn connect(&self) -> io::Result<()> {
        self.check()?;

        // SAFETY: a live pipe handle, waited on synchronously.
        match unsafe { ConnectNamedPipe(self.handle.0, None) } {
            Ok(()) => Ok(()),

            // It connected between the pipe being made and this call, which is success.
            Err(error) if error.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Reads until a newline, the other end closing, or `limit` bytes — whichever is first.
    /// The second value says whether a newline was reached; the bytes stop before it.
    pub fn read_line(&self, limit: usize) -> io::Result<(Vec<u8>, bool)> {
        let mut line = Vec::new();
        let mut buffer = [0u8; 1024];

        while line.len() <= limit {
            self.check()?;

            let mut read = 0u32;

            // SAFETY: the buffer and the count outlive the call.
            let result =
                unsafe { ReadFile(self.handle.0, Some(&mut buffer), Some(&mut read), None) };

            if result.is_err() || read == 0 {
                // A broken pipe is the other end hanging up, which is how a line ends that
                // was never finished. A cancelled read is reported as what it was.
                self.check()?;
                break;
            }

            line.extend_from_slice(&buffer[..read as usize]);

            if let Some(end) = line.iter().position(|&byte| byte == b'\n') {
                line.truncate(end);
                return Ok((line, true));
            }
        }

        Ok((line, false))
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::SeqCst);
    }
}

/// A security descriptor that lets this user in and nobody else. The caller frees it.
fn this_user_only() -> io::Result<PSECURITY_DESCRIPTOR> {
    // SAFETY: each buffer is sized by the call before it, and every allocation made here is
    // freed here except the descriptor returned.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = Owned(token);

        let mut needed = 0u32;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut needed);

        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )?;

        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;

        let sddl = format!("D:P(A;;GA;;;{})", sid.to_string().unwrap_or_default());
        LocalFree(Some(HLOCAL(sid.0.cast())));

        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(sddl),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;

        Ok(descriptor)
    }
}

/// Writes one line to the pipe `\\.\pipe\<name>`, waiting up to `timeout` for something to be
/// listening on it.
pub fn send_line(
    name: &str,
    line: &str,
    timeout: Duration,
    connected: impl FnOnce(),
) -> io::Result<()> {
    use std::io::Write;

    let path = format!(r"\\.\pipe\{name}");
    let started = std::time::Instant::now();

    let mut pipe = loop {
        match std::fs::OpenOptions::new().write(true).open(&path) {
            Ok(pipe) => break pipe,

            // Not there yet, or there and busy with somebody else: both are worth waiting out.
            Err(error) if started.elapsed() < timeout => {
                let _ = error;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error),
        }
    };

    connected();
    pipe.write_all(line.as_bytes())?;
    pipe.flush()
}
