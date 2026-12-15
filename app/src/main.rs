#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod backend;
mod discover;
mod export;
mod lut3d;
mod motion;
mod osv;
mod playback;
mod project;
mod projection;
mod timeline;
mod tracking;
mod viewer;
mod waveform;

fn install_crash_log() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let log_path = std::env::temp_dir().join("reversedji-crash.log");
        let _ = std::fs::write(&log_path, format!("ReverseDJI panic: {info}\n"));
        default_hook(info);
    }));
}

fn main() -> eframe::Result<()> {
    install_crash_log();
    let source = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    eframe::run_native(
        "ReverseDJI",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_inner_size([1340.0, 805.0])
                .with_min_inner_size([760.0, 510.0]),
            ..Default::default()
        },
        Box::new(move |context| Ok(Box::new(viewer::Viewer::new(&context.egui_ctx, source)))),
    )
}
