mod apply;
mod backend;
mod metadata;
mod scanner;
mod thumbnails;
mod video;
mod watcher;

pub use backend::WindowsBackend;
pub use video::shutdown_global_video_player as shutdown_video_wallpaper;
