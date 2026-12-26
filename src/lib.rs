//! reel: desktop integration for apps that mise installs from reel-registry. See docs/DESIGN.md §8.

pub mod cli;
pub mod command;
pub mod confine;
pub mod deb;
pub mod desktop_file;
pub mod doctor;
pub mod engine;
pub mod fsutil;
pub mod list;
pub mod mise;
pub mod paths;
pub mod platform;
pub mod registry;
pub mod setup;
pub mod sidecar;
pub mod state;
pub mod sync;
pub mod version;
