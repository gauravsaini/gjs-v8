//! GJS-V8 Rust Runtime Manager.

pub mod builtins;
pub mod cdp_server;
pub mod manager;
pub mod resolver;

pub use manager::{find_adapter_path, read_proc_rss_kb, GjsRuntimeManager, RuntimeOptions, SelectedEngine};
pub use resolver::{resolve_specifier, ResolvedTarget};
