# Modifications on top of upstream Zed

## Configurable font family and size for inlay hints and inline diagnostics

Commit: bf434eac25

Adds `font_family` and `font_size` settings for both inlay hints and inline diagnostics (error lens), allowing them to use a different font from the main buffer.

### Inlay hints

Settings path: `inlay_hints.font_family` and `inlay_hints.font_size` (per-language).

When set, inlay hint text runs in the editor use the specified font family/size instead of the buffer font. If unset, defaults to the buffer font.

### Inline diagnostics

Settings path: `diagnostics.inline.font_family` and `diagnostics.inline.font_size` (project-level).

When set, inline diagnostic messages use the specified font family/size. If `font_size` is unset, it defaults to a slightly smaller size than the buffer font (the existing `text_sm()` behavior).

### Files changed

- `assets/settings/default.json` - commented-out examples for new settings
- `crates/language/src/language_settings.rs` - `InlayHintSettings` gains `font_family` and `font_size` fields
- `crates/project/src/project_settings.rs` - `InlineDiagnosticsSettings` gains `font_family` and `font_size` fields
- `crates/settings_content/src/language.rs` - `InlayHintSettingsContent` gains the new fields
- `crates/settings_content/src/project.rs` - `InlineDiagnosticsSettingsContent` gains the new fields
- `crates/editor/src/editor.rs` - `EditorStyle` carries the inlay hint font overrides
- `crates/editor/src/element.rs` - applies font overrides when rendering inlay hints and inline diagnostics
- `crates/settings_ui/src/page_data.rs` - settings UI entries for the new options
- Test files updated to include the new `None` defaults

## Git blame status bar item

Shows the blame information (author, date, summary) for the current line in the status bar (rightmost item on the right side). Uses `jj file annotate` as the primary source, falling back to `git blame` if jj is unavailable or fails.

- Debounced at 100ms to avoid excessive command invocations
- Clicking the status bar item copies the blame info to clipboard

### Files changed

- `crates/go_to_line/src/blame_status.rs` - new `BlameStatus` status bar item
- `crates/go_to_line/src/go_to_line.rs` - module declaration
- `crates/go_to_line/Cargo.toml` - added `anyhow`, `chrono`, `project` dependencies
- `crates/zed/src/zed.rs` - registers `BlameStatus` in the status bar

## Copy Relative Path:Line in context menu

Adds a "Copy Relative Path:Line" entry to the editor right-click context menu, copying `<relative_path>:<line_number>` to the clipboard for easy reference in other contexts (e.g. agent sessions).

### Files changed

- `crates/editor/src/mouse_context_menu.rs` - adds the context menu entry
