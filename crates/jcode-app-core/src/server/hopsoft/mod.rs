//! Hopsoft fork extensions for the jcode-app-core server.
//!
//! HOPSOFT: All hopsoft-owned server code lives here to minimize merge
//! conflicts with upstream. Shared files keep only marked integration points
//! (`// HOPSOFT:`).

pub(crate) mod nested_swarm;
pub(crate) mod project_models;
pub(crate) mod swarm_waiting;
