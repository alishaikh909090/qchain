//! Crash injection for the storage tests (`tests/storage_crash.py`). Built with the `failpoints`
//! feature, `QCHAIN_FAILPOINT=<name>` makes the process run `before` and then abort at that point,
//! as a power cut or a kill would stop it. Without the feature `hit` does nothing (release builds).

#[allow(unused_variables)]
pub fn hit(name: &str, before: impl FnOnce()) {
    #[cfg(feature = "failpoints")]
    if std::env::var("QCHAIN_FAILPOINT").ok().as_deref() == Some(name) {
        before();
        eprintln!("FAILPOINT {name}: aborting");
        std::process::abort();
    }
}
