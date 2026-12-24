mod apply;
mod backend;
mod metadata;
pub(crate) mod pixiv_protocol;
mod scanner;
mod sources;
mod thumbnails;
mod video;
mod watcher;
mod we;

pub use backend::WindowsBackend;
pub(in crate::infrastructure) use sources::pixiv_exchange_code;
pub use video::shutdown_global_video_player as shutdown_video_wallpaper;
