//! Finds, starts, supervises and stops a browser engine on this machine. `periscope-engined` runs it as the
//! PID 1 of a container; `periscope-test` starts a local Chromium with it and needs no server.

pub mod find;
pub mod launch;
pub mod process;
pub mod supervisor;

pub use find::{find_chromium, Lookup, NotFound};
pub use process::{start_chromium, Running, StartError, StartOptions};
