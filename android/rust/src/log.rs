//! What the Rust side logs goes where Android keeps its logs (`adb logcat -s Vinile`).

use std::sync::Once;

#[cfg(target_os = "android")]
mod to {
    use std::ffi::{CString, c_char, c_int};
    use std::io;

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    pub struct Log;

    impl io::Write for Log {
        /// (The formatter writes a line at a time.)
        fn write(&mut self, line: &[u8]) -> io::Result<usize> {
            if let Ok(text) = CString::new(line.trim_ascii_end()) {
                const INFO: c_int = 4;
                // SAFETY: both texts end in a NUL, and it only reads them.
                unsafe { __android_log_write(INFO, c"Vinile".as_ptr(), text.as_ptr()) };
            }
            Ok(line.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(target_os = "android")]
use to::Log;

#[cfg(not(target_os = "android"))]
use std::io::stderr;

pub fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let b = tracing_subscriber::fmt().with_ansi(false).without_time().with_max_level(tracing::Level::INFO);
        #[cfg(target_os = "android")]
        let did = b.with_writer(|| Log).try_init();
        #[cfg(not(target_os = "android"))]
        let did = b.with_writer(stderr).try_init();
        // (Something else may log already, in a test.)
        drop(did);
    });
}
