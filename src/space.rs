//! Free disk space where a node keeps its files. A full disk is not dangerous (every write is checked, the
//! node stops with exit code 74 and what is stored stays right; tests/disk_full.sh), but the validator is
//! then offline and can be jailed, so its operator should hear of it before.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Below this many free bytes the node warns.
pub const LOW: u64 = 2 << 30;
const LOOK_EVERY: Duration = Duration::from_secs(30);
const WARN_EVERY: Duration = Duration::from_secs(600);

/// Bytes this process may still write on the disk that holds `dir`; `None` if the system does not say.
#[cfg(unix)]
pub fn free(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let p = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `p` ends in a zero byte and `s` is large enough for what the call writes; it is only read
    // when the call reports success. All zeros is a valid `statvfs` as well.
    let s = unsafe {
        if libc::statvfs(p.as_ptr(), s.as_mut_ptr()) != 0 {
            return None;
        }
        s.assume_init()
    };
    // the field types differ between systems
    #[allow(clippy::unnecessary_cast)]
    (s.f_bavail as u64).checked_mul(s.f_frsize as u64)
}

#[cfg(windows)]
pub fn free(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let p: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut n = 0u64;
    // SAFETY: `p` ends in a zero and `n` lives through the call; the other results may be null
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            p.as_ptr(),
            &mut n,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(n)
}

#[cfg(not(any(unix, windows)))]
pub fn free(_: &Path) -> Option<u64> {
    None
}

/// Looks now and then, and says when to warn.
pub struct Watch {
    dir: PathBuf,
    looked: Option<Instant>,
    warned: Option<Instant>,
    /// as of the last look
    pub free: Option<u64>,
}

impl Watch {
    pub fn new(dir: &Path) -> Watch {
        Watch {
            dir: dir.into(),
            looked: None,
            warned: None,
            free: None,
        }
    }
    /// `Some(warning)` when the operator should be told: at once when space gets low, then every 10 minutes.
    pub fn look(&mut self, now: Instant) -> Option<String> {
        if self.looked.is_some_and(|t| now - t < LOOK_EVERY) {
            return None;
        }
        self.looked = Some(now);
        self.free = free(&self.dir);
        self.judge(now)
    }
    fn judge(&mut self, now: Instant) -> Option<String> {
        let left = self.free?;
        if left >= LOW {
            self.warned = None;
            return None;
        }
        if self.warned.is_some_and(|t| now - t < WARN_EVERY) {
            return None;
        }
        self.warned = Some(now);
        Some(format!(
            "WARNING: only {} MiB free on the disk of {}. When it is full this node stops (exit 74) and is \
             offline until there is space; what it has stored stays intact",
            left >> 20,
            self.dir.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_is_read_and_warned_about() {
        let dir = std::env::temp_dir();
        assert!(free(&dir).unwrap() > 0);
        assert_eq!(free(&dir.join("no such directory")), None);
        let t = Instant::now();
        let mut w = Watch::new(&dir);
        w.look(t);
        assert!(w.free.unwrap() > 0);
        let mut at = |free, after| {
            w.free = free;
            w.judge(t + Duration::from_secs(after)).is_some()
        };
        assert!(!at(Some(LOW), 0)); // enough
        assert!(at(Some(LOW - 1), 0)); // low: at once
        assert!(!at(Some(5), 599)); // not again yet
        assert!(at(Some(5), 600)); // again
        assert!(!at(Some(LOW), 601)); // space was made
        assert!(at(Some(5), 602)); // and is gone again: at once
        assert!(!at(None, 5000)); // not known: nothing to say
    }
}
