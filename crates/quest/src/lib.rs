//! OrbitDesk OpenXR client. A minimal NativeActivity opens the shared Android panel.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]
mod alignment;
#[cfg(target_os = "android")]
mod android;
#[cfg(all(target_os = "android", feature = "stream-lab"))]
pub use android::run_lab;
mod board;
mod codec;
mod gesture;
mod net;
mod optical;
#[cfg(feature = "stream-lab")]
pub use optical::sweep::run_hand_lab;
mod reprojection;
mod room;
mod stereo;
mod turn;
#[cfg(not(target_os = "android"))]
pub use net::{Network, Stage};
