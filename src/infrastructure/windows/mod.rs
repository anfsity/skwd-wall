mod apply;
mod backend;
mod metadata;
mod scanner;
mod sources;
mod thumbnails;
mod video;
mod watcher;
mod we;

pub use backend::WindowsBackend;
pub use video::shutdown_global_video_player as shutdown_video_wallpaper;
