//! The file under the database: redb's own file backend, with additions that change no byte of it.
//!
//! - On Windows the file is marked sparse (`QCHAIN_DB_SPARSE=0`: not). redb doubles the file when it is
//!   full and then writes anywhere in it. NTFS fills everything between the last byte ever written and a
//!   new write with zeros first, on disk, while the write waits; in a sparse file it does not have to.
//! - On Windows the file is synced through a second handle. The system runs one operation at a time per
//!   handle, so on one handle every read waits for a sync in progress (measured on a laptop: a read of
//!   7.1 s during a sync of 7.3 s). A sync covers the whole file, whichever handle wrote to it.
//! - Counters of the time spent in each kind of file operation, for benchmarks (`stats`).
use redb::backends::FileBackend;
use redb::{BackendError, StorageBackend};
use std::fs::File;
use std::ops::Bound;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, RwLock};
use std::time::Instant;

/// Calls, bytes, total and slowest time of one kind of operation, over every database in the process.
#[derive(Default)]
struct Op {
    calls: AtomicU64,
    bytes: AtomicU64,
    ns: AtomicU64,
    max_ns: AtomicU64,
}
impl Op {
    const fn new() -> Op {
        Op {
            calls: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            ns: AtomicU64::new(0),
            max_ns: AtomicU64::new(0),
        }
    }
    fn time<T>(&self, bytes: usize, f: impl FnOnce() -> T) -> T {
        let t = Instant::now();
        let r = f();
        let ns = t.elapsed().as_nanos() as u64;
        self.calls.fetch_add(1, Relaxed);
        self.bytes.fetch_add(bytes as u64, Relaxed);
        self.ns.fetch_add(ns, Relaxed);
        self.max_ns.fetch_max(ns, Relaxed);
        r
    }
    fn take(&self) -> OpStats {
        OpStats {
            calls: self.calls.swap(0, Relaxed),
            bytes: self.bytes.swap(0, Relaxed),
            ms: self.ns.swap(0, Relaxed) as f64 / 1e6,
            max_ms: self.max_ns.swap(0, Relaxed) as f64 / 1e6,
        }
    }
}
static READ: Op = Op::new();
static WRITE: Op = Op::new();
static GROW: Op = Op::new();
static SYNC: Op = Op::new();

#[derive(Clone, Copy, Debug)]
pub struct OpStats {
    pub calls: u64,
    pub bytes: u64,
    pub ms: f64,
    pub max_ms: f64,
}
impl std::fmt::Display for OpStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x", self.calls)?;
        if self.bytes > 0 {
            write!(f, " {:.1} MB", self.bytes as f64 / 1e6)?;
        }
        write!(f, " {:.1} ms (slowest {:.1})", self.ms, self.max_ms)
    }
}

/// Reads, writes, growths and syncs since the last call.
pub fn stats() -> [(&'static str, OpStats); 4] {
    [
        ("read", READ.take()),
        ("write", WRITE.take()),
        ("grow", GROW.take()),
        ("sync", SYNC.take()),
    ]
}

#[derive(Debug)]
pub struct DbFile {
    file: FileBackend,
    sync: Option<File>,
}

impl DbFile {
    /// Open or create it.
    pub fn open(path: &Path) -> std::io::Result<DbFile> {
        let open = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
        };
        let f = open()?;
        if cfg!(windows) && std::env::var("QCHAIN_DB_SPARSE").as_deref() != Ok("0") {
            // a file system without sparse files (FAT) refuses; the file then works as before
            let _ = set_sparse(&f);
        }
        Ok(DbFile {
            file: FileBackend::new(f),
            sync: if cfg!(windows) { Some(open()?) } else { None },
        })
    }
}

/// A handle to sync `f`, the file at `path`, from another thread while `f` is in use.
pub fn sync_handle(f: &File, path: &Path) -> std::io::Result<File> {
    match cfg!(windows) {
        true => std::fs::OpenOptions::new().write(true).open(path),
        // elsewhere a copy of the same handle: it does not hold up others, and it is sure to see an
        // earlier write error, which a new one may not
        false => f.try_clone(),
    }
}

#[cfg(windows)]
fn set_sparse(f: &File) -> std::io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DeviceIoControl(
            device: *mut c_void,
            code: u32,
            input: *const c_void,
            input_len: u32,
            output: *mut c_void,
            output_len: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
    let mut n = 0u32;
    // SAFETY: the handle is open for as long as `f` is borrowed; no input or output buffer is given
    // (without one, FSCTL_SET_SPARSE sets the flag), and `n` lives through the call.
    let ok = unsafe {
        DeviceIoControl(
            f.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut n,
            std::ptr::null_mut(),
        )
    };
    match ok {
        0 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}
#[cfg(not(windows))]
fn set_sparse(_: &File) -> std::io::Result<()> {
    Ok(())
}

impl StorageBackend for DbFile {
    fn len(&self) -> Result<u64, BackendError> {
        self.file.len()
    }
    fn read(&self, off: u64, out: &mut [u8]) -> Result<(), BackendError> {
        READ.time(out.len(), || self.file.read(off, out))
    }
    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        GROW.time(0, || self.file.set_len(len))
    }
    fn sync_data(&self) -> Result<(), BackendError> {
        SYNC.time(0, || match &self.sync {
            Some(f) => f.sync_data().map_err(BackendError::from),
            None => self.file.sync_data(),
        })
    }
    fn write(&self, off: u64, data: &[u8]) -> Result<(), BackendError> {
        WRITE.time(data.len(), || self.file.write(off, data))
    }
    fn close(&self) -> Result<(), BackendError> {
        self.file.close()
    }
    fn try_lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<bool, BackendError> {
        self.file.try_lock_range(a, b)
    }
    fn try_lock_shared_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<bool, BackendError> {
        self.file.try_lock_shared_range(a, b)
    }
    fn lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<(), BackendError> {
        self.file.lock_range(a, b)
    }
    fn lock_shared_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<(), BackendError> {
        self.file.lock_shared_range(a, b)
    }
    fn unlock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<(), BackendError> {
        self.file.unlock_range(a, b)
    }
    fn query_lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<bool, BackendError> {
        self.file.query_lock_range(a, b)
    }
}

/// The same file, which its owner can close under the database: afterwards every use of it is an error, and the file is free for others.
/// For a database that is broken and must not be closed the usual way (`StateFile::give_up`).
#[derive(Clone, Debug)]
pub struct Closable(Arc<RwLock<Option<DbFile>>>);
impl Closable {
    pub fn new(f: DbFile) -> Closable {
        Closable(Arc::new(RwLock::new(Some(f))))
    }
    pub fn close_now(&self) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
    fn with<T>(
        &self,
        f: impl FnOnce(&DbFile) -> Result<T, BackendError>,
    ) -> Result<T, BackendError> {
        match &*self.0.read().unwrap_or_else(|e| e.into_inner()) {
            Some(x) => f(x),
            None => Err(std::io::Error::other("the file was closed").into()),
        }
    }
}
impl StorageBackend for Closable {
    fn len(&self) -> Result<u64, BackendError> {
        self.with(|f| f.len())
    }
    fn read(&self, off: u64, out: &mut [u8]) -> Result<(), BackendError> {
        self.with(|f| f.read(off, out))
    }
    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        self.with(|f| f.set_len(len))
    }
    fn sync_data(&self) -> Result<(), BackendError> {
        self.with(|f| f.sync_data())
    }
    fn write(&self, off: u64, data: &[u8]) -> Result<(), BackendError> {
        self.with(|f| f.write(off, data))
    }
    fn close(&self) -> Result<(), BackendError> {
        self.with(|f| f.close())
    }
    fn try_lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<bool, BackendError> {
        self.with(|f| f.try_lock_range(a, b))
    }
    fn try_lock_shared_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<bool, BackendError> {
        self.with(|f| f.try_lock_shared_range(a, b))
    }
    fn lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<(), BackendError> {
        self.with(|f| f.lock_range(a, b))
    }
    fn lock_shared_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<(), BackendError> {
        self.with(|f| f.lock_shared_range(a, b))
    }
    fn unlock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<(), BackendError> {
        self.with(|f| f.unlock_range(a, b))
    }
    fn query_lock_range(&self, a: Bound<u64>, b: Bound<u64>) -> Result<bool, BackendError> {
        self.with(|f| f.query_lock_range(a, b))
    }
}
