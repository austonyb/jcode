//! Hopsoft-specific extensions to the App struct.
//!
//! This module provides extension methods that can be implemented on App
//! without modifying the core App struct definition. This minimizes merge
//! conflicts when syncing with upstream.

use super::super::App;
use super::file_picker::FilePickerState;
use anyhow::Result;
use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::Frame;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Extension trait for hopsoft file picker functionality.
pub trait FilePickerExtension {
    /// Toggle the file picker overlay visibility.
    async fn toggle_file_picker(&mut self) -> Result<()>;

    /// Handle file picker keyboard input. Only called when the picker is
    /// visible; the caller consumes the key regardless of outcome.
    async fn handle_file_picker_input(&mut self, key: KeyCode, mods: KeyModifiers) -> Result<()>;

    /// Insert text at cursor position in input buffer.
    fn insert_at_cursor(&mut self, text: &str);

    /// Render the file picker overlay if visible.
    ///
    /// Sync because draw closures cannot await; skips the frame if the
    /// picker lock is contended rather than blocking the draw loop.
    fn render_file_picker(&self, frame: &mut Frame<'_>);
}

impl FilePickerExtension for App {
    async fn toggle_file_picker(&mut self) -> Result<()> {
        let mut file_picker = self.file_picker.write().await;

        if file_picker.visible {
            file_picker.visible = false;
        } else {
            // Populate lazily (expensive filesystem walk), but always reset the
            // query, selection, and scroll so every open starts fresh instead
            // of resuming the previous session's filter. Reset runs after
            // populate so its rebuilt `filtered` reflects the current file list.
            if file_picker.is_empty() {
                let working_dir = self.session.working_dir.clone();
                drop(file_picker);

                let mut fp = self.file_picker.write().await;
                fp.populate_files(working_dir.as_deref().map(Path::new))
                    .await?;
                fp.reset();
                fp.visible = true;
            } else {
                file_picker.reset();
                file_picker.visible = true;
            }
        }

        Ok(())
    }

    async fn handle_file_picker_input(&mut self, key: KeyCode, mods: KeyModifiers) -> Result<()> {
        let mut file_picker = self.file_picker.write().await;

        if !file_picker.visible {
            return Ok(());
        }

        if file_picker.handle_key(key, mods) {
            file_picker.visible = false;

            if key == KeyCode::Enter
                && let Some(insert_text) = file_picker.selected_insert_text()
            {
                let insert_text = insert_text.to_owned();
                drop(file_picker);
                // Insert the bare path: nothing downstream interprets an "@"
                // prefix, so it was pure noise in the prompt text.
                self.insert_at_cursor(&insert_text);
            }
        }

        Ok(())
    }

    fn insert_at_cursor(&mut self, text: &str) {
        // Delegate to the canonical insertion path so picker insertions get
        // undo state, scroll-follow, and tab-completion reset for free.
        super::super::input::insert_input_text(self, text);
    }

    fn render_file_picker(&self, frame: &mut Frame<'_>) {
        let Ok(file_picker) = self.file_picker.try_read() else {
            return;
        };

        if file_picker.visible {
            let area = frame.area();
            if area.width >= 40 && area.height >= 10 {
                file_picker.render(frame, area);
            }
        }
    }
}

// Keep the helper function available for backward compatibility
pub fn init_file_picker_state() -> Arc<RwLock<FilePickerState>> {
    Arc::new(RwLock::new(FilePickerState::new()))
}
