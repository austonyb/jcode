//! Hopsoft-specific customizations and features.
//!
//! This module contains all hopsoft fork-specific code that extends jcode's
//! functionality. By grouping these features here, we minimize merge conflicts
//! when syncing with upstream master.

pub mod app_ext;
pub mod file_picker;
pub(crate) mod tool_call_expansion;

// Re-export commonly used items for convenience
pub use app_ext::FilePickerExtension;
pub use file_picker::FilePickerState;
