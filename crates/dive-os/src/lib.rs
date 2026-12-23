pub mod runner;
#[cfg(windows)]
pub mod windows_impl;

use anyhow::Result;
use dive_core::skill::UiTarget;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub handle: isize,
    pub title: String,
    pub process_name: String,
    pub is_foreground: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiElement {
    pub id: String,
    pub name: String,
    pub control_type: String,
    pub automation_id: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl UiElement {
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureResult {
    pub width: u32,
    pub height: u32,
    pub grab_ms: u64,
    pub encode_ms: u64,
    pub jpeg_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub display: DisplayInfo,
    pub cursor: (i32, i32),
    pub foreground_window: Option<WindowInfo>,
    pub elements: Vec<UiElement>,
    pub observe_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_base64: Option<String>,
    /// Pixel size of the (downscaled) screenshot. Multiply image coordinates by
    /// `display.width / screenshot_size.0` to get click coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_size: Option<(u32, u32)>,
}

pub trait OsBackend: Send + Sync {
    fn display_info(&self) -> Result<DisplayInfo>;
    fn cursor_pos(&self) -> Result<(i32, i32)>;
    fn list_windows(&self) -> Result<Vec<WindowInfo>>;
    fn foreground_window(&self) -> Result<Option<WindowInfo>>;
    fn focus_window(&self, title_contains: &str) -> Result<WindowInfo>;
    fn close_window(&self, title_contains: &str) -> Result<WindowInfo>;
    fn launch_app(&self, command: &str, args: &[String]) -> Result<()>;
    fn capture_jpeg(&self, max_edge: u32, quality: u8) -> Result<CaptureResult>;
    fn inspect_elements(&self, max_elements: usize) -> Result<Vec<UiElement>>;
    fn element_at_point(&self, x: i32, y: i32) -> Result<Option<UiElement>>;
    fn find_element(&self, target: &UiTarget) -> Result<Option<UiElement>>;
    fn read_window_text(&self, max_chars: usize) -> Result<String>;
    fn click(&self, x: i32, y: i32, button: &str, double_click: bool) -> Result<()>;
    fn type_text(&self, text: &str) -> Result<()>;
    fn press_chord(&self, chord: &str) -> Result<()>;
    fn scroll(&self, x: i32, y: i32, delta_y: i32) -> Result<()>;
    fn get_clipboard(&self) -> Result<String>;
    fn set_clipboard(&self, text: &str) -> Result<()>;
    fn is_left_mouse_down(&self) -> bool;
    fn is_right_mouse_down(&self) -> bool;
    fn is_escape_down(&self) -> bool;
    fn is_caps_lock_on(&self) -> bool;
    /// True when keyboard focus is in a password field, so its contents must not be recorded.
    fn is_password_focused(&self) -> bool;
    /// Returns virtual-key codes currently held down (plus modifier state) for live keyboard recording.
    fn pressed_vks(&self) -> Vec<u16>;
}

#[cfg(windows)]
pub fn default_backend() -> Box<dyn OsBackend> {
    Box::new(windows_impl::WindowsBackend::new())
}

#[cfg(not(windows))]
pub fn default_backend() -> Box<dyn OsBackend> {
    panic!("Non-Windows backend is scheduled for Milestone 2 (macOS ScreenCaptureKit + AX)")
}

/// High-level observe helper used by both CLI and MCP server.
pub fn observe_desktop(
    backend: &dyn OsBackend,
    include_screenshot: bool,
    max_elements: usize,
) -> Result<Observation> {
    let t0 = std::time::Instant::now();
    let display = backend.display_info()?;
    let cursor = backend.cursor_pos().unwrap_or((0, 0));
    let foreground_window = backend.foreground_window().unwrap_or(None);
    let elements = backend.inspect_elements(max_elements).unwrap_or_default();
    let (screenshot_base64, screenshot_size) = if include_screenshot {
        let cap = backend.capture_jpeg(1280, 70)?;
        let encoded = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            &cap.jpeg_bytes,
        );
        (Some(encoded), Some((cap.width, cap.height)))
    } else {
        (None, None)
    };
    Ok(Observation {
        display,
        cursor,
        foreground_window,
        elements,
        observe_ms: t0.elapsed().as_millis() as u64,
        screenshot_base64,
        screenshot_size,
    })
}
