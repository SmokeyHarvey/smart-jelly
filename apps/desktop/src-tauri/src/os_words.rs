//! Words that differ between a Mac and a PC, in one place, so the same
//! sentence reads right on both.

/// "this Mac" or "this PC".
pub const fn here() -> &'static str {
    if cfg!(windows) { "this PC" } else { "this Mac" }
}

/// "your Mac" or "your PC".
pub const fn yours() -> &'static str {
    if cfg!(windows) { "your PC" } else { "your Mac" }
}

/// A piece of text that differs: the Mac's first, then the PC's. It is
/// the one literal for this system, so it also works in a `const` and
/// inside `concat!`, where the words above cannot be used.
#[cfg(not(windows))]
macro_rules! by_os {
    ($mac:literal, $pc:literal $(,)?) => {
        $mac
    };
}
#[cfg(windows)]
macro_rules! by_os {
    ($mac:literal, $pc:literal $(,)?) => {
        $pc
    };
}
pub(crate) use by_os;
