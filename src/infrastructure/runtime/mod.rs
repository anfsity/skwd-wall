mod debug;
mod desktop;
mod frame_clock;
mod wake;

#[cfg_attr(not(target_os = "linux"), allow(unused_imports))]
pub use debug::{debug, set_debug};
pub use desktop::{PROFILE_COMMAND, is_niri, startup_panel, startup_profile};
pub use frame_clock::FrameClock;
#[cfg_attr(not(target_os = "linux"), allow(unused_imports))]
pub use wake::{Reply, Wake};
