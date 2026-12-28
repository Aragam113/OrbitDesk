//! Standalone measurement executable. No Activity, OpenXR, inputs, microphone or projection.
#[cfg(target_os = "android")]
fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?
        .block_on(orbit_quest::run_lab())
}
#[cfg(not(target_os = "android"))]
fn main() {
    eprintln!("This example requires a connected Android headset.");
}
