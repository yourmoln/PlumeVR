//! PlumeVR Windows host.
pub const VERSION: &str = "20.14.1";
mod api;
mod art;
pub mod desktop;
mod drawing;
pub mod host;
pub mod integrity;
pub mod locale;
mod manual;
mod panel;
#[cfg(test)]
#[path = "../boot/plume_boot.rs"]
mod plume_boot;
#[cfg(feature = "preview")]
pub mod preview;
pub mod samples;
mod storage;
