#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod audio;
mod brand;
mod flow;
mod instance;
mod pcvr;
mod server;
mod steam;
mod tools;
mod ui;
mod usb;
mod video;
mod windows;
fn main() -> eframe::Result<()> {
    windows::set_dpi();
    let route = instance::Route::from_arg(
        &std::env::args_os()
            .nth(1)
            .unwrap_or_default()
            .to_string_lossy(),
    );
    let Some(instance) =
        instance::Instance::open(route).map_err(|e| eframe::Error::AppCreation(Box::new(e)))?
    else {
        return Ok(());
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("orbit-link")
        .enable_all()
        .build()
        .expect("Tokio runtime");
    let handle = runtime.handle().clone();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200., 790.])
            .with_min_inner_size([875., 620.])
            .with_icon(ui::icon()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "OrbitDesk",
        options,
        Box::new(move |cc| {
            Ok(Box::new(ui::Desk::new(
                &cc.egui_ctx,
                handle,
                instance,
                route,
            )))
        }),
    );
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    result
}
