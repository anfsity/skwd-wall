mod catalog;
mod http;
mod wallhaven;

pub(super) use catalog::{download as download_catalog, list as list_catalog};
pub(super) use http::{RemoteMediaWorkers, handle_preview, require_source};
pub(super) use wallhaven::{
    collections as wallhaven_collections, download as wallhaven_download,
    search as wallhaven_search,
};
