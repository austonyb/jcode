//! File picker overlay for selecting files and directories to reference in
//! prompts. Triggered by Ctrl+O, provides fuzzy search over the workspace,
//! the brain trees, and agent skills.
//!
//! Searches in (walk order):
//! - ~/.brain/{behaviors,disciplines,frameworks,knowledge}/ (user scope)
//! - ./.brain/{behaviors,disciplines,frameworks,knowledge}/ (project scope)
//! - ~/.agents/skills/
//! - Current working directory (CWD)
//!
//! Entries are files *and* directories. Directories display and insert with
//! a trailing `/` so both the user and the agent can tell them apart, and each
//! brain/skills root is itself selectable (e.g. `~/.brain/disciplines/`).
//!
//! Matching notes:
//! - Queries are split on whitespace and every word must match the path, so
//!   multi-word queries like "hopsoft picker" narrow instead of returning
//!   nothing (single-pattern fuzzy matching cannot match a space against a
//!   path and would reject the whole query).
//! - Matching runs against the workspace-relative display path rather than
//!   the absolute filesystem path, so files nested deep in the tree are not
//!   buried by the leading-gap penalty of a long machine-specific prefix.
//! - Queries that also match the bare file name fold that name's own match
//!   score in on top of a flat boost, so the file you usually mean floats above
//!   entries where only a directory in the path matched.
//! - Ties break toward shorter (shallower) paths, then alphabetically, so
//!   equally-scored results order predictably instead of by scan order.
//!
//! Traversal notes:
//! - Hidden files and directories are searchable (e.g. `.env`,
//!   `.github/workflows/ci.yml`); only the well-known machine-generated and
//!   VCS-internal trees in [`IGNORED_DIRS`] are pruned.
//! - Directories are deduplicated by their canonical (symlink-resolved) path,
//!   so a directory symlink that points back into an already-visited tree is
//!   descended once instead of re-emitting the same files as noise.
//! - A directory symlink whose target lies inside the same walk root is never
//!   followed. The real directory is reachable under its own name, so it must
//!   own its files: otherwise a sibling alias such as `.claude -> .agents` or
//!   `.opencode -> .agents` that `read_dir` happens to return first claims the
//!   canonical path, and the real `.agents/` is then pruned as "already
//!   visited", surfacing its files only under the alias name.
//! - The brain and skills roots are walked *before* the workspace. That lets
//!   them claim their canonical trees (so a workspace symlink like
//!   `.claude -> ~/.agents/skills` cannot duplicate them), and keeps a large
//!   workspace from exhausting [`MAX_ENTRIES`] before they are reached. A root
//!   whose canonical path an earlier root already claimed is skipped, so
//!   launching from `~` (where `./.brain` *is* `~/.brain`) lists each brain
//!   entry once. Symlinked *files* are still collected (the agent skills tree
//!   links real files in), because dedup targets redundant directories, not
//!   files.
//! - A directory is listed only when it is descended: pruned trees, in-root
//!   aliases, and links into an already-walked tree are not listed, so every
//!   directory appears once, under the same name that owns its files.
//!
//! Reset notes:
//! - The search query, selection, and scroll are cleared every time the picker
//!   opens (see the app extension's toggle), so each launch starts fresh rather
//!   than resuming the previous session's filter.
//!
//! HOPSOFT: This module is part of the hopsoft fork's customization suite.
//! It's isolated in the hopsoft/ directory to minimize merge conflicts with upstream.

use anyhow::Result;
use crossterm::event::{KeyCode, KeyModifiers};
use jcode_fuzzy::PreparedTokenQuery;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem},
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Flat bonus added when every query word also matches the bare file name, on
/// top of the name's own fuzzy score. The flat part guarantees any name hit
/// outranks a same-scoring directory-only hit; the added name score then
/// orders name hits among themselves by how well the name itself matched.
const NAME_MATCH_BOOST: i32 = 100;

/// Upper bound on collected entries (files and directories). Generous so
/// large repos do not silently lose whole directory branches, while still
/// bounding per-keystroke filter work.
const MAX_ENTRIES: usize = 20_000;

/// Brain directories offered at both the user (`~/.brain/`) and project
/// (`./.brain/`) scope. This is the canonical home of behaviors, disciplines,
/// and frameworks (they moved here from `~/.agents/`).
const BRAIN_SUBDIRS: [&str; 4] = ["behaviors", "disciplines", "frameworks", "knowledge"];

/// Agent directories that still live under `~/.agents/`.
const AGENT_SUBDIRS: [&str; 1] = ["skills"];

/// Directory names pruned during traversal. These are machine-generated build
/// output, dependency caches, or VCS/tooling internals whose contents are never
/// what someone reaches for in a file picker. Hidden files and directories
/// outside this list stay searchable, so `.env` and `.github/` are found while
/// `.git/` internals and `node_modules/` are not.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".jj",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".gradle",
    ".idea",
    ".vscode",
    ".cache",
    ".turbo",
    ".parcel-cache",
    "vendor",
    ".terraform",
    ".DS_Store",
];

/// Whether a directory should be descended into during traversal.
fn is_ignored_dir(name: &str) -> bool {
    IGNORED_DIRS.contains(&name)
}

/// Whether a symlink target `canonical` is a directory the walk of
/// `root_canonical` already reaches under its real name: it lies inside the
/// root and no component on the way down is a pruned directory.
fn is_walked_alias(canonical: &Path, root_canonical: &Path) -> bool {
    canonical.strip_prefix(root_canonical).is_ok_and(|rel| {
        !rel.components()
            .any(|c| c.as_os_str().to_str().is_some_and(is_ignored_dir))
    })
}

/// One tree the picker walks.
#[derive(Debug, Clone)]
struct WalkRoot {
    /// Directory to walk.
    dir: PathBuf,
    /// Prepended to each root-relative path for display and matching. Empty
    /// for the workspace; otherwise ends with `/`.
    display_prefix: String,
    /// Base the insertion text is made relative to (the session working
    /// directory). `None` inserts the absolute path.
    insert_base: Option<PathBuf>,
    /// Whether the root directory itself is offered as a selectable entry.
    include_self: bool,
}

/// The roots to walk, in priority order: user brain, project brain, agent
/// skills, then the workspace. Earlier roots win the shared budget and claim
/// canonical trees first.
fn walk_roots(cwd: &Path, home: Option<&Path>) -> Vec<WalkRoot> {
    let mut roots = Vec::new();
    if let Some(home) = home {
        for subdir in BRAIN_SUBDIRS {
            roots.push(WalkRoot {
                dir: home.join(".brain").join(subdir),
                display_prefix: format!("~/.brain/{subdir}/"),
                insert_base: None,
                include_self: true,
            });
        }
    }
    for subdir in BRAIN_SUBDIRS {
        roots.push(WalkRoot {
            dir: cwd.join(".brain").join(subdir),
            display_prefix: format!(".brain/{subdir}/"),
            insert_base: Some(cwd.to_path_buf()),
            include_self: true,
        });
    }
    if let Some(home) = home {
        for subdir in AGENT_SUBDIRS {
            roots.push(WalkRoot {
                dir: home.join(".agents").join(subdir),
                display_prefix: format!("~/.agents/{subdir}/"),
                insert_base: None,
                include_self: true,
            });
        }
    }
    roots.push(WalkRoot {
        dir: cwd.to_path_buf(),
        display_prefix: String::new(),
        insert_base: Some(cwd.to_path_buf()),
        include_self: false,
    });
    roots
}

/// A file or directory known to the picker.
#[derive(Debug, Clone)]
struct FileEntry {
    /// Full filesystem path; also supplies the file name used for the
    /// name-match ranking boost.
    full: PathBuf,
    /// Path relative to its collection root (cwd, ~/.brain/..., ...), used
    /// for matching and display. Directories end with `/`.
    display: String,
    /// Text inserted into the chat input when this entry is selected.
    /// Directories end with `/`.
    insert: String,
    /// Whether this entry is a directory.
    is_dir: bool,
}

impl FileEntry {
    /// Build the entry for `path`, found while walking `root`.
    fn new(root: &WalkRoot, path: PathBuf, is_dir: bool) -> Self {
        let slash = if is_dir { "/" } else { "" };
        let relative = path.strip_prefix(&root.dir).unwrap_or(&path);
        let display = if relative.as_os_str().is_empty() {
            // The root itself: its prefix already names it and ends with `/`.
            root.display_prefix.clone()
        } else {
            format!(
                "{}{}{}",
                root.display_prefix,
                relative.to_string_lossy(),
                slash
            )
        };
        let insert_path = root
            .insert_base
            .as_deref()
            .and_then(|base| path.strip_prefix(base).ok())
            .unwrap_or(&path);
        let insert = format!("{}{}", insert_path.to_string_lossy(), slash);
        Self {
            full: path,
            display,
            insert,
            is_dir,
        }
    }
}

#[cfg(test)]
impl FileEntry {
    fn test(display: &str) -> Self {
        Self {
            full: PathBuf::from(display),
            display: display.to_string(),
            insert: display.to_string(),
            is_dir: display.ends_with('/'),
        }
    }
}

/// Check if a path is a file or symlink to a file.
async fn is_file_or_symlink(path: &Path) -> bool {
    tokio::fs::metadata(path)
        .await
        .map(|m| m.is_file())
        .unwrap_or(false)
}

/// Check if a path is a directory.
async fn is_directory(path: &Path) -> bool {
    tokio::fs::metadata(path)
        .await
        .map(|m| m.is_dir())
        .unwrap_or(false)
}

/// State for the file picker overlay.
#[derive(Debug)]
pub struct FilePickerState {
    /// All candidate files and directories.
    files: Vec<FileEntry>,
    /// Indices into `files`, filtered and scored against the query.
    filtered: Vec<(usize, i32)>,
    /// Current search query.
    query: String,
    /// Selected index in filtered list.
    selected_index: usize,
    /// Scroll offset for rendering.
    scroll_offset: usize,
    /// Whether the picker is visible.
    pub visible: bool,
}

impl FilePickerState {
    pub fn new() -> Self {
        Self {
            files: Vec::new(),
            filtered: Vec::new(),
            query: String::new(),
            selected_index: 0,
            scroll_offset: 0,
            visible: false,
        }
    }

    /// Populate the entry list from the brain trees, agent skills, and the
    /// workspace.
    pub async fn populate_files(&mut self, working_dir: Option<&Path>) -> Result<()> {
        let home = jcode_env::home_dir();
        self.populate_from_roots(
            working_dir.unwrap_or_else(|| Path::new(".")),
            home.as_deref(),
            MAX_ENTRIES,
        )
        .await
    }

    /// Walk every root from [`walk_roots`] in order, sharing one visited set
    /// and one `max_entries` budget. Split from [`Self::populate_files`] so
    /// tests can inject the home directory and cap.
    async fn populate_from_roots(
        &mut self,
        cwd: &Path,
        home: Option<&Path>,
        max_entries: usize,
    ) -> Result<()> {
        self.files.clear();
        let mut count = 0;

        // Canonical directories already traversed, shared across every root so
        // a directory reachable from two roots (a workspace symlink into
        // ~/.agents, or `./.brain` when cwd is `~`) is emitted once.
        let mut visited: HashSet<PathBuf> = HashSet::new();

        // Brain and skills roots first: they are bounded, so walking them
        // before the workspace guarantees a huge workspace cannot spend the
        // whole budget and hide them. Roots outside the workspace insert as
        // absolute paths while displaying as ~/... ; roots inside it insert
        // relative to the session working directory.
        for root in walk_roots(cwd, home) {
            self.collect_files_from_dir(&root, &mut count, max_entries, &mut visited)
                .await?;
        }

        // Sort by display path for consistent, root-grouped ordering.
        self.files.sort_by(|a, b| a.display.cmp(&b.display));
        self.filtered = (0..self.files.len()).map(|i| (i, 0)).collect();

        Ok(())
    }

    /// Clear the search query, selection, and scroll, rebuilding the filter to
    /// the full file list. Called when the picker opens so each launch starts
    /// fresh instead of resuming the previous session's query. The same
    /// quartet (query, selected_index, scroll_offset, filtered) is reset here
    /// that every keystroke and backspace already resets together.
    pub fn reset(&mut self) {
        self.query.clear();
        self.selected_index = 0;
        self.scroll_offset = 0;
        self.filtered = (0..self.files.len()).map(|i| (i, 0)).collect();
    }

    /// Collect files and directories under `root` recursively, respecting
    /// the count limit.
    ///
    /// `visited` holds canonical directory paths already descended, so a
    /// directory reachable by two paths (via a symlink) is walked and listed
    /// once. A root already claimed by an earlier root is skipped outright.
    async fn collect_files_from_dir(
        &mut self,
        root: &WalkRoot,
        count: &mut usize,
        max_entries: usize,
        visited: &mut HashSet<PathBuf>,
    ) -> Result<()> {
        let dir = root.dir.as_path();
        if *count >= max_entries || !is_directory(dir).await {
            return Ok(());
        }

        // Record the starting directory so a later root or branch cannot
        // re-walk it, then dedup the subdirectories discovered below at push
        // time. If an earlier root already walked it (cwd is `~`, so
        // `./.brain/x` is `~/.brain/x`), its entries are already listed.
        let root_canonical = tokio::fs::canonicalize(dir)
            .await
            .unwrap_or_else(|_| dir.to_path_buf());
        if !visited.insert(root_canonical.clone()) {
            return Ok(());
        }

        if root.include_self {
            self.files
                .push(FileEntry::new(root, dir.to_path_buf(), true));
            *count += 1;
        }

        let mut dirs_to_visit = vec![dir.to_path_buf()];

        while let Some(current_dir) = dirs_to_visit.pop() {
            if *count >= max_entries {
                break;
            }

            if let Ok(mut entries) = tokio::fs::read_dir(&current_dir).await {
                // A mid-listing read error ends this directory only; it must
                // not abort the whole scan and leave the picker unopenable.
                while let Ok(Some(entry)) = entries.next_entry().await {
                    if *count >= max_entries {
                        break;
                    }

                    let path = entry.path();

                    if is_file_or_symlink(&path).await {
                        self.files.push(FileEntry::new(root, path, false));
                        *count += 1;
                    } else if is_directory(&path).await {
                        // Hidden directories stay searchable; only well-known
                        // build/VCS/tooling trees are pruned so their generated
                        // contents never bury real files.
                        let pruned = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(is_ignored_dir);
                        if pruned {
                            continue;
                        }
                        let canonical = tokio::fs::canonicalize(&path)
                            .await
                            .unwrap_or_else(|_| path.clone());
                        // A directory symlink pointing back inside this same
                        // root is an alias (`.claude -> .agents`): the real
                        // directory is walked under its own name, so the alias
                        // is skipped outright. Letting it race the real path
                        // for `visited` would hide `.agents/` whenever
                        // `read_dir` returned the alias first. The exception is
                        // a target inside a pruned tree (`out -> build/out`),
                        // which the walk never reaches under its real name.
                        let is_symlink = entry
                            .file_type()
                            .await
                            .map(|t| t.is_symlink())
                            .unwrap_or(false);
                        if is_symlink && is_walked_alias(&canonical, &root_canonical) {
                            continue;
                        }
                        // Dedup by canonical path: a directory symlink resolving
                        // into a tree another root already walked (a workspace
                        // `.claude -> ~/.agents/skills`) is pruned here.
                        // Canonicalization failure (a broken link) falls back to
                        // the literal path so a real directory is never
                        // silently dropped. A directory is listed exactly when
                        // it is descended, so it shows once, under the name
                        // that owns its files.
                        if visited.insert(canonical) {
                            self.files.push(FileEntry::new(root, path.clone(), true));
                            *count += 1;
                            dirs_to_visit.push(path);
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Score one entry against the prepared query. Every query word must
    /// match the display path. When the query also matches the bare file name,
    /// the name's own score is added on top of a flat boost so files whose name
    /// matches outrank entries where only a directory in the path matched, and
    /// stronger name matches outrank weaker ones.
    fn score_entry(prepared: &PreparedTokenQuery, entry: &FileEntry) -> Option<i32> {
        let mut score = prepared.score(&entry.display)?;
        if let Some(name) = entry.full.file_name().and_then(|n| n.to_str())
            && let Some(name_score) = prepared.score(name)
        {
            score += NAME_MATCH_BOOST + name_score;
        }
        Some(score)
    }

    /// Update the filter based on query.
    pub fn update_filter(&mut self) {
        if self.query.trim().is_empty() {
            self.filtered = (0..self.files.len()).map(|i| (i, 0)).collect();
        } else {
            // Prepared once per keystroke: splits the query into words,
            // requires each word to match, and reuses the matcher's scratch
            // buffers across every entry.
            let prepared = PreparedTokenQuery::new(&self.query);
            self.filtered = self
                .files
                .iter()
                .enumerate()
                .filter_map(|(i, entry)| {
                    Self::score_entry(&prepared, entry).map(|score| (i, score))
                })
                .collect();

            // Sort by score descending. Ties break toward shorter (shallower)
            // display paths, then alphabetically, so equally-scored results
            // order predictably instead of by directory scan order.
            self.filtered.sort_by(|a, b| {
                let (ea, eb) = (&self.files[a.0], &self.files[b.0]);
                b.1.cmp(&a.1)
                    .then_with(|| ea.display.len().cmp(&eb.display.len()))
                    .then_with(|| ea.display.cmp(&eb.display))
            });
        }

        // Clamp selection
        if self.selected_index >= self.filtered.len() {
            self.selected_index = self.filtered.len().saturating_sub(1);
        }
    }

    /// Handle key input. Returns true if the picker should close.
    pub fn handle_key(&mut self, key: KeyCode, mods: KeyModifiers) -> bool {
        match (key, mods) {
            // Close on Escape or Ctrl+C
            (KeyCode::Esc, _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => true,

            // Select on Enter
            (KeyCode::Enter, _) => true,

            // Navigate up (arrows always; Ctrl+K so plain 'k' still types into the query)
            (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::CONTROL) => {
                if self.selected_index > 0 {
                    self.selected_index -= 1;
                    if self.selected_index < self.scroll_offset {
                        self.scroll_offset = self.selected_index;
                    }
                }
                false
            }

            // Navigate down (arrows always; Ctrl+J so plain 'j' still types into the query)
            (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::CONTROL) => {
                if self.selected_index + 1 < self.filtered.len() {
                    self.selected_index += 1;
                    if self.selected_index >= self.scroll_offset + 10 {
                        self.scroll_offset = self.selected_index - 9;
                    }
                }
                false
            }

            // Page up/down
            (KeyCode::PageUp, _) => {
                self.selected_index = self.selected_index.saturating_sub(10);
                if self.selected_index < self.scroll_offset {
                    self.scroll_offset = self.selected_index;
                }
                false
            }
            (KeyCode::PageDown, _) => {
                self.selected_index =
                    (self.selected_index + 10).min(self.filtered.len().saturating_sub(1));
                if self.selected_index >= self.scroll_offset + 10 {
                    self.scroll_offset = self.selected_index - 9;
                }
                false
            }

            // Text input
            (KeyCode::Char(c), KeyModifiers::NONE) | (KeyCode::Char(c), KeyModifiers::SHIFT) => {
                self.query.push(c);
                self.selected_index = 0;
                self.scroll_offset = 0;
                self.update_filter();
                false
            }

            // Backspace
            (KeyCode::Backspace, _) => {
                self.query.pop();
                self.selected_index = 0;
                self.scroll_offset = 0;
                self.update_filter();
                false
            }

            // Clear query on Ctrl+U
            (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
                self.query.clear();
                self.update_filter();
                false
            }

            _ => false,
        }
    }

    /// Text to insert into the chat input for the current selection.
    pub fn selected_insert_text(&self) -> Option<&str> {
        self.filtered
            .get(self.selected_index)
            .map(|(idx, _)| self.files[*idx].insert.as_str())
    }

    /// Check if files list is empty (needs population).
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Render the picker overlay.
    pub fn render(&self, frame: &mut Frame, area: Rect) {
        // Centered popup
        let popup_area = centered_rect(60, 80, area);

        frame.render_widget(Clear, popup_area);

        // Main block
        let block = Block::default()
            .title(format!(" 📁 File Picker ({}) ", self.filtered.len()))
            .borders(Borders::ALL)
            .style(Style::default().fg(Color::Cyan));

        let inner = block.inner(popup_area);
        frame.render_widget(block, popup_area);

        // Split into query and list areas
        let chunks = Layout::default()
            .constraints([Constraint::Length(3), Constraint::Min(5)])
            .split(inner);

        // Query input
        let query_block = Block::default()
            .title(" Search ")
            .borders(Borders::ALL)
            .style(Style::default().fg(Color::Yellow));

        let query_text = if self.query.is_empty() {
            "Type to filter files and directories...".to_string()
        } else {
            self.query.clone()
        };

        let query_line = Line::from(vec![Span::styled(
            query_text,
            Style::default().fg(Color::White),
        )]);

        let query_widget = List::new(vec![ListItem::new(query_line)]).block(query_block);

        frame.render_widget(query_widget, chunks[0]);

        // File list
        let max_visible = chunks[1].height as usize;

        let items: Vec<ListItem> = self
            .filtered
            .iter()
            .skip(self.scroll_offset)
            .take(max_visible)
            .enumerate()
            .map(|(i, (file_idx, _score))| {
                let actual_idx = self.scroll_offset + i;
                let entry = &self.files[*file_idx];
                let path_str = &entry.display;

                let style = if actual_idx == self.selected_index {
                    Style::default()
                        .bg(Color::Blue)
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD)
                } else if entry.is_dir {
                    Style::default().fg(Color::LightBlue)
                } else {
                    Style::default().fg(Color::Gray)
                };

                ListItem::new(Line::from(Span::styled(path_str.clone(), style)))
            })
            .collect();

        let list = List::new(items).block(Block::default().borders(Borders::NONE));

        frame.render_widget(list, chunks[1]);
    }
}

/// Create a centered rectangle.
fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let popup_width = (area.width * percent_x) / 100;
    let popup_height = (area.height * percent_y) / 100;

    let x = area.x + (area.width.saturating_sub(popup_width)) / 2;
    let y = area.y + (area.height.saturating_sub(popup_height)) / 2;

    Rect::new(
        x,
        y,
        popup_width.min(area.width),
        popup_height.min(area.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picker_with(displays: &[&str]) -> FilePickerState {
        let mut state = FilePickerState::new();
        state.files = displays.iter().map(|d| FileEntry::test(d)).collect();
        state.update_filter();
        state
    }

    fn filtered_displays(state: &FilePickerState) -> Vec<&str> {
        state
            .filtered
            .iter()
            .map(|(idx, _)| state.files[*idx].display.as_str())
            .collect()
    }

    #[test]
    fn test_centered_rect() {
        let area = Rect::new(0, 0, 100, 50);
        let popup = centered_rect(60, 80, area);

        assert_eq!(popup.width, 60);
        assert_eq!(popup.height, 40);
        assert_eq!(popup.x, 20);
        assert_eq!(popup.y, 5);
    }

    #[test]
    fn finds_substring_in_deeply_nested_path() {
        let mut state = picker_with(&[
            "src/main.rs",
            "crates/jcode-tui/src/tui/app/hopsoft/file_picker.rs",
            "crates/jcode-tui/src/tui/app/hopsoft/app_ext.rs",
        ]);
        state.query = "file_picker".to_string();
        state.update_filter();

        assert_eq!(
            filtered_displays(&state),
            vec!["crates/jcode-tui/src/tui/app/hopsoft/file_picker.rs"]
        );
    }

    #[test]
    fn multi_word_queries_narrow_deep_paths_instead_of_matching_nothing() {
        let mut state = picker_with(&[
            "src/main.rs",
            "crates/jcode-tui/src/tui/app/hopsoft/file_picker.rs",
            "crates/jcode-tui/src/tui/app/hopsoft/app_ext.rs",
        ]);
        state.query = "hopsoft picker".to_string();
        state.update_filter();

        // A space in the query previously made every match fail outright.
        assert_eq!(
            filtered_displays(&state),
            vec!["crates/jcode-tui/src/tui/app/hopsoft/file_picker.rs"]
        );
    }

    #[test]
    fn file_name_matches_outrank_directory_only_matches() {
        let mut state = picker_with(&[
            "picker/old_notes.txt",
            "deeply/nested/module/file_picker.rs",
        ]);
        state.query = "picker".to_string();
        state.update_filter();

        let displays = filtered_displays(&state);
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0], "deeply/nested/module/file_picker.rs");
    }

    #[test]
    fn selected_insert_text_has_no_at_prefix() {
        let mut state = picker_with(&["crates/jcode-fuzzy/src/lib.rs"]);
        state.query = "fuzzy".to_string();
        state.update_filter();

        assert_eq!(
            state.selected_insert_text(),
            Some("crates/jcode-fuzzy/src/lib.rs")
        );
    }

    #[test]
    fn stronger_name_matches_outrank_weaker_name_matches() {
        // Both file names contain the query, but "picker.rs" matches it more
        // exactly than "file_picker_helpers.rs", so it should sort first.
        let mut state = picker_with(&["a/file_picker_helpers.rs", "b/picker.rs"]);
        state.query = "picker".to_string();
        state.update_filter();

        assert_eq!(filtered_displays(&state)[0], "b/picker.rs");
    }

    #[test]
    fn equal_scores_break_toward_shorter_paths() {
        // Same file name at different depths scores equally on the name; the
        // shallower path wins the tie so results are ordered predictably.
        let mut state = picker_with(&["very/deeply/nested/module/config.rs", "src/config.rs"]);
        state.query = "config".to_string();
        state.update_filter();

        assert_eq!(filtered_displays(&state)[0], "src/config.rs");
    }

    #[test]
    fn ignored_dirs_are_pruned_but_other_hidden_dirs_are_not() {
        assert!(is_ignored_dir(".git"));
        assert!(is_ignored_dir("node_modules"));
        assert!(is_ignored_dir("target"));
        // Hidden dirs that hold real, user-authored files stay searchable.
        assert!(!is_ignored_dir(".github"));
        assert!(!is_ignored_dir(".config"));
        assert!(!is_ignored_dir("src"));
    }

    #[test]
    fn reset_clears_query_and_restores_full_list() {
        let mut state = picker_with(&["src/main.rs", "src/lib.rs", "docs/readme.md"]);
        state.query = "main".to_string();
        state.selected_index = 2;
        state.scroll_offset = 1;
        state.update_filter();

        state.reset();

        assert_eq!(state.query, "");
        assert_eq!(state.selected_index, 0);
        assert_eq!(state.scroll_offset, 0);
        // Filter rebuilds to the full list so the next open shows everything.
        assert_eq!(state.filtered.len(), state.files.len());
        assert_eq!(filtered_displays(&state).len(), 3);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_directory_into_visited_tree_is_not_duplicated() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // A real subtree with one file.
        std::fs::create_dir(root.join("real")).unwrap();
        std::fs::write(root.join("real/only.txt"), b"x").unwrap();
        // A directory symlink pointing back at the real subtree: walking it
        // naively would emit `only.txt` a second time.
        symlink(root.join("real"), root.join("link")).unwrap();

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(root, None, MAX_ENTRIES)
            .await
            .unwrap();

        let only_hits = state
            .files
            .iter()
            .filter(|f| f.full.file_name().and_then(|n| n.to_str()) == Some("only.txt"))
            .count();
        assert_eq!(only_hits, 1, "symlinked dir must not duplicate its files");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinked_file_is_still_collected() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // A real file outside the walked tree, linked to from inside it. The
        // agent skills tree links real files this way, so symlinked files must
        // survive the dedup that prunes redundant directories.
        std::fs::write(root.join("target.txt"), b"x").unwrap();
        std::fs::create_dir(root.join("ws")).unwrap();
        symlink(root.join("target.txt"), root.join("ws/alias.txt")).unwrap();

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(&root.join("ws"), None, MAX_ENTRIES)
            .await
            .unwrap();

        let has_alias = state
            .files
            .iter()
            .any(|f| f.full.file_name().and_then(|n| n.to_str()) == Some("alias.txt"));
        assert!(has_alias, "symlinked files must still be collected");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn in_root_alias_never_hides_the_real_directory() {
        use std::os::unix::fs::symlink;

        // Mirrors a project with `.claude -> .agents` and `.opencode -> .agents`.
        // `read_dir` order is filesystem-defined; on APFS `.opencode` came back
        // before `.agents`, claimed the canonical path, and `.agents/` was then
        // pruned so its files only appeared as `.opencode/...`. Several alias
        // names make the old race lose for at least one ordering.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join(".agents/skills/demo")).unwrap();
        std::fs::write(root.join(".agents/skills/demo/SKILL.md"), b"x").unwrap();
        for alias in [".claude", ".opencode", ".a", "aaa", ".0"] {
            symlink(".agents", root.join(alias)).unwrap();
        }

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(root, None, MAX_ENTRIES)
            .await
            .unwrap();

        let displays: Vec<&str> = state.files.iter().map(|f| f.display.as_str()).collect();
        assert_eq!(
            displays,
            vec![
                ".agents/",
                ".agents/skills/",
                ".agents/skills/demo/",
                ".agents/skills/demo/SKILL.md",
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn in_root_link_into_pruned_tree_is_still_followed() {
        use std::os::unix::fs::symlink;

        // `build/` is pruned, so a link into it is the only route to its files.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("build/out")).unwrap();
        std::fs::write(root.join("build/out/report.txt"), b"x").unwrap();
        symlink("build/out", root.join("latest")).unwrap();

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(root, None, MAX_ENTRIES)
            .await
            .unwrap();

        let displays: Vec<&str> = state.files.iter().map(|f| f.display.as_str()).collect();
        // `build/` itself is pruned, so it is not listed; the link is.
        assert_eq!(displays, vec!["latest/", "latest/report.txt"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agent_roots_survive_a_workspace_that_exhausts_the_cap() {
        // Launching from a huge directory (e.g. $HOME) used to spend the whole
        // budget on the workspace before the agent roots were ever walked.
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".agents/skills/demo")).unwrap();
        std::fs::write(home.join(".agents/skills/demo/SKILL.md"), b"x").unwrap();
        std::fs::create_dir_all(home.join(".brain/disciplines")).unwrap();
        std::fs::write(home.join(".brain/disciplines/README.md"), b"x").unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        for i in 0..10 {
            std::fs::write(ws.join(format!("f{i}.txt")), b"x").unwrap();
        }

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(&ws, Some(&home), 7)
            .await
            .unwrap();

        for want in [
            "~/.agents/skills/demo/SKILL.md",
            "~/.brain/disciplines/README.md",
        ] {
            assert!(
                state.files.iter().any(|f| f.display == want),
                "{want} must not be starved by the workspace"
            );
        }
        assert_eq!(state.files.len(), 7);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn workspace_link_into_agent_root_is_not_duplicated() {
        use std::os::unix::fs::symlink;

        // A workspace `.claude/skills -> ~/.agents/skills` must not re-emit the
        // agent entries under the workspace prefix.
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let agents = home.join(".agents");
        std::fs::create_dir_all(agents.join("skills/demo")).unwrap();
        std::fs::write(agents.join("skills/demo/SKILL.md"), b"x").unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join(".claude")).unwrap();
        symlink(agents.join("skills"), ws.join(".claude/skills")).unwrap();

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(&ws, Some(&home), MAX_ENTRIES)
            .await
            .unwrap();

        let displays: Vec<&str> = state.files.iter().map(|f| f.display.as_str()).collect();
        assert_eq!(
            displays,
            vec![
                ".claude/",
                "~/.agents/skills/",
                "~/.agents/skills/demo/",
                "~/.agents/skills/demo/SKILL.md",
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn brain_roots_are_listed_at_user_and_project_scope() {
        // behaviors/disciplines/frameworks/knowledge live under `.brain/` at
        // both scopes. Unlisted brain siblings are not walked as user roots,
        // and the retired `~/.agents/{disciplines,frameworks}` are not either.
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        for sub in BRAIN_SUBDIRS {
            std::fs::create_dir_all(home.join(".brain").join(sub).join("x")).unwrap();
            std::fs::write(home.join(".brain").join(sub).join("x/a.md"), b"x").unwrap();
        }
        std::fs::create_dir_all(home.join(".brain/log")).unwrap();
        std::fs::write(home.join(".brain/log/noise.md"), b"x").unwrap();
        std::fs::create_dir_all(home.join(".agents/disciplines")).unwrap();
        std::fs::write(home.join(".agents/disciplines/old.md"), b"x").unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join(".brain/knowledge/notes")).unwrap();
        std::fs::write(ws.join(".brain/knowledge/notes/p.md"), b"x").unwrap();

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(&ws, Some(&home), MAX_ENTRIES)
            .await
            .unwrap();

        let displays: Vec<&str> = state.files.iter().map(|f| f.display.as_str()).collect();
        for sub in BRAIN_SUBDIRS {
            for want in [
                format!("~/.brain/{sub}/"),
                format!("~/.brain/{sub}/x/"),
                format!("~/.brain/{sub}/x/a.md"),
            ] {
                assert!(
                    displays.contains(&want.as_str()),
                    "missing {want}: {displays:?}"
                );
            }
        }
        for want in [
            ".brain/",
            ".brain/knowledge/",
            ".brain/knowledge/notes/",
            ".brain/knowledge/notes/p.md",
        ] {
            assert!(displays.contains(&want), "missing {want}: {displays:?}");
        }
        assert!(!displays.iter().any(|d| d.contains("noise.md")));
        assert!(!displays.iter().any(|d| d.contains("old.md")));
        // Every entry is listed once, even though the workspace walk also
        // reaches `.brain/knowledge` after the project root claimed it.
        let unique: HashSet<&&str> = displays.iter().collect();
        assert_eq!(unique.len(), displays.len(), "duplicates: {displays:?}");

        // Project-scope entries insert relative to the working directory;
        // user-scope entries insert absolute. Directories keep a trailing `/`.
        let insert_of = |display: &str| {
            state
                .files
                .iter()
                .find(|f| f.display == display)
                .map(|f| f.insert.clone())
                .unwrap()
        };
        assert_eq!(
            insert_of(".brain/knowledge/notes/"),
            ".brain/knowledge/notes/"
        );
        assert_eq!(
            insert_of(".brain/knowledge/notes/p.md"),
            ".brain/knowledge/notes/p.md"
        );
        let user_dir = insert_of("~/.brain/disciplines/x/");
        assert!(user_dir.starts_with('/') && user_dir.ends_with("/.brain/disciplines/x/"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn launching_from_home_lists_brain_entries_once() {
        use std::os::unix::fs::symlink;

        // From `~`, `./.brain` is `~/.brain`. Here it is also a symlink into a
        // dotfiles repo, mirroring `~/.brain -> ~/.dotfiles/.brain`.
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(home.join(".dotfiles/.brain/disciplines/d")).unwrap();
        std::fs::write(home.join(".dotfiles/.brain/disciplines/d/README.md"), b"x").unwrap();
        symlink(".dotfiles/.brain", home.join(".brain")).unwrap();

        let mut state = FilePickerState::new();
        state
            .populate_from_roots(&home, Some(&home), MAX_ENTRIES)
            .await
            .unwrap();

        let readme_hits: Vec<&str> = state
            .files
            .iter()
            .filter(|f| f.full.ends_with("d/README.md"))
            .map(|f| f.display.as_str())
            .collect();
        assert_eq!(readme_hits, vec!["~/.brain/disciplines/d/README.md"]);
    }

    #[test]
    fn directories_are_matched_and_selectable() {
        let mut state = picker_with(&[
            "~/.brain/disciplines/",
            "~/.brain/disciplines/coordination-discipline/",
            "~/.brain/disciplines/coordination-discipline/README.md",
        ]);
        state.query = "coordination".to_string();
        state.update_filter();

        // The directory's own name matches as strongly as the file's path, and
        // the shorter directory path wins the tie.
        assert_eq!(
            state.selected_insert_text(),
            Some("~/.brain/disciplines/coordination-discipline/")
        );
        assert!(state.files[state.filtered[0].0].is_dir);
    }

    #[test]
    fn reopen_after_typing_and_close_starts_fresh() {
        // Drive the real acceptance sequence: open, type a query through the
        // key path, close on Esc, then reset() (exactly what toggle_file_picker
        // runs on the next open). The reopened picker must show no leftover
        // query and the full unfiltered list.
        let mut state = picker_with(&["src/main.rs", "src/lib.rs", "docs/readme.md"]);

        // Type "main": each char routes through handle_key like a keystroke.
        for c in "main".chars() {
            let close = state.handle_key(KeyCode::Char(c), KeyModifiers::NONE);
            assert!(!close, "typing must not close the picker");
        }
        assert_eq!(state.query, "main");
        assert_eq!(filtered_displays(&state), vec!["src/main.rs"]);

        // Close on Esc (handle_key signals close; the overlay hides the state).
        assert!(state.handle_key(KeyCode::Esc, KeyModifiers::NONE));

        // Reopen: toggle calls reset() before showing the picker again.
        state.reset();

        assert_eq!(state.query, "", "reopened picker must have an empty query");
        assert_eq!(state.selected_index, 0);
        assert_eq!(state.scroll_offset, 0);
        assert_eq!(
            filtered_displays(&state).len(),
            3,
            "reopened picker must show the full list, not the old filter"
        );
    }
}
