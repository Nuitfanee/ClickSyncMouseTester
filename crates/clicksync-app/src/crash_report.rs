//! Persist the first Rust panic before a window callback can abort the process.
use std::{
    backtrace::Backtrace,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

pub(crate) fn install() {
    let path = clicksync_app::product::Settings::path()
        .with_file_name("diagnostics")
        .join("last-panic.txt");
    install_at(path);
}

fn install_at(path: PathBuf) {
    let previous = std::panic::take_hook();
    let reported = AtomicBool::new(false);
    std::panic::set_hook(Box::new(move |info| {
        // A second panic at the non-unwinding Win32 boundary must not replace
        // the original location. No work is done on normal capture/UI paths.
        if !reported.swap(true, Ordering::Relaxed) {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut file) = std::fs::File::create(&path) {
                let _ = writeln!(
                    file,
                    "ClickSync {}\nexe: {:?}\npid: {}\ntime: {:?}\nthread: {:?}\n{info}",
                    env!("CARGO_PKG_VERSION"),
                    std::env::current_exe(),
                    std::process::id(),
                    std::time::SystemTime::now(),
                    std::thread::current()
                );
                // Save the panic location even if stack resolution fails.
                let _ = file.flush();
                let _ = writeln!(file, "{}", Backtrace::force_capture());
                let _ = file.flush();
            }
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_panic_child() {
        let Some(path) = std::env::var_os("CLICKSYNC_PANIC_TEST_PATH") else {
            return;
        };
        install_at(path.into());
        panic!("isolated panic logging check");
    }

    #[test]
    fn child_panic_keeps_original_location_and_failure_status() {
        let path = std::env::temp_dir().join(format!("clicksync-panic-{}.txt", std::process::id()));
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_report::tests::isolated_panic_child",
                "--nocapture",
            ])
            .env("CLICKSYNC_PANIC_TEST_PATH", &path)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let report = std::fs::read_to_string(&path).unwrap();
        assert!(report.contains("isolated panic logging check"));
        assert!(report.contains("crash_report.rs:"));
        assert!(report.contains("thread:"));
        std::fs::remove_file(path).unwrap();
    }
}
