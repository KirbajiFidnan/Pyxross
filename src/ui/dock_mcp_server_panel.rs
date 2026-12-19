//! Floating "MCP Server" dock panel (id 220).
//!
//! Dedicated panel mirroring Tuneross's McpServerPanel: live Start/Stop toggle,
//! status dot, port selector, endpoint URL, client config JSON snippet, and
//! one-click Copy JSON / Copy URL buttons.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use egui::{vec2, CornerRadius, Margin, RichText, Stroke};

use crate::mcp::{client_config_snippet, tools::all_tool_defs, DEFAULT_MCP_PORT};
use crate::ui::panel_dock::nest::{Component, NestContent, NestMode, NestView};
use crate::ui::panel_dock::{
    ButtonStyle, PanelChrome, PanelContent, PanelId, PanelMetadata, PanelPlacement, PanelSpec,
};

/// Dock id for the dedicated MCP Server floating panel.
pub const MCP_SERVER_PANEL_ID: u64 = 220;

const MCP_SERVER_TITLE: &str = "MCP Server";
const MCP_SERVER_MIN_SIZE: egui::Vec2 = vec2(360.0, 290.0);

/// Live runtime state mirrored into the MCP Server panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerView {
    pub running: bool,
    pub port: u16,
    pub requests_served: u64,
    pub last_error: Option<String>,
    pub tool_count: usize,
}

impl Default for McpServerView {
    fn default() -> Self {
        Self {
            running: false,
            port: DEFAULT_MCP_PORT,
            requests_served: 0,
            last_error: None,
            tool_count: all_tool_defs().len(),
        }
    }
}

/// Actions emitted by the MCP Server panel for the App shell to apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpServerEvent {
    SetEnabled(bool),
    SetPort(u16),
    StatusToast(String),
}

#[derive(Clone, Default)]
pub struct McpServerHost {
    pub view: Rc<RefCell<McpServerView>>,
    pub events: Rc<RefCell<Vec<McpServerEvent>>>,
}

impl McpServerHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn take_events(&self) -> Vec<McpServerEvent> {
        self.events.borrow_mut().drain(..).collect()
    }
}

struct McpServerComponent {
    host: McpServerHost,
    copied_until: Option<Instant>,
}

impl Component for McpServerComponent {
    fn ui(&mut self, ui: &mut egui::Ui, _view: &NestView, chrome: &PanelChrome) {
        let mut st = self.host.view.borrow().clone();
        let primary = ui.visuals().text_color();
        let muted = ui.visuals().weak_text_color();
        let border = chrome.colors.panel_border32();
        let running = st.running;
        let endpoint_url = format!("http://127.0.0.1:{}/mcp", st.port);

        ui.spacing_mut().item_spacing.y = 8.0;

        // 1. Live status + Start/Stop toggle card
        egui::Frame::new()
            .fill(chrome.colors.list_bg32())
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let dot_col = if running {
                        chrome.colors.mcp_status_running32()
                    } else {
                        chrome.colors.mcp_status_stopped32()
                    };
                    let (dot_rect, _) =
                        ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 4.5, dot_col);

                    let status_text = if running {
                        "MCP Server: Running"
                    } else {
                        "MCP Server: Stopped"
                    };
                    ui.label(
                        RichText::new(status_text)
                            .strong()
                            .size(12.0)
                            .color(primary),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let toggle_lbl = if running {
                            "Stop Server"
                        } else {
                            "Start Server"
                        };
                        if chrome
                            .button(ui, toggle_lbl, ButtonStyle::toggled(running))
                            .clicked()
                        {
                            self.host
                                .events
                                .borrow_mut()
                                .push(McpServerEvent::SetEnabled(!running));
                        }
                    });
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Port:").size(11.0).color(muted));
                    let mut port_i32 = st.port as i32;
                    let resp = ui.add_enabled(
                        !running,
                        egui::DragValue::new(&mut port_i32)
                            .range(1024..=65535)
                            .speed(1.0),
                    );
                    if resp.changed() {
                        let next_port = port_i32.clamp(1024, 65535) as u16;
                        st.port = next_port;
                        self.host.view.borrow_mut().port = next_port;
                        self.host
                            .events
                            .borrow_mut()
                            .push(McpServerEvent::SetPort(next_port));
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(format!("http://127.0.0.1:{}/mcp", st.port))
                            .monospace()
                            .size(11.0)
                            .color(if running { primary } else { muted }),
                    );
                });

                if let Some(err) = &st.last_error {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(err)
                            .size(10.5)
                            .color(chrome.colors.mcp_status_error32()),
                    );
                }
            });

        // 2. Client setup JSON snippet
        ui.label(
            RichText::new("CLIENT CONFIG JSON (COPY TO mcp_config.json)")
                .size(10.0)
                .strong()
                .color(muted),
        );

        let mut snippet = client_config_snippet(st.port);
        egui::Frame::new()
            .fill(chrome.colors.clear_color32())
            .stroke(Stroke::new(1.0, border))
            .corner_radius(CornerRadius::same(2))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut snippet)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(7)
                        .desired_width(f32::INFINITY)
                        .interactive(true),
                );
            });

        // 3. Copy buttons
        let just_copied = self
            .copied_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false);

        ui.horizontal(|ui| {
            let copy_lbl = if just_copied { "Copied!" } else { "Copy JSON" };
            if chrome
                .button(ui, copy_lbl, ButtonStyle::toggled(just_copied))
                .on_hover_text("Copy MCP server JSON snippet to clipboard")
                .clicked()
            {
                ui.ctx().copy_text(snippet.clone());
                self.copied_until = Some(Instant::now() + Duration::from_secs(2));
                self.host
                    .events
                    .borrow_mut()
                    .push(McpServerEvent::StatusToast(
                        "Copied MCP JSON config to clipboard".to_owned(),
                    ));
            }
            if chrome
                .button(ui, "Copy URL", ButtonStyle::plain())
                .on_hover_text("Copy endpoint URL to clipboard")
                .clicked()
            {
                ui.ctx().copy_text(endpoint_url);
                self.host
                    .events
                    .borrow_mut()
                    .push(McpServerEvent::StatusToast(
                        "Copied MCP URL to clipboard".to_owned(),
                    ));
            }
        });

        ui.separator();
        ui.label(
            RichText::new(format!(
                "{} live tools • Streamable HTTP (JSON-RPC 2.0) • Real-time canvas sync ({} calls)",
                st.tool_count, st.requests_served
            ))
            .size(10.5)
            .color(muted),
        );
    }
}

struct McpServerPanelContent {
    nest: NestContent,
}

impl PanelContent for McpServerPanelContent {
    fn ui(&mut self, ui: &mut egui::Ui, chrome: &PanelChrome) {
        self.nest.ui(ui, chrome);
    }
}

pub fn mcp_server_panel_spec(host: &McpServerHost, floating_rect: egui::Rect) -> PanelSpec {
    let mut nest = NestContent::new(NestMode::Static);
    nest.push(McpServerComponent {
        host: host.clone(),
        copied_until: None,
    });
    PanelSpec {
        id: PanelId::new(MCP_SERVER_PANEL_ID),
        metadata: PanelMetadata {
            resizable: true,
            ..PanelMetadata::new(MCP_SERVER_TITLE, false, MCP_SERVER_MIN_SIZE)
        },
        placement: PanelPlacement::Floating,
        floating_rect,
        content: Box::new(McpServerPanelContent { nest }),
    }
}
