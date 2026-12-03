//! Floating "Editor Options" dock panel (id 219).
//!
//! Hosts user-configurable editor behavior toggles such as whether `W/A/S/D`
//! nudge an active selection transform (alongside the arrow keys) and the
//! embedded MCP (Model Context Protocol) server toggle & port.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use egui::vec2;
use serde::{Deserialize, Serialize};

use crate::mcp::{client_config_snippet, DEFAULT_MCP_PORT};
use crate::ui::panel_dock::nest::{Component, NestContent, NestMode, NestView};
use crate::ui::panel_dock::{
    ButtonStyle, PanelChrome, PanelContent, PanelId, PanelMetadata, PanelPlacement, PanelSpec,
};

/// Dock id for the Editor Options floating panel.
pub const EDITOR_OPTIONS_PANEL_ID: u64 = 219;

const EDITOR_OPTIONS_TITLE: &str = "Editor Options";
const EDITOR_OPTIONS_MIN_SIZE: egui::Vec2 = vec2(380.0, 290.0);

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

/// Persisted editor behavior options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorOptions {
    /// When true, W/A/S/D nudge an active selection transform (like arrow keys).
    pub wasd_transform_move: bool,
    /// When true, the embedded MCP server runs automatically (persisted across restarts).
    pub mcp_enabled: bool,
    /// Localhost port for the embedded MCP Streamable HTTP server (`127.0.0.1:<port>/mcp`).
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
}

impl Default for EditorOptions {
    fn default() -> Self {
        Self {
            wasd_transform_move: true,
            mcp_enabled: false,
            mcp_port: DEFAULT_MCP_PORT,
        }
    }
}

/// Live runtime status of the embedded MCP server mirrored into the Editor Options UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpUiStatus {
    pub running: bool,
    pub port: u16,
    pub requests_served: u64,
    pub last_error: Option<String>,
}

pub fn user_editor_options_path() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join("pyxross").join("editor_options.json"))
}

impl EditorOptions {
    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default()
    }

    pub fn load_user_or_default() -> Self {
        user_editor_options_path()
            .as_deref()
            .map(Self::load_from)
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn save_user(&self) {
        if let Some(path) = user_editor_options_path() {
            self.save_to(&path);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorOptionsEvent {
    Changed(EditorOptions),
    Close,
}

#[derive(Clone, Default)]
pub struct EditorOptionsHost {
    pub options: Rc<RefCell<EditorOptions>>,
    pub mcp_status: Rc<RefCell<McpUiStatus>>,
    pub events: Rc<RefCell<Vec<EditorOptionsEvent>>>,
}

impl EditorOptionsHost {
    pub fn new(initial: EditorOptions) -> Self {
        Self {
            options: Rc::new(RefCell::new(initial)),
            mcp_status: Rc::new(RefCell::new(McpUiStatus::default())),
            events: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn take_events(&self) -> Vec<EditorOptionsEvent> {
        self.events.borrow_mut().drain(..).collect()
    }
}

struct EditorOptionsComponent {
    host: EditorOptionsHost,
    copied_notice: bool,
}

impl Component for EditorOptionsComponent {
    fn ui(&mut self, ui: &mut egui::Ui, _view: &NestView, chrome: &PanelChrome) {
        let mut opts = self.host.options.borrow().clone();
        let before = opts.clone();

        ui.strong("Transform Controls");
        ui.add_space(4.0);
        ui.checkbox(
            &mut opts.wasd_transform_move,
            "Use W / A / S / D to move active transform",
        );
        ui.weak("When disabled, only Arrow keys nudge an active transform.");

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(6.0);

        ui.strong("Embedded MCP Server (AI Automation)");
        ui.add_space(4.0);
        ui.checkbox(
            &mut opts.mcp_enabled,
            "Enable embedded MCP server (persists across restarts)",
        );
        ui.horizontal(|ui| {
            ui.label("Local port:");
            let mut port_val = opts.mcp_port;
            ui.add(
                egui::DragValue::new(&mut port_val)
                    .range(1024..=65535)
                    .speed(1),
            );
            opts.mcp_port = port_val;
        });

        let status = self.host.mcp_status.borrow().clone();
        if status.running {
            ui.label(format!(
                "Status: Running on http://127.0.0.1:{}/mcp ({} calls)",
                status.port, status.requests_served
            ));
        } else if let Some(err) = &status.last_error {
            ui.label(format!("Status: Error — {err}"));
        } else {
            ui.weak("Status: Stopped (localhost-only when enabled)");
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if chrome
                .button(ui, "Copy MCP Config JSON", ButtonStyle::plain())
                .clicked()
            {
                let active_port = if status.running {
                    status.port
                } else {
                    opts.mcp_port
                };
                ui.ctx().copy_text(client_config_snippet(active_port));
                self.copied_notice = true;
            }
            if self.copied_notice {
                ui.weak("Copied!");
            }
        });

        if opts != before {
            *self.host.options.borrow_mut() = opts.clone();
            self.host
                .events
                .borrow_mut()
                .push(EditorOptionsEvent::Changed(opts));
        }

        ui.add_space(12.0);
        if chrome.button(ui, "Close", ButtonStyle::plain()).clicked() {
            self.host.events.borrow_mut().push(EditorOptionsEvent::Close);
        }
    }
}

struct EditorOptionsPanelContent {
    nest: NestContent,
}

impl PanelContent for EditorOptionsPanelContent {
    fn ui(&mut self, ui: &mut egui::Ui, chrome: &PanelChrome) {
        self.nest.ui(ui, chrome);
    }
}

pub fn editor_options_panel_spec(
    host: &EditorOptionsHost,
    floating_rect: egui::Rect,
) -> PanelSpec {
    let mut nest = NestContent::new(NestMode::Static);
    nest.push(EditorOptionsComponent {
        host: host.clone(),
        copied_notice: false,
    });
    PanelSpec {
        id: PanelId::new(EDITOR_OPTIONS_PANEL_ID),
        metadata: PanelMetadata {
            resizable: false,
            ..PanelMetadata::new(EDITOR_OPTIONS_TITLE, false, EDITOR_OPTIONS_MIN_SIZE)
        },
        placement: PanelPlacement::Floating,
        floating_rect,
        content: Box::new(EditorOptionsPanelContent { nest }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options_enable_wasd_and_default_mcp_off() {
        let d = EditorOptions::default();
        assert!(d.wasd_transform_move);
        assert!(!d.mcp_enabled);
        assert_eq!(d.mcp_port, DEFAULT_MCP_PORT);
    }

    #[test]
    fn editor_options_persistence_present_missing_and_legacy_format() {
        let tmp = std::env::temp_dir().join(format!(
            "pyxross_editor_opts_test_{}.json",
            std::process::id()
        ));

        // 1. Missing file -> defaults preserved
        let _ = std::fs::remove_file(&tmp);
        let missing = EditorOptions::load_from(&tmp);
        assert_eq!(missing, EditorOptions::default());

        // 2. Legacy JSON without mcp_* keys -> preserves existing key & defaults mcp_*
        std::fs::write(&tmp, r#"{"wasd_transform_move": false}"#).expect("write legacy");
        let legacy = EditorOptions::load_from(&tmp);
        assert!(!legacy.wasd_transform_move);
        assert!(!legacy.mcp_enabled);
        assert_eq!(legacy.mcp_port, DEFAULT_MCP_PORT);

        // 3. Full new format -> roundtrips mcp_enabled=true and custom port
        let saved = EditorOptions {
            wasd_transform_move: true,
            mcp_enabled: true,
            mcp_port: 19999,
        };
        saved.save_to(&tmp);
        let loaded = EditorOptions::load_from(&tmp);
        assert_eq!(loaded, saved);

        let _ = std::fs::remove_file(&tmp);
    }
}
