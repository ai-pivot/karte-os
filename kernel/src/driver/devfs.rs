//! Minimal device filesystem for built-in character devices.
//!
//! Device paths are matched under /dev — both "/dev/null" and the
//! slash-stripped "dev/null" form produced by `resolve_path`.
//!
//! `/dev/urandom` is NOT handled here: it has its own `FdType::Urandom`
//! generator path (needed by SQLite/Go). Unknown `/dev/*` paths still fall
//! through to the legacy pseudo-file handling.

/// Built-in character device kinds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CharDevKind {
    /// /dev/null — reads return EOF, writes are discarded.
    Null,
    /// /dev/zero — reads return zero bytes, writes are discarded.
    Zero,
    /// /dev/tty — the controlling terminal (tty read / console write).
    Tty,
}

impl CharDevKind {
    /// Canonical name recorded in the fd table.
    pub fn name(&self) -> &'static str {
        match self {
            CharDevKind::Null => "/dev/null",
            CharDevKind::Zero => "/dev/zero",
            CharDevKind::Tty => "/dev/tty",
        }
    }
}

/// Resolve a device path to a built-in character device kind.
pub fn lookup(path: &str) -> Option<CharDevKind> {
    match path.trim_start_matches('/') {
        "dev/null" => Some(CharDevKind::Null),
        "dev/zero" => Some(CharDevKind::Zero),
        "dev/tty" => Some(CharDevKind::Tty),
        _ => None,
    }
}

#[cfg(feature = "test_mode")]
pub fn run_tests() {
    use crate::test::run_test;

    run_test("devfs_lookup_char_devices", || {
        lookup("/dev/null") == Some(CharDevKind::Null)
            && lookup("dev/null") == Some(CharDevKind::Null)
            && lookup("/dev/zero") == Some(CharDevKind::Zero)
            && lookup("dev/tty") == Some(CharDevKind::Tty)
            && lookup("/dev/nope").is_none()
            && lookup("/dev/nullx").is_none()
            && lookup("devnull").is_none()
    });
}
