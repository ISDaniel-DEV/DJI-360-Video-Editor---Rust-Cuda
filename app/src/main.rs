#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod backend;
mod export;
mod motion;
mod osv;
mod playback;
mod projection;
mod tracking;
mod viewer;

fn main() -> eframe::Result<()> {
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
