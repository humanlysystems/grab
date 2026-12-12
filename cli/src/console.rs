//! Escape-code support of the terminal that stderr is attached to.
//!
//! Live mode (spec §8.4) moves the cursor and paints colour with escape codes.
//! Windows consoles act on those codes only after a program turns on
//! virtual-terminal processing for its handle; until then they print them as
//! text, such as `←[2K`.

/// Turns on virtual-terminal processing for stderr's Windows console and
/// returns whether the console now acts on escape codes. Returns false only
/// when stderr is a console that refuses the mode (consoles older than
/// Windows 10), so the caller falls back to line mode.
#[cfg(windows)]
pub fn stderr_accepts_escape_codes() -> bool {
    use windows_sys::Win32::System::Console::{
        CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle,
        STD_ERROR_HANDLE, SetConsoleMode,
    };

    // SAFETY: GetStdHandle takes no pointers. GetConsoleMode writes one u32
    // through a pointer to a live local. SetConsoleMode takes the handle and
    // a mode by value. No call keeps a reference past its return.
    unsafe {
        let handle = GetStdHandle(STD_ERROR_HANDLE);
        let mut mode: CONSOLE_MODE = 0;
        // The caller has already seen that stderr is a terminal. When it is a
        // terminal but not a console, it is a pseudo-terminal such as
        // mintty's (Git Bash), which reads escape codes itself.
        if GetConsoleMode(handle, &mut mode) == 0 {
            return true;
        }
        mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
            || SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

/// Terminals on macOS and Linux read escape codes without any setup.
#[cfg(not(windows))]
pub fn stderr_accepts_escape_codes() -> bool {
    true
}
