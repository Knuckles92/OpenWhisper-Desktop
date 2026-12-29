//! Cross-platform single-instance lock keyed by account and data-directory hash
//! (`docs/port/differences.md`: `a01-single-instance-every-platform`).

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{PlatformError, PlatformResult};

/// Default lock-name prefix for OpenWhisper UI single-instance locks.
pub const DEFAULT_INSTANCE_PREFIX: &str = "openwhisper-ui";

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Normalizes a data-root path lexically so equivalent spellings produce the same instance key.
#[must_use]
pub fn normalize_data_root(path: &Path) -> PathBuf {
    let candidate = fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });

    let mut normalized = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Returns the 16-character lowercase hex SHA-256 key for `data_root`.
#[must_use]
pub fn instance_key(data_root: &Path) -> String {
    let normalized = normalize_data_root(data_root);
    let mut utf8 = normalized.to_string_lossy().into_owned();
    if cfg!(windows) {
        // Normalize Windows verbatim prefix (`\\?\`) and case so identical folders always hash identically.
        if let Some(stripped) = utf8.strip_prefix(r"\\?\") {
            utf8 = stripped.to_owned();
        }
        utf8 = utf8.to_lowercase();
    }
    sha256_hex(&utf8)[..16].to_owned()
}

/// Hashes an account name to 8 lowercase hex digits of SHA-256(lowercase(account)),
/// matching `src/ui_shell/win/instance_user_win.cpp`.
#[must_use]
pub fn account_hash(account_name: &str) -> String {
    sha256_hex(&account_name.to_lowercase())[..8].to_owned()
}

/// Returns the OS account identifier segment placed between the prefix and the data-dir key:
/// - On Windows: first 8 hex digits of `SHA-256(lowercase(GetUserNameW()))`, or `"0"` on failure.
/// - On Unix: numeric UID string (falling back to hashed `$USER` / `"0"`).
#[must_use]
pub fn current_account_part() -> String {
    #[cfg(windows)]
    {
        win32::current_windows_username()
            .map(|name| account_hash(&name))
            .unwrap_or_else(|| "0".to_owned())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = fs::metadata("/proc/self") {
            return meta.uid().to_string();
        }
        if let Ok(uid) = std::env::var("UID")
            && !uid.trim().is_empty()
            && uid.trim().chars().all(|c| c.is_ascii_digit())
        {
            return uid.trim().to_owned();
        }
        if let Ok(output) = std::process::Command::new("id").arg("-u").output()
            && output.status.success()
        {
            let uid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit()) {
                return uid;
            }
        }
        if let Ok(user) = std::env::var("USER")
            && !user.trim().is_empty()
        {
            return account_hash(user.trim());
        }
        "0".to_owned()
    }
    #[cfg(not(any(windows, unix)))]
    {
        "0".to_owned()
    }
}

/// Formats `<prefix>-<account_part>-<16-hex-data-root-key>`.
#[must_use]
pub fn instance_name(prefix: &str, account_part: &str, data_root: &Path) -> String {
    format!("{prefix}-{account_part}-{}", instance_key(data_root))
}

/// Configuration options for [`SingleInstanceGuard::acquire`].
#[derive(Debug, Clone)]
pub struct SingleInstanceOptions {
    pub prefix: String,
    pub lock_dir: Option<PathBuf>,
    /// Optional explicit account name (hashed via [`account_hash`]) instead of querying the OS user.
    pub account_override: Option<String>,
}

impl Default for SingleInstanceOptions {
    fn default() -> Self {
        Self {
            prefix: DEFAULT_INSTANCE_PREFIX.to_owned(),
            lock_dir: None,
            account_override: None,
        }
    }
}

/// RAII guard holding an exclusive cross-platform OS lock file for one `(account, data_dir)` pair.
#[derive(Debug)]
pub struct SingleInstanceGuard {
    file: Option<File>,
    name: String,
    lock_path: PathBuf,
}

impl SingleInstanceGuard {
    /// Attempts to acquire the exclusive single-instance lock for `data_root`.
    ///
    /// Returns `Err(PlatformError::AlreadyRunning(name))` if another instance for the same account
    /// and data directory already holds the lock.
    pub fn acquire(data_root: &Path, options: SingleInstanceOptions) -> PlatformResult<Self> {
        let prefix = if options.prefix.trim().is_empty() {
            DEFAULT_INSTANCE_PREFIX
        } else {
            options.prefix.trim()
        };
        let account_part = match &options.account_override {
            Some(account) => account_hash(account),
            None => current_account_part(),
        };
        let name = instance_name(prefix, &account_part, data_root);

        let lock_dir = options.lock_dir.unwrap_or_else(std::env::temp_dir);
        fs::create_dir_all(&lock_dir)?;
        let lock_path = lock_dir.join(format!("{name}.lock"));

        if let Ok(meta) = fs::symlink_metadata(&lock_path)
            && meta.file_type().is_symlink()
        {
            return Err(PlatformError::InvalidInput(
                "The UI instance lock is a symbolic link.".to_owned(),
            ));
        }

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;

        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(PlatformError::AlreadyRunning(name));
            }
            Err(TryLockError::Error(io_err)) => {
                return Err(PlatformError::Io(io_err));
            }
        }

        // Write holder PID metadata while holding the exclusive lock.
        let _ = file.set_len(0);
        let _ = file.seek(SeekFrom::Start(0));
        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();

        Ok(Self {
            file: Some(file),
            name,
            lock_path,
        })
    }

    #[must_use]
    pub fn instance_name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Explicitly unlocks and releases the guard.
    pub fn release(mut self) -> PlatformResult<()> {
        if let Some(file) = self.file.take() {
            file.unlock()?;
        }
        Ok(())
    }

    /// Starts a local wake-existing-window IPC server paired with this lock guard.
    pub fn start_wake_server<F>(&self, on_wake: F) -> PlatformResult<SingleInstanceServer>
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        SingleInstanceServer::bind(&self.lock_path, on_wake)
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
    }
}

// Allow the canonical invite plus its nonce and the line terminator.
const MAX_WAKE_BYTES: u64 = 4096;

fn read_wake(stream: impl std::io::Read) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let mut line = String::new();
    BufReader::new(stream.take(MAX_WAKE_BYTES))
        .read_line(&mut line)
        .ok()?;
    let message = line.strip_suffix('\n')?;
    if message.is_empty() || message.chars().any(char::is_control) {
        return None;
    }
    Some(message.to_owned())
}

/// A simultaneous launch can see the lock before the primary has bound
/// its listener. Keep a short-lived invite in memory during that interval.
pub fn notify_when_ready(
    lock_path: &Path,
    payload: &str,
    timeout: std::time::Duration,
) -> PlatformResult<bool> {
    use std::time::{Duration, Instant};
    let until = Instant::now() + timeout;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        if notify_existing_instance(lock_path, payload, left.min(Duration::from_secs(1)))? {
            return Ok(true);
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// Default wake message sent by a secondary launch to surface the existing window.
pub const WAKE_COMMAND: &str = "WAKE";

/// Longest Unix socket path every supported OS accepts. macOS allows 104 bytes and
/// Linux 108, both including the trailing NUL.
#[cfg(unix)]
const MAX_SOCKET_PATH_BYTES: usize = 103;

/// Derives the local wake IPC endpoint file path paired with `lock_path`.
///
/// A long home folder can push `<lock>.sock` over the OS limit for socket paths. The
/// socket then gets a short name, derived from the lock path so that every launch finds
/// it, in the user's runtime or temporary folder.
#[must_use]
pub fn wake_endpoint_path(lock_path: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        let beside_lock = lock_path.with_extension("sock");
        if beside_lock.as_os_str().as_bytes().len() <= MAX_SOCKET_PATH_BYTES {
            return beside_lock;
        }
        let key = sha256_hex(&lock_path.to_string_lossy());
        std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|dir| !dir.is_empty())
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join(format!("ow-wake-{}.sock", &key[..16]))
    }
    #[cfg(not(unix))]
    {
        lock_path.with_extension("wake")
    }
}

/// Local single-instance wake IPC listener that invokes a callback whenever a secondary launch
/// sends a wake signal via [`notify_existing_instance`].
pub struct SingleInstanceServer {
    endpoint_path: PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for SingleInstanceServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SingleInstanceServer")
            .field("endpoint_path", &self.endpoint_path)
            .finish_non_exhaustive()
    }
}

impl SingleInstanceServer {
    /// Binds a local wake IPC server associated with `lock_path`.
    ///
    /// - On Unix (Linux / macOS): binds a private `0600` Unix domain socket (`<lock>.sock`).
    /// - On Windows: binds a loopback TCP listener on `127.0.0.1:0` and publishes its port +
    ///   ephemeral nonce inside `<lock>.wake` for local secondary launches.
    pub fn bind<F>(lock_path: &Path, on_wake: F) -> PlatformResult<Self>
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        let endpoint_path = wake_endpoint_path(lock_path);
        if let Some(parent) = endpoint_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let callback: std::sync::Arc<dyn Fn(&str) + Send + Sync> = std::sync::Arc::new(on_wake);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            use std::os::unix::net::UnixListener;
            use std::time::Duration;

            if endpoint_path.exists() {
                let _ = fs::remove_file(&endpoint_path);
            }
            let listener = UnixListener::bind(&endpoint_path)?;
            let _ = fs::set_permissions(&endpoint_path, fs::Permissions::from_mode(0o600));
            listener.set_nonblocking(true)?;

            let stop_flag = std::sync::Arc::clone(&stop);
            let thread = std::thread::Builder::new()
                .name("ow-instance-wake".to_owned())
                .spawn(move || {
                    while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                // On macOS the accepted socket may inherit the listener's
                                // nonblocking mode. Wait for the message before acknowledging it.
                                if stream.set_nonblocking(false).is_err() {
                                    continue;
                                }
                                let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                                let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                                if let Some(message) = read_wake(&stream) {
                                    callback(&message);
                                    let _ = stream.write_all(b"OK\n");
                                    let _ = stream.flush();
                                }
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                std::thread::sleep(Duration::from_millis(15));
                            }
                            Err(_) => break,
                        }
                    }
                })
                .map_err(PlatformError::Io)?;

            Ok(Self {
                endpoint_path,
                stop,
                thread: Some(thread),
            })
        }

        #[cfg(not(unix))]
        {
            use std::net::TcpListener;
            use std::time::Duration;

            let listener = TcpListener::bind("127.0.0.1:0")?;
            let port = listener.local_addr()?.port();
            listener.set_nonblocking(true)?;
            let nonce = sha256_hex(&format!(
                "{}:{}:{port}",
                std::process::id(),
                endpoint_path.display()
            ))[..16]
                .to_owned();
            fs::write(&endpoint_path, format!("{port} {nonce}\n"))?;

            let stop_flag = std::sync::Arc::clone(&stop);
            let thread = std::thread::Builder::new()
                .name("ow-instance-wake".to_owned())
                .spawn(move || {
                    while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                // On macOS the accepted socket may inherit the listener's
                                // nonblocking mode. Wait for the message before acknowledging it.
                                if stream.set_nonblocking(false).is_err() {
                                    continue;
                                }
                                let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                                let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                                if let Some(line) = read_wake(&stream)
                                    && let Some((tok, msg)) = line.split_once(' ')
                                    && tok == nonce
                                    && !msg.is_empty()
                                {
                                    callback(msg);
                                    let _ = stream.write_all(b"OK\n");
                                    let _ = stream.flush();
                                }
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                                std::thread::sleep(Duration::from_millis(15));
                            }
                            Err(_) => break,
                        }
                    }
                })
                .map_err(PlatformError::Io)?;

            Ok(Self {
                endpoint_path,
                stop,
                thread: Some(thread),
            })
        }
    }

    #[must_use]
    pub fn endpoint_path(&self) -> &Path {
        &self.endpoint_path
    }
}

impl Drop for SingleInstanceServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.endpoint_path);
    }
}

/// Sends `payload` (e.g. [`WAKE_COMMAND`]) to an existing running instance's
/// [`SingleInstanceServer`] bound for `lock_path`.
///
/// Returns `Ok(true)` if the running instance acknowledged the wake signal, or `Ok(false)` if no
/// wake endpoint is listening.
pub fn notify_existing_instance(
    lock_path: &Path,
    payload: &str,
    timeout: std::time::Duration,
) -> PlatformResult<bool> {
    let endpoint = wake_endpoint_path(lock_path);
    if payload.is_empty()
        || payload.len() > MAX_WAKE_BYTES as usize - 18
        || payload.chars().any(char::is_control)
    {
        return Err(PlatformError::InvalidInput(
            "Invalid wake message.".to_owned(),
        ));
    }

    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::net::UnixStream;

        let mut stream = match UnixStream::connect(&endpoint) {
            Ok(s) => s,
            Err(_) => return Ok(false),
        };
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        stream.write_all(format!("{payload}\n").as_bytes())?;
        stream.flush()?;
        let mut ack = [0u8; 3];
        Ok(stream.read_exact(&mut ack).is_ok() && &ack == b"OK\n")
    }

    #[cfg(not(unix))]
    {
        use std::io::Read;
        use std::net::{SocketAddr, TcpStream};

        let Ok(meta) = fs::read_to_string(&endpoint) else {
            return Ok(false);
        };
        let Some((port_str, nonce)) = meta.trim().split_once(' ') else {
            return Ok(false);
        };
        let Ok(port) = port_str.parse::<u16>() else {
            return Ok(false);
        };
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
            return Ok(false);
        };
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        stream.write_all(format!("{nonce} {payload}\n").as_bytes())?;
        stream.flush()?;
        let mut ack = [0u8; 3];
        Ok(stream.read_exact(&mut ack).is_ok() && &ack == b"OK\n")
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;

    pub fn current_windows_username() -> Option<String> {
        let mut buf = [0u16; 257];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` has capacity `len` and `GetUserNameW` writes a NUL-terminated UTF-16 name.
        let ok = unsafe { GetUserNameW(buf.as_mut_ptr(), &mut len) };
        if ok == 0 || len == 0 {
            return None;
        }
        // `len` includes the trailing NUL character.
        let actual_len = (len as usize).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..actual_len]))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(label: &str) -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "ow-platform-single-instance-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create test temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn long_lock_paths_get_a_short_stable_wake_socket() {
        let short = Path::new("/home/a/locks/ui.lock");
        assert_eq!(
            wake_endpoint_path(short),
            Path::new("/home/a/locks/ui.sock")
        );

        let long = PathBuf::from(format!("/Users/{}/locks/ui.lock", "a".repeat(120)));
        let other = PathBuf::from(format!("/Users/{}/locks/ui.lock", "b".repeat(120)));
        let socket = wake_endpoint_path(&long);
        assert!(socket.as_os_str().len() <= MAX_SOCKET_PATH_BYTES);
        assert_eq!(socket, wake_endpoint_path(&long));
        assert_ne!(socket, wake_endpoint_path(&other));
    }

    #[test]
    fn instance_name_carries_account_between_prefix_and_16_hex_key() {
        let dir = TestTempDir::new("naming");
        let acc = account_hash("Alice");
        assert_eq!(acc.len(), 8);
        assert_eq!(acc, account_hash("alice"));

        let name = instance_name("openwhisper-ui", &acc, dir.path());
        let parts: Vec<&str> = name.split('-').collect();
        // `openwhisper` - `ui` - `<8-hex-account>` - `<16-hex-key>`
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[2], acc);
        assert_eq!(parts[3].len(), 16);
        assert!(parts[3].chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn same_account_and_data_dir_excludes_second_instance_until_released() {
        let lock_dir = TestTempDir::new("same-acct-locks");
        let data_dir = TestTempDir::new("same-acct-data");

        let opts = || SingleInstanceOptions {
            prefix: "openwhisper-ui".to_owned(),
            lock_dir: Some(lock_dir.path().to_path_buf()),
            account_override: Some("alice".to_owned()),
        };

        let first = SingleInstanceGuard::acquire(data_dir.path(), opts())
            .expect("first acquire should succeed");
        assert!(first.lock_path().exists());

        let second = SingleInstanceGuard::acquire(data_dir.path(), opts());
        assert!(matches!(second, Err(PlatformError::AlreadyRunning(_))));

        // Dropping the first guard unlocks immediately so another launch succeeds.
        drop(first);
        let third = SingleInstanceGuard::acquire(data_dir.path(), opts())
            .expect("acquire after drop should succeed");
        third.release().expect("explicit release");
    }

    #[test]
    fn distinct_accounts_sharing_one_data_dir_do_not_collide() {
        let lock_dir = TestTempDir::new("multi-acct-locks");
        let data_dir = TestTempDir::new("multi-acct-data");

        let alice = SingleInstanceGuard::acquire(
            data_dir.path(),
            SingleInstanceOptions {
                prefix: "openwhisper-ui".to_owned(),
                lock_dir: Some(lock_dir.path().to_path_buf()),
                account_override: Some("alice".to_owned()),
            },
        )
        .expect("alice acquire");

        let bob = SingleInstanceGuard::acquire(
            data_dir.path(),
            SingleInstanceOptions {
                prefix: "openwhisper-ui".to_owned(),
                lock_dir: Some(lock_dir.path().to_path_buf()),
                account_override: Some("bob".to_owned()),
            },
        )
        .expect("bob acquire on same data dir must not collide");

        assert_ne!(alice.instance_name(), bob.instance_name());
        assert_ne!(alice.lock_path(), bob.lock_path());
    }

    #[test]
    fn same_account_with_distinct_data_dirs_do_not_collide() {
        let lock_dir = TestTempDir::new("multi-dir-locks");
        let data_a = TestTempDir::new("multi-dir-a");
        let data_b = TestTempDir::new("multi-dir-b");

        let opts = || SingleInstanceOptions {
            prefix: "openwhisper-ui".to_owned(),
            lock_dir: Some(lock_dir.path().to_path_buf()),
            account_override: Some("alice".to_owned()),
        };

        let guard_a = SingleInstanceGuard::acquire(data_a.path(), opts()).expect("dir A");
        let guard_b = SingleInstanceGuard::acquire(data_b.path(), opts()).expect("dir B");
        assert_ne!(guard_a.instance_name(), guard_b.instance_name());
    }

    #[test]
    fn wake_requires_a_complete_bounded_message() {
        assert_eq!(read_wake(b"WAKE\n".as_slice()).as_deref(), Some("WAKE"));
        assert!(read_wake(b"partial".as_slice()).is_none());
        assert!(read_wake(b"\n".as_slice()).is_none());
        let long = format!("{}\n", "x".repeat(MAX_WAKE_BYTES as usize));
        assert!(read_wake(long.as_bytes()).is_none());
    }

    #[test]
    fn current_account_part_is_non_empty_and_deterministic() {
        let a = current_account_part();
        let b = current_account_part();
        assert!(!a.is_empty());
        assert_eq!(a, b);
    }

    #[test]
    fn wake_ipc_server_receives_notification_from_secondary_launch_and_cleans_up() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        let lock_dir = TestTempDir::new("wake-ipc-locks");
        let data_dir = TestTempDir::new("wake-ipc-data");
        let opts = SingleInstanceOptions {
            prefix: "openwhisper-ui".to_owned(),
            lock_dir: Some(lock_dir.path().to_path_buf()),
            account_override: Some("alice".to_owned()),
        };

        let guard = SingleInstanceGuard::acquire(data_dir.path(), opts).expect("acquire");
        let lock_path = guard.lock_path().to_path_buf();

        // No server listening yet -> returns Ok(false).
        assert!(
            !notify_existing_instance(&lock_path, WAKE_COMMAND, Duration::from_millis(200))
                .unwrap()
        );

        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let recv_cb = Arc::clone(&received);
        let server = guard
            .start_wake_server(move |msg| {
                recv_cb.lock().expect("lock received").push(msg.to_owned());
            })
            .expect("bind wake server");
        let endpoint = server.endpoint_path().to_path_buf();
        assert!(endpoint.exists());

        // A secondary launch can connect before its first write. Some Unix
        // kernels inherit O_NONBLOCK from the listening socket on accept.
        #[cfg(unix)]
        {
            use std::io::Read;
            let mut slow = std::os::unix::net::UnixStream::connect(&endpoint).unwrap();
            slow.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            std::thread::sleep(Duration::from_millis(60));
            slow.write_all(b"delayed").unwrap();
            std::thread::sleep(Duration::from_millis(20));
            slow.write_all(b" message\n").unwrap();
            let mut ack = [0u8; 3];
            slow.read_exact(&mut ack).unwrap();
            assert_eq!(&ack, b"OK\n");
            assert_eq!(
                received.lock().unwrap().pop().as_deref(),
                Some("delayed message")
            );
        }
        assert!(
            notify_existing_instance(&lock_path, "invalid\nWAKE", Duration::from_secs(1)).is_err()
        );

        let woken =
            notify_existing_instance(&lock_path, "WAKE:show-main", Duration::from_millis(500))
                .expect("notify");
        assert!(woken);

        // A successful acknowledgement guarantees delivery.
        assert_eq!(
            received.lock().expect("lock").as_slice(),
            &["WAKE:show-main".to_owned()]
        );

        drop(server);
        assert!(!endpoint.exists());
    }
}
