//! Cross-platform window chrome, theme, and backdrop capabilities for OpenMirasim.
//!
//! - Windows: frameless window (`set_decorations(false)`), Mica Alt / Mica backdrop with
//!   graceful `"gradient"` fallback on Windows 10, and native titlebar dark/light theme sync.
//! - Linux / macOS: native OS decorations (`custom_titlebar: false`, `backdrop: "gradient"`)
//!   with native theme sync.
//! - Mobile (Android / iOS): safe no-op chrome with `custom_titlebar: false` and
//!   `close_to_tray: false`.

use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use tauri::{Theme, WebviewWindow};

/// Platform capabilities reported to the shared web shell so it can conditionally mount
/// the custom Windows frameless titlebar, Mica translucency layer, and tray behavior toggle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopCapabilities {
    pub platform: String,
    pub custom_titlebar: bool,
    pub backdrop: String,
    pub close_to_tray: bool,
}

/// Shared runtime state for desktop window chrome, close-to-tray behavior, and deep links.
pub struct WindowChromeState {
    custom_titlebar: AtomicBool,
    backdrop: Mutex<String>,
    close_to_tray: AtomicBool,
    last_route: Mutex<Option<String>>,
}

impl Default for WindowChromeState {
    fn default() -> Self {
        Self {
            custom_titlebar: AtomicBool::new(cfg!(target_os = "windows")),
            backdrop: Mutex::new("gradient".to_string()),
            close_to_tray: AtomicBool::new(cfg!(desktop)),
            last_route: Mutex::new(None),
        }
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl WindowChromeState {
    /// Records the window chrome capabilities determined during desktop startup.
    pub fn record_window_setup(&self, caps: &DesktopCapabilities) {
        let custom = caps.custom_titlebar;
        self.custom_titlebar.store(custom, Ordering::Relaxed);
        *lock_unpoisoned(&self.backdrop) = caps.backdrop.clone();
    }

    /// Returns the current desktop capability snapshot for the frontend shell.
    pub fn capabilities(&self) -> DesktopCapabilities {
        let backdrop = lock_unpoisoned(&self.backdrop).clone();
        DesktopCapabilities {
            platform: current_platform().to_string(),
            custom_titlebar: self.custom_titlebar.load(Ordering::Relaxed),
            backdrop,
            close_to_tray: self.close_to_tray.load(Ordering::Relaxed),
        }
    }

    /// Returns whether closing the main window should hide it to the system tray.
    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray.load(Ordering::Relaxed)
    }

    /// Updates whether closing the main window hides it to the system tray (desktop only).
    pub fn set_close_to_tray(&self, hide_to_tray: bool) {
        #[cfg(desktop)]
        let effective = hide_to_tray;
        #[cfg(mobile)]
        let effective = {
            let _ = hide_to_tray;
            false
        };
        self.close_to_tray.store(effective, Ordering::Relaxed);
    }

    /// Stores the latest notification deep-link route for tray activation.
    pub fn set_last_notification_route(&self, route: Option<String>) {
        *lock_unpoisoned(&self.last_route) = route;
    }

    /// Consumes and returns the latest notification deep-link route, if any.
    pub fn take_last_notification_route(&self) -> Option<String> {
        lock_unpoisoned(&self.last_route).take()
    }
}

/// Returns the canonical platform name exposed in [`DesktopCapabilities::platform`].
pub fn current_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else {
        "linux"
    }
}

/// Parses a frontend theme string (`"dark"`, `"light"`, `"system"`, or `"auto"`).
pub fn parse_theme(raw: &str) -> Result<Option<Theme>, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dark" => Ok(Some(Theme::Dark)),
        "light" => Ok(Some(Theme::Light)),
        "system" | "auto" => Ok(None),
        other => Err(format!("unsupported theme `{other}`")),
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_backdrop(window: &WebviewWindow, dark: Option<bool>) -> &'static str {
    if window_vibrancy::apply_tabbed(window, dark).is_ok() {
        return "mica";
    }
    if window_vibrancy::apply_mica(window, dark).is_ok() {
        return "mica";
    }
    "gradient"
}

#[cfg(target_os = "windows")]
fn solid_window_bg(is_light: bool) -> tauri::window::Color {
    if is_light {
        tauri::window::Color(232, 238, 247, 255)
    } else {
        tauri::window::Color(17, 22, 38, 255)
    }
}

/// Configures the main window chrome on startup and returns the active capabilities.
pub fn configure_window(window: &WebviewWindow) -> DesktopCapabilities {
    #[cfg(target_os = "windows")]
    {
        let _ = window.set_decorations(false);
        let _ = window.set_shadow(true);
        let initial_light = matches!(window.theme().ok(), Some(Theme::Light));
        let initial_theme = if initial_light {
            Theme::Light
        } else {
            Theme::Dark
        };
        let _ = window.set_theme(Some(initial_theme));
        let backdrop = apply_windows_backdrop(window, Some(!initial_light));
        let bg = if backdrop == "mica" {
            tauri::window::Color(0, 0, 0, 0)
        } else {
            solid_window_bg(initial_light)
        };
        let _ = window.set_background_color(Some(bg));
        DesktopCapabilities {
            platform: current_platform().to_string(),
            custom_titlebar: true,
            backdrop: backdrop.to_string(),
            close_to_tray: true,
        }
    }
    #[cfg(all(desktop, not(target_os = "windows")))]
    {
        let _ = window.set_theme(None);
        DesktopCapabilities {
            platform: current_platform().to_string(),
            custom_titlebar: false,
            backdrop: "gradient".to_string(),
            close_to_tray: true,
        }
    }
    #[cfg(mobile)]
    {
        let _ = window;
        DesktopCapabilities {
            platform: current_platform().to_string(),
            custom_titlebar: false,
            backdrop: "gradient".to_string(),
            close_to_tray: false,
        }
    }
}

/// Applies the requested theme (`"dark"`, `"light"`, or `"system"`) to the window.
pub fn apply_theme(window: &WebviewWindow, theme: &str) -> Result<(), String> {
    let parsed = parse_theme(theme)?;
    #[cfg(desktop)]
    {
        window
            .set_theme(parsed)
            .map_err(|e| format!("failed to set window theme: {e}"))?;
        #[cfg(target_os = "windows")]
        {
            let dark = parsed.map(|t| matches!(t, Theme::Dark));
            let backdrop = apply_windows_backdrop(window, dark);
            if backdrop != "mica" {
                let is_light = match parsed {
                    Some(Theme::Light) => true,
                    None => matches!(window.theme().ok(), Some(Theme::Light)),
                    Some(_) => false,
                };
                let _ = window.set_background_color(Some(solid_window_bg(is_light)));
            }
        }
        Ok(())
    }
    #[cfg(mobile)]
    {
        let _ = (window, parsed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_serialize_to_camel_case() {
        let caps = DesktopCapabilities {
            platform: "windows".to_string(),
            custom_titlebar: true,
            backdrop: "mica".to_string(),
            close_to_tray: true,
        };
        let value = serde_json::to_value(&caps).unwrap();
        assert_eq!(value["platform"], "windows");
        assert_eq!(value["customTitlebar"], true);
        assert_eq!(value["backdrop"], "mica");
        assert_eq!(value["closeToTray"], true);
    }

    #[test]
    fn parses_valid_and_invalid_themes() {
        assert_eq!(parse_theme("dark"), Ok(Some(Theme::Dark)));
        assert_eq!(parse_theme("  DARK "), Ok(Some(Theme::Dark)));
        assert_eq!(parse_theme("light"), Ok(Some(Theme::Light)));
        assert_eq!(parse_theme("Light"), Ok(Some(Theme::Light)));
        assert_eq!(parse_theme("system"), Ok(None));
        assert_eq!(parse_theme("auto"), Ok(None));
        assert!(parse_theme("").is_err());
        assert!(parse_theme("sepia").is_err());
    }

    #[test]
    fn state_tracks_setup_close_behavior_and_route() {
        let state = WindowChromeState::default();
        let initial = state.capabilities();
        assert_eq!(initial.platform, current_platform());
        assert_eq!(initial.backdrop, "gradient");

        let updated = DesktopCapabilities {
            platform: "windows".to_string(),
            custom_titlebar: true,
            backdrop: "mica".to_string(),
            close_to_tray: true,
        };
        state.record_window_setup(&updated);
        let after_setup = state.capabilities();
        assert!(after_setup.custom_titlebar);
        assert_eq!(after_setup.backdrop, "mica");

        state.set_close_to_tray(false);
        assert!(!state.close_to_tray());
        assert!(!state.capabilities().close_to_tray);

        state.set_last_notification_route(Some("/chat/sess_1".to_string()));
        let route = state.take_last_notification_route();
        assert_eq!(route.as_deref(), Some("/chat/sess_1"));
        assert_eq!(state.take_last_notification_route(), None);
    }
}
