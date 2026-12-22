#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod crash_report;

fn main() {
    crash_report::install();
    if let Err(error) = clicksync_app::ui::run() {
        eprintln!("ClickSync failed: {error}");
        std::process::exit(1);
    }
}
