//! Minimal AF_UNIX stream transport shared by the bridge and the relay.
//!
//! Rust std does not expose `UnixListener`/`UnixStream` on Windows yet
//! (`std::os::windows::net` is unstable), and tokio's unix types are
//! Unix-only, so on Windows this module talks to `ws2_32` through direct
//! `extern` declarations. That keeps `windows-sys` out of this crate: the
//! workspace architecture gate confines the `windows-sys` bindings to the
//! platform layer, while FFI in this crate stays in its dedicated modules.
//!
//! On Unix the same surface is backed by `std::os::unix::net`. Methods take
//! `&self` (not `&mut self`) so read and write handles can be shared between
//! threads; the bridge keeps separate read/write handles obtained via
//! [`UnixStream::try_clone`] so a blocking read on one handle never stalls
//! writes on the other.

#[cfg(windows)]
use std::ffi::OsStr;
use std::io;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Minimum read side of an AF_UNIX stream.
pub trait StreamRead {
    /// Reads some bytes; `Ok(0)` means EOF.
    fn read_some(&self, buf: &mut [u8]) -> io::Result<usize>;
}

/// Minimum write side of an AF_UNIX stream.
pub trait StreamWrite {
    /// Writes some bytes, returning how many were accepted.
    fn write_some(&self, buf: &[u8]) -> io::Result<usize>;
    /// Writes every byte or returns an error.
    fn write_all(&self, mut buf: &[u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.write_some(buf)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ));
            }
            buf = &buf[n..];
        }
        Ok(())
    }
}

impl<T: StreamRead + ?Sized> StreamRead for &T {
    fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
        (**self).read_some(buf)
    }
}

impl<T: StreamWrite + ?Sized> StreamWrite for &T {
    fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
        (**self).write_some(buf)
    }
}

/// The Unix peer-authorization policy: a connection is served only when
/// the peer runs as the same user (same effective uid) as this process.
/// Root is not special-cased: a root peer is refused by a user-owned
/// bridge, and a user peer is refused by a root-owned one.
///
/// Only Linux/Android can read peer credentials (`SO_PEERCRED`). Windows
/// has no runtime peer check at all: the AF_UNIX endpoint sits in the
/// per-VM ctl directory, whose ACL restricts access to the owning user, so
/// a process that can connect is already that user (the closed-directory
/// model). Other Unix targets keep the socket file's own permissions.
///
/// Pure and compiled on every host (so the decision is covered on Windows
/// too); only the Linux/Android listener and the tests call it, hence the
/// dead-code expectation elsewhere.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "android", test)),
    expect(
        dead_code,
        reason = "only the Linux/Android listener enforces the policy; the tests cover it everywhere"
    )
)]
fn peer_is_allowed(peer_uid: u32, our_uid: u32) -> bool {
    peer_uid == our_uid
}

#[cfg(unix)]
mod imp {
    use super::{Duration, Path, StreamRead, StreamWrite, io};
    use std::os::unix::ffi::OsStrExt;
    use std::sync::Mutex;

    /// AF_UNIX listener (Unix backend).
    pub struct UnixListener {
        inner: std::os::unix::net::UnixListener,
    }

    /// AF_UNIX stream (Unix backend).
    pub struct UnixStream {
        inner: Mutex<std::os::unix::net::UnixStream>,
    }

    /// `SOL_SOCKET` and `SO_PEERCRED` from `socket.h` (the same values on
    /// Linux and Android).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SOL_SOCKET: i32 = 1;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const SO_PEERCRED: i32 = 17;

    /// `struct ucred` from `socket.h`: the connecting peer's pid, effective
    /// uid and gid, all 32-bit on every Linux architecture.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[repr(C)]
    struct Ucred {
        pid: i32,
        uid: u32,
        gid: u32,
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "SO_PEERCRED and geteuid have no stable std wrapper; declarations only, called with a live ucred buffer and the accepted socket's raw fd below"
    )]
    // SAFETY: plain declarations of libc functions with their documented
    // signatures; libc is already linked by std, so no `#[link]` is needed.
    unsafe extern "C" {
        fn getsockopt(
            sockfd: i32,
            level: i32,
            optname: i32,
            optval: *mut u8,
            optlen: *mut u32,
        ) -> i32;
        fn geteuid() -> u32;
    }

    /// The effective uid of the peer behind `stream`, read from
    /// `SO_PEERCRED`: the kernel's snapshot of the connector's credentials,
    /// mapped into this process's user namespace.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "getsockopt(SO_PEERCRED) has no stable std wrapper; the ucred buffer and its length are live and aligned for the call"
    )]
    fn peer_uid(stream: &std::os::unix::net::UnixStream) -> io::Result<u32> {
        use std::os::unix::io::AsRawFd;

        let mut cred = Ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = u32::try_from(std::mem::size_of::<Ucred>()).unwrap_or(0);
        // SAFETY: `cred` is a live, writable, properly aligned `ucred` and
        // `len` holds its exact size; the kernel writes at most `len` bytes.
        let rc = unsafe {
            getsockopt(
                stream.as_raw_fd(),
                SOL_SOCKET,
                SO_PEERCRED,
                (&raw mut cred).cast::<u8>(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(cred.uid)
    }

    /// This process's effective uid (std has no `geteuid` wrapper).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "geteuid has no std wrapper; it takes no arguments and cannot fail"
    )]
    fn process_uid() -> u32 {
        // SAFETY: geteuid takes no arguments and has no preconditions.
        unsafe { geteuid() }
    }

    /// Enforces the same-user policy on an accepted connection, before
    /// the stream is wrapped: a mismatch (or unreadable credentials)
    /// returns an error, and the caller's early return drops the stream
    /// and closes it.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn check_peer(stream: &std::os::unix::net::UnixStream) -> io::Result<()> {
        let peer = peer_uid(stream)?;
        let ours = process_uid();
        if super::peer_is_allowed(peer, ours) {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "AF_UNIX peer uid {peer} is not this process's uid {ours}: only the same user may connect"
            ),
        ))
    }

    impl UnixListener {
        /// Binds a listener at `path`, removing a stale socket file first.
        pub fn bind(path: &Path) -> io::Result<Self> {
            let _ = std::fs::remove_file(path);
            Ok(Self {
                inner: std::os::unix::net::UnixListener::bind(path)?,
            })
        }

        /// Accepts one connection (blocking unless set non-blocking).
        /// On Linux/Android a peer whose effective uid differs from this
        /// process's is refused with `PermissionDenied`; the returned
        /// error drops (closes) the accepted stream, so the rejected
        /// client sees EOF instead of being served.
        pub fn accept(&self) -> io::Result<UnixStream> {
            let (stream, _addr) = self.inner.accept()?;
            #[cfg(any(target_os = "linux", target_os = "android"))]
            check_peer(&stream)?;
            Ok(UnixStream {
                inner: Mutex::new(stream),
            })
        }

        /// Toggles non-blocking mode.
        pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            self.inner.set_nonblocking(nonblocking)
        }
    }

    impl UnixStream {
        /// Connects to the AF_UNIX socket at `path`.
        pub fn connect(path: &Path) -> io::Result<Self> {
            Ok(Self {
                inner: Mutex::new(std::os::unix::net::UnixStream::connect(path)?),
            })
        }

        /// Duplicates the handle; the clone reads/writes independently.
        pub fn try_clone(&self) -> io::Result<Self> {
            let guard = self
                .inner
                .lock()
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stream lock poisoned"))?;
            Ok(Self {
                inner: Mutex::new(guard.try_clone()?),
            })
        }

        /// Shuts down both directions, waking any blocked peer operation.
        pub fn shutdown_both(&self) -> io::Result<()> {
            let guard = self
                .inner
                .lock()
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stream lock poisoned"))?;
            guard
                .shutdown(std::net::Shutdown::Both)
                .map_err(|e| match e.kind() {
                    io::ErrorKind::NotConnected => io::Error::new(io::ErrorKind::NotConnected, e),
                    _ => e,
                })
        }

        /// Sets the write timeout applied to subsequent writes.
        pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            let guard = self
                .inner
                .lock()
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stream lock poisoned"))?;
            guard.set_write_timeout(timeout)
        }

        /// Sets the read timeout applied to subsequent reads.
        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            let guard = self
                .inner
                .lock()
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stream lock poisoned"))?;
            guard.set_read_timeout(timeout)
        }
    }

    impl StreamRead for UnixStream {
        fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
            use std::io::Read;
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stream lock poisoned"))?;
            guard.read(buf)
        }
    }

    impl StreamWrite for UnixStream {
        fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
            use std::io::Write;
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "stream lock poisoned"))?;
            guard.write(buf)
        }
    }

    /// Validates that `path` fits the platform AF_UNIX address limits.
    /// The bound is the shared `reims_core::units::MAX_UNIX_SOCKET_PATH`
    /// (103 off Windows): the app layer places sockets against the same
    /// limit, so this backend no longer accepts the fuller 107-byte
    /// `sun_path` the raw syscall would allow.
    pub fn check_path(path: &Path) -> io::Result<()> {
        if path.as_os_str().as_bytes().len() > reims_core::units::MAX_UNIX_SOCKET_PATH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "AF_UNIX socket path too long",
            ));
        }
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use super::{Duration, Path, PathBuf, StreamRead, StreamWrite, io};
    use std::sync::OnceLock;
    use std::time::SystemTime;

    const AF_UNIX: i32 = 1;
    const SOCK_STREAM: i32 = 1;
    const INVALID_SOCKET: usize = usize::MAX;
    const SOCKET_ERROR: i32 = -1;
    const SD_BOTH: i32 = 2;
    const SOL_SOCKET: i32 = 0xffff;
    const SO_SNDTIMEO: i32 = 0x1005;
    const SO_RCVTIMEO: i32 = 0x1006;
    const FIONBIO: u32 = 0x8004_667e;
    const WSAEWOULDBLOCK: i32 = 10035;
    const FROM_PROTOCOL_INFO: i32 = -1;

    #[link(name = "ws2_32")]
    #[expect(
        unsafe_code,
        reason = "Winsock FFI declarations: called only with validated handles and live buffers from the wrappers below"
    )]
    // SAFETY: plain declarations of Winsock functions with their documented
    // signatures; the wrappers below pass owned socket handles and buffers
    // that outlive each call.
    unsafe extern "system" {
        fn WSAStartup(version_requested: u16, data: *mut u8) -> i32;
        fn socket(domain: i32, ty: i32, protocol: i32) -> usize;
        fn bind(sock: usize, name: *const u8, namelen: i32) -> i32;
        fn listen(sock: usize, backlog: i32) -> i32;
        fn accept(sock: usize, addr: *mut u8, addrlen: *mut i32) -> usize;
        fn connect(sock: usize, name: *const u8, namelen: i32) -> i32;
        fn recv(sock: usize, buf: *mut u8, len: i32, flags: i32) -> i32;
        fn send(sock: usize, buf: *const u8, len: i32, flags: i32) -> i32;
        fn closesocket(sock: usize) -> i32;
        fn shutdown(sock: usize, how: i32) -> i32;
        fn setsockopt(sock: usize, level: i32, optname: i32, optval: *const u8, optlen: i32)
        -> i32;
        fn ioctlsocket(sock: usize, cmd: u32, argp: *mut u32) -> i32;
        fn WSAGetLastError() -> i32;
        fn WSADuplicateSocketW(sock: usize, process_id: u32, info: *mut u8) -> i32;
        fn WSASocketW(
            from_protocol: i32,
            address_family: i32,
            ty: i32,
            protocol_info: *const u8,
            group: u32,
            flags: u32,
        ) -> usize;
    }

    #[link(name = "kernel32")]
    #[expect(
        unsafe_code,
        reason = "Winsock FFI declarations: called only with validated handles and live buffers from the wrappers below"
    )]
    // SAFETY: plain declaration of a kernel32 getter with its documented
    // signature; it takes no arguments and returns the process id by value.
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    #[expect(
        unsafe_code,
        reason = "Winsock FFI: WSAStartup loads ws2_32 once per process; the zeroed WSADATA buffer outlives the call"
    )]
    fn ensure_winsock() -> io::Result<()> {
        static READY: OnceLock<io::Result<()>> = OnceLock::new();
        READY
            .get_or_init(|| unsafe {
                // SAFETY: `data` is a 512-byte zeroed buffer; the SDK only
                // writes WSADATA (398 bytes) into it during the call.
                let mut data = [0u8; 512];
                let rc = WSAStartup(0x0202, data.as_mut_ptr());
                if rc == 0 {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(rc))
                }
            })
            .as_ref()
            .map_err(|e| io::Error::new(e.kind(), e.to_string()))
            .copied()
    }

    #[expect(
        unsafe_code,
        reason = "Winsock FFI: error code comes from WSAGetLastError immediately after the failing call"
    )]
    fn last_error() -> io::Error {
        // SAFETY: plain getter with no pointer arguments.
        let code = unsafe { WSAGetLastError() };
        if code == WSAEWOULDBLOCK {
            io::Error::new(io::ErrorKind::WouldBlock, "winsock would block")
        } else {
            io::Error::from_raw_os_error(code)
        }
    }

    fn sockaddr_un(path: &Path) -> io::Result<([u8; 110], i32)> {
        // Winsock AF_UNIX consumes the path as bytes; UTF-8 matches what the
        // Go implementation passes for the same socket files.
        let owned = super::os_str_bytes(path.as_os_str());
        let bytes: &[u8] = &owned;
        // Shared bound: 107 usable bytes of the 108-byte `sockaddr_un`
        // on Windows (the Unix arm uses the same shared constant's
        // 103-byte value, matching the app layer's placements).
        if bytes.len() > reims_core::units::MAX_UNIX_SOCKET_PATH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "AF_UNIX socket path too long for sockaddr_un (108 bytes)",
            ));
        }
        let mut addr = [0u8; 110];
        addr[0..2].copy_from_slice(&1u16.to_ne_bytes());
        addr[2..2 + bytes.len()].copy_from_slice(bytes);
        // Bounded by the byte-limit check above, so the conversion cannot fail
        // in practice; fall back to the full struct size defensively.
        let len = i32::try_from(2 + bytes.len() + 1).unwrap_or(110);
        Ok((addr, len))
    }

    /// AF_UNIX listener (Windows/Winsock backend).
    pub struct UnixListener {
        sock: usize,
        path: PathBuf,
        identity: Option<(SystemTime, u64)>,
    }

    /// AF_UNIX stream (Windows/Winsock backend).
    pub struct UnixStream {
        sock: usize,
    }

    impl UnixListener {
        /// Binds a listener at `path`, removing a stale socket file first.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: sockaddr_un buffer is fully initialized and outlives bind/listen"
        )]
        pub fn bind(path: &Path) -> io::Result<Self> {
            ensure_winsock()?;
            let _ = std::fs::remove_file(path);
            let (addr, len) = sockaddr_un(path)?;
            // SAFETY: `addr` outlives both calls; on failure the socket is
            // closed before returning so no dangling handle escapes.
            unsafe {
                let sock = socket(AF_UNIX, SOCK_STREAM, 0);
                if sock == INVALID_SOCKET {
                    return Err(last_error());
                }
                if bind(sock, addr.as_ptr(), len) == SOCKET_ERROR {
                    let err = last_error();
                    closesocket(sock);
                    return Err(err);
                }
                if listen(sock, 16) == SOCKET_ERROR {
                    let err = last_error();
                    closesocket(sock);
                    return Err(err);
                }
                let identity = std::fs::metadata(path)
                    .ok()
                    .and_then(|m| m.modified().ok().map(|t| (t, m.len())));
                Ok(Self {
                    sock,
                    path: path.to_path_buf(),
                    identity,
                })
            }
        }

        /// Accepts one connection. Winsock returns the accepted socket in the
        /// listener's mode, so a non-blocking listener (the accept loop) would
        /// otherwise hand back a non-blocking connection whose first idle read
        /// fails with `WouldBlock` and is treated as fatal by the readers.
        /// The connection is forced back to blocking mode here.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: accept is called with null address outputs; the returned socket is validated and reset to blocking mode before wrapping, and closed if that fails"
        )]
        pub fn accept(&self) -> io::Result<UnixStream> {
            // SAFETY: null outputs are documented as allowed by accept().
            let sock = unsafe { accept(self.sock, std::ptr::null_mut(), std::ptr::null_mut()) };
            if sock == INVALID_SOCKET {
                return Err(last_error());
            }
            let mut mode: u32 = 0; // 0 = blocking
            // SAFETY: `mode` is a live, aligned u32 for the duration of the call.
            let rc = unsafe { ioctlsocket(sock, FIONBIO, &mut mode) };
            if rc == SOCKET_ERROR {
                let err = last_error();
                // SAFETY: `sock` was just created by accept and is not shared.
                unsafe { closesocket(sock) };
                return Err(err);
            }
            Ok(UnixStream { sock })
        }

        /// Toggles non-blocking mode via `ioctlsocket(FIONBIO)`.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: the u32 mode word outlives the call and FIONBIO reads exactly one u32"
        )]
        pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            let mut mode: u32 = u32::from(nonblocking);
            // SAFETY: `mode` is a live, aligned u32 for the duration of the call.
            let rc = unsafe { ioctlsocket(self.sock, FIONBIO, &mut mode) };
            if rc == SOCKET_ERROR {
                return Err(last_error());
            }
            Ok(())
        }
    }

    impl Drop for UnixListener {
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: this listener owns the socket exclusively and closes it once in drop"
        )]
        fn drop(&mut self) {
            // SAFETY: `sock` is owned by this listener and never shared; the
            // socket file is removed only when its (mtime, len) identity
            // still matches what bind() observed, so a replacement endpoint
            // created by a newer bridge is never unlinked (mirrors the Go
            // UnixListener close semantics).
            unsafe {
                closesocket(self.sock);
            }
            self.sock = INVALID_SOCKET;
            let still_ours = match (self.identity, std::fs::metadata(&self.path)) {
                (Some((time, len)), Ok(meta)) => {
                    meta.modified().is_ok_and(|t| t == time) && meta.len() == len
                }
                _ => false,
            };
            if still_ours {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    impl UnixStream {
        /// Connects to the AF_UNIX socket at `path`.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: sockaddr_un buffer outlives connect(); failures close the socket"
        )]
        pub fn connect(path: &Path) -> io::Result<Self> {
            ensure_winsock()?;
            let (addr, len) = sockaddr_un(path)?;
            // SAFETY: `addr` outlives the call; the socket is closed on error.
            unsafe {
                let sock = socket(AF_UNIX, SOCK_STREAM, 0);
                if sock == INVALID_SOCKET {
                    return Err(last_error());
                }
                if connect(sock, addr.as_ptr(), len) == SOCKET_ERROR {
                    let err = last_error();
                    closesocket(sock);
                    return Err(err);
                }
                Ok(Self { sock })
            }
        }

        /// Duplicates the socket via `WSADuplicateSocketW`; the clone is an
        /// independent handle for the opposite direction.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: the 704-byte protocol-info buffer exceeds WSAPROTOCOL_INFOW (700 bytes) and both derived handles are closed independently"
        )]
        pub fn try_clone(&self) -> io::Result<Self> {
            // SAFETY: buffer is zeroed and large enough for the documented
            // struct; GetCurrentProcessId has no pointer arguments.
            unsafe {
                let mut info = [0u64; 88];
                let pid = GetCurrentProcessId();
                if WSADuplicateSocketW(self.sock, pid, info.as_mut_ptr().cast::<u8>())
                    == SOCKET_ERROR
                {
                    return Err(last_error());
                }
                let sock = WSASocketW(
                    FROM_PROTOCOL_INFO,
                    FROM_PROTOCOL_INFO,
                    FROM_PROTOCOL_INFO,
                    info.as_ptr().cast::<u8>(),
                    0,
                    0,
                );
                if sock == INVALID_SOCKET {
                    return Err(last_error());
                }
                Ok(Self { sock })
            }
        }

        /// Shuts down both directions, waking any blocked peer operation.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: shutdown takes only the owned socket integer after validation at construction"
        )]
        pub fn shutdown_both(&self) -> io::Result<()> {
            // SAFETY: `sock` was validated when the handle was created.
            let rc = unsafe { shutdown(self.sock, SD_BOTH) };
            if rc == SOCKET_ERROR {
                return Err(last_error());
            }
            Ok(())
        }

        /// Sets `SO_SNDTIMEO`; the DWORD is passed by value copy.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: SO_SNDTIMEO takes a DWORD millisecond count copied by the kernel during setsockopt"
        )]
        pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            let millis: u32 =
                timeout.map_or(0, |d| u32::try_from(d.as_millis()).unwrap_or(u32::MAX));
            // SAFETY: `millis` outlives the call; optlen matches its size.
            let rc = unsafe {
                setsockopt(
                    self.sock,
                    SOL_SOCKET,
                    SO_SNDTIMEO,
                    (&raw const millis).cast::<u8>(),
                    4, // sizeof(DWORD)
                )
            };
            if rc == SOCKET_ERROR {
                return Err(last_error());
            }
            Ok(())
        }

        /// Sets `SO_RCVTIMEO`; the DWORD is passed by value copy.
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: SO_RCVTIMEO takes a DWORD millisecond count copied by the kernel during setsockopt"
        )]
        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            let millis: u32 =
                timeout.map_or(0, |d| u32::try_from(d.as_millis()).unwrap_or(u32::MAX));
            // SAFETY: `millis` outlives the call; optlen matches its size.
            let rc = unsafe {
                setsockopt(
                    self.sock,
                    SOL_SOCKET,
                    SO_RCVTIMEO,
                    (&raw const millis).cast::<u8>(),
                    4, // sizeof(DWORD)
                )
            };
            if rc == SOCKET_ERROR {
                return Err(last_error());
            }
            Ok(())
        }
    }

    impl Drop for UnixStream {
        #[expect(
            unsafe_code,
            reason = "Winsock FFI: this handle owns the socket exclusively (duplicates own theirs) and closes it once in drop"
        )]
        fn drop(&mut self) {
            if self.sock != INVALID_SOCKET {
                // SAFETY: this handle owns the socket exclusively; duplicates
                // made by try_clone own their own duplicated handles.
                unsafe {
                    closesocket(self.sock);
                }
                self.sock = INVALID_SOCKET;
            }
        }
    }

    impl StreamRead for UnixStream {
        #[expect(
            unsafe_code,
            clippy::cast_sign_loss,
            reason = "Winsock recv count is validated non-negative before conversion; the buffer outlives the call"
        )]
        fn read_some(&self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let want = i32::try_from(buf.len().min(65_536)).unwrap_or(i32::MAX);
            // SAFETY: `buf` is live and writable for `want` bytes during the call.
            let n = unsafe { recv(self.sock, buf.as_mut_ptr(), want, 0) };
            if n == SOCKET_ERROR {
                return Err(last_error());
            }
            if n == 0 {
                return Ok(0);
            }
            Ok(n as usize)
        }
    }

    impl StreamWrite for UnixStream {
        #[expect(
            unsafe_code,
            clippy::cast_sign_loss,
            reason = "Winsock send count is validated non-negative before conversion; the buffer outlives the call"
        )]
        fn write_some(&self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let want = i32::try_from(buf.len().min(65_536)).unwrap_or(i32::MAX);
            // SAFETY: `buf` is live and readable for `want` bytes during the call.
            let n = unsafe { send(self.sock, buf.as_ptr(), want, 0) };
            if n == SOCKET_ERROR {
                return Err(last_error());
            }
            Ok(n as usize)
        }
    }

    /// Validates that `path` fits the platform AF_UNIX address limits.
    pub fn check_path(path: &Path) -> io::Result<()> {
        let _ = sockaddr_un(path)?;
        Ok(())
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::{Duration, Path, StreamRead, StreamWrite, io};

    /// AF_UNIX listener (unsupported platform).
    pub struct UnixListener;

    /// AF_UNIX stream (unsupported platform).
    pub struct UnixStream;

    impl UnixListener {
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn bind(_path: &Path) -> io::Result<Self> {
            Err(unsupported())
        }
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn accept(&self) -> io::Result<UnixStream> {
            Err(unsupported())
        }
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn set_nonblocking(&self, _nonblocking: bool) -> io::Result<()> {
            Err(unsupported())
        }
    }

    impl UnixStream {
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn connect(_path: &Path) -> io::Result<Self> {
            Err(unsupported())
        }
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn try_clone(&self) -> io::Result<Self> {
            Err(unsupported())
        }
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn shutdown_both(&self) -> io::Result<()> {
            Err(unsupported())
        }
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Err(unsupported())
        }
        /// Always fails: no AF_UNIX transport on this platform.
        pub fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Err(unsupported())
        }
    }

    impl StreamRead for UnixStream {
        fn read_some(&self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(unsupported())
        }
    }

    impl StreamWrite for UnixStream {
        fn write_some(&self, _buf: &[u8]) -> io::Result<usize> {
            Err(unsupported())
        }
    }

    /// Validates that `path` fits the platform AF_UNIX address limits.
    pub fn check_path(_path: &Path) -> io::Result<()> {
        Err(unsupported())
    }

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "AF_UNIX sockets are not available on this platform",
        )
    }
}

/// AF_UNIX listener.
pub use imp::UnixListener;
/// AF_UNIX stream.
pub use imp::UnixStream;

/// Validates that `path` fits the platform AF_UNIX address limits, per
/// the shared `reims_core::units::MAX_UNIX_SOCKET_PATH` bound (108-byte
/// Windows `sockaddr_un` with terminator; the app layer's 103-byte
/// bound on Unix).
pub fn check_socket_path(path: &Path) -> io::Result<()> {
    imp::check_path(path)
}

/// The accept-loop state both long-lived loops (guest bridge, management
/// relay) share: a closed flag and a pending-connection counter. The
/// serve-thread sink is passed to [`accept_loop`] directly because each
/// caller owns it differently (bridge-side field vs relay core).
pub trait AcceptState: Send + Sync + 'static {
    /// Whether the listener owner has closed the loop.
    fn accept_closed(&self) -> &AtomicBool;
    /// Connections accepted but not yet fully served; incremented before
    /// the serve thread spawns and decremented when it returns, capped
    /// at the caller's `max_pending`.
    fn accept_pending(&self) -> &AtomicUsize;
}

/// The one accept loop for the bridge and the relay: poll `listener`
/// (callers set it non-blocking) until `state` closes, spawn one serve
/// thread per admitted connection, and park the thread handle in
/// `threads` for the owner to join at close. Semantics both callers had
/// before the dedup, preserved exactly:
///
/// * the pending counter is incremented on accept and connections beyond
///   `max_pending` are dropped immediately (counter rolled back);
/// * `WouldBlock` and other transient accept errors sleep 10 ms, except
///   that an error observed after close breaks the loop;
/// * if the thread sink lock is poisoned, the serve thread is joined
///   inline instead of being parked.
pub fn accept_loop<S, F>(
    state: &Arc<S>,
    listener: &UnixListener,
    max_pending: usize,
    threads: &Mutex<Vec<JoinHandle<()>>>,
    serve: F,
) where
    S: AcceptState,
    F: Fn(&Arc<S>, UnixStream) + Send + Sync + 'static,
{
    let serve = Arc::new(serve);
    while !state.accept_closed().load(Ordering::SeqCst) {
        match listener.accept() {
            Ok(conn) => {
                if state.accept_pending().fetch_add(1, Ordering::SeqCst) >= max_pending {
                    state.accept_pending().fetch_sub(1, Ordering::SeqCst);
                    drop(conn);
                    continue;
                }
                let state_clone = Arc::clone(state);
                let serve_clone = Arc::clone(&serve);
                let handle = std::thread::spawn(move || {
                    serve_clone(&state_clone, conn);
                    state_clone.accept_pending().fetch_sub(1, Ordering::SeqCst);
                });
                park_serve_thread(threads, handle);
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                if state.accept_closed().load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// Parks one serve-thread handle, first pruning the handles whose threads
/// already finished: a chardev that reconnects would otherwise accumulate
/// one dead handle per connection until the owner closes.
fn park_serve_thread(threads: &Mutex<Vec<JoinHandle<()>>>, handle: JoinHandle<()>) {
    if let Ok(mut parked) = threads.lock() {
        parked.retain(|thread| !thread.is_finished());
        parked.push(handle);
    } else {
        let _ = handle.join();
    }
}

/// Binds a listener at `path`: validates the AF_UNIX path bound, creates
/// the parent directory when the path has one, then binds (the backend
/// removes a stale socket file first). The shared spelling of the
/// bridge's and the relay's endpoint setup.
pub fn bind_listener(path: &Path) -> io::Result<UnixListener> {
    check_socket_path(path)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    UnixListener::bind(path)
}

/// UTF-8 bytes of a path for Winsock `sockaddr_un` (Windows backend only).
#[cfg(windows)]
pub(crate) fn os_str_bytes(value: &OsStr) -> Vec<u8> {
    value.to_string_lossy().into_owned().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::{StreamRead, StreamWrite, UnixListener, UnixStream, check_socket_path};
    use std::path::Path;
    use std::time::Duration;

    /// A connected (client, accepted-server) pair over a tempdir
    /// socket, plus the listener that produced the server side. The
    /// client connects on its own thread because `accept` blocks.
    fn connected_pair(dir: &Path) -> (UnixListener, UnixStream, UnixStream) {
        let path = dir.join("pair.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let connect_path = path.clone();
        let client = std::thread::spawn(move || UnixStream::connect(&connect_path))
            .join()
            .expect("connect thread")
            .expect("connect");
        let server = listener.accept().expect("accept");
        (listener, client, server)
    }

    fn read_exact(stream: &UnixStream, buf: &mut [u8]) {
        let mut filled = 0;
        while filled < buf.len() {
            let n = stream.read_some(&mut buf[filled..]).expect("read");
            assert!(
                n > 0,
                "unexpected EOF after {filled} of {} bytes",
                buf.len()
            );
            filled += n;
        }
    }

    /// The same-user policy as a pure decision: only an equal uid passes.
    /// Runs on every host, including Windows where the real check cannot
    /// (Windows keeps the ctl directory ACL instead).
    #[test]
    fn peer_is_allowed_only_matches_the_same_uid() {
        for (peer, ours, expected) in [
            (1000_u32, 1000_u32, true),
            (0, 0, true),
            (0, 1000, false),
            (1000, 0, false),
            (1001, 1000, false),
            (1000, 1001, false),
            (u32::MAX, u32::MAX, true),
            (u32::MAX, 0, false),
        ] {
            assert_eq!(
                super::peer_is_allowed(peer, ours),
                expected,
                "peer {peer} against ours {ours}"
            );
        }
    }

    /// The normal case: a client from this same process (hence the same
    /// uid) is admitted by the accept-side credential check. A live
    /// cross-uid rejection is not feasible without privileges: it needs the
    /// connector to run under a second uid (`seteuid` requires root), so the
    /// decision table in `peer_is_allowed_only_matches_the_same_uid` covers
    /// the mismatch cases instead. On Windows the runtime check does not
    /// exist (the endpoint is restricted by the ctl directory's ACL), so
    /// this test is gated to Unix.
    #[cfg(unix)]
    #[test]
    fn same_uid_peer_is_accepted() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("same-uid.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let client = UnixStream::connect(&path).expect("connect");
        let server = listener.accept().expect("same-uid peer is accepted");
        client.write_all(b"ok").expect("client write");
        let mut buf = [0u8; 2];
        read_exact(&server, &mut buf);
        assert_eq!(&buf, b"ok");
    }

    /// The shared path bound is enforced identically by both
    /// backends: at the limit passes, one byte over fails.
    #[test]
    fn socket_path_limit_is_the_shared_constant() {
        let max = reims_core::units::MAX_UNIX_SOCKET_PATH;
        let at_limit_text = "a".repeat(max);
        let at_limit = Path::new(&at_limit_text);
        let over_limit_text = "a".repeat(max + 1);
        let over_limit = Path::new(&over_limit_text);
        check_socket_path(at_limit).expect("path at the limit fits");
        let err = check_socket_path(over_limit).expect_err("path over the limit must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{err}");
    }

    /// Winsock returns the accepted socket in the listener's mode. The accept
    /// loop runs the listener non-blocking, so `accept` must hand back a
    /// blocking connection: otherwise the first idle read returns `WouldBlock`,
    /// which the stream readers treat as fatal, and the QEMU chardev is dropped.
    #[test]
    fn accepted_connection_is_blocking_even_from_a_nonblocking_listener() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nonblocking-accept.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let connect_path = path.clone();
        let client = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            UnixStream::connect(&connect_path).expect("connect")
        });
        let server = loop {
            match listener.accept() {
                Ok(stream) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        };
        let client = client.join().expect("connect thread");
        // The client writes only now: a non-blocking server read would hit
        // WouldBlock before these bytes arrive instead of waiting for them.
        client.write_all(b"late").expect("client write");
        let mut buf = [0u8; 4];
        read_exact(&server, &mut buf);
        assert_eq!(&buf, b"late");
    }

    /// Parking a serve thread prunes the handles of finished threads first:
    /// reconnects must not accumulate one dead handle per connection.
    #[test]
    fn parking_a_serve_thread_prunes_finished_handles() {
        let threads = std::sync::Mutex::new(Vec::new());
        for _ in 0..3 {
            let handle = std::thread::spawn(|| {});
            while !handle.is_finished() {
                std::thread::yield_now();
            }
            threads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(handle);
        }
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let live = std::thread::spawn(move || {
            let _ = release_rx.recv();
        });
        super::park_serve_thread(&threads, live);
        let len = threads.lock().unwrap_or_else(|e| e.into_inner()).len();
        assert_eq!(len, 1, "finished handles must be pruned when parking");
        release_tx.send(()).expect("release the live thread");
        for handle in threads.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            handle.join().expect("parked thread joins");
        }
    }

    #[test]
    fn bind_connect_round_trip_and_try_clone() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (_listener, client, server) = connected_pair(dir.path());

        // Client -> server bytes (through the original handle).
        client.write_all(b"ping").expect("client write");
        let mut buf = [0u8; 4];
        read_exact(&server, &mut buf);
        assert_eq!(&buf, b"ping");

        // Server -> client bytes through a try_clone'd handle: the
        // clone is an independent handle for the opposite direction.
        let server_write = server.try_clone().expect("try_clone");
        server_write.write_all(b"pong!").expect("clone write");
        let mut buf = [0u8; 5];
        read_exact(&client, &mut buf);
        assert_eq!(&buf, b"pong!");
    }

    #[test]
    fn shutdown_both_wakes_the_peer_with_eof() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (_listener, client, server) = connected_pair(dir.path());
        client
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("client timeout");
        let reader = server.try_clone().expect("clone reader");
        let peer = std::thread::spawn(move || {
            let mut buf = [0u8; 8];
            reader.read_some(&mut buf)
        });
        // Give the reader a moment to block, then shut the client
        // down: the blocked read must return (EOF), not hang.
        std::thread::sleep(Duration::from_millis(50));
        client.shutdown_both().expect("shutdown");
        let n = peer
            .join()
            .expect("reader thread")
            .expect("read after shutdown");
        assert_eq!(n, 0, "peer read returns EOF after shutdown_both");
    }

    #[test]
    fn write_to_a_stalled_peer_times_out() {
        let dir = tempfile::tempdir().expect("temp dir");
        let (_listener, client, _server) = connected_pair(dir.path());
        // The server never reads: fill the send buffer until the
        // per-write timeout fires instead of blocking forever.
        client
            .set_write_timeout(Some(Duration::from_millis(150)))
            .expect("set timeout");
        let chunk = [0x5au8; 65_536];
        let mut written = 0usize;
        let outcome = loop {
            match client.write_some(&chunk) {
                Ok(0) => break Err(std::io::ErrorKind::WriteZero),
                Ok(n) => {
                    written += n;
                    if written > 64 * 1024 * 1024 {
                        break Ok(());
                    }
                }
                Err(error) => break Err(error.kind()),
            }
        };
        assert!(
            matches!(
                outcome,
                Err(std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
            ),
            "stalled write must fail with a timeout kind, got {outcome:?} after {written} bytes"
        );
    }

    #[test]
    fn nonblocking_accept_would_block_until_a_client_comes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nb.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let err = match listener.accept() {
            Ok(_) => panic!("accept with no client must not block"),
            Err(error) => error,
        };
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock, "{err}");
    }
}
