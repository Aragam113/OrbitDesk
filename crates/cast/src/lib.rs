//! Android background sender and embeddable Windows receiver. No OpenXR session required.
#[cfg(target_os = "android")]
mod android;
#[cfg(windows)]
pub mod output;
#[cfg(any(target_os = "android", test))]
mod sender;
#[cfg(windows)]
pub mod viewer;
