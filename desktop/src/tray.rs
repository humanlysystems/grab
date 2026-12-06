//! Menu-bar icon and the mini window it opens (mock 05).

use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Manager, PhysicalPosition, Rect, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};

const TRAY_ID: &str = "grab";
const MINI_LABEL: &str = "mini";
const MINI_WIDTH: f64 = 380.0;
const MINI_HEIGHT: f64 = 440.0;

pub fn setup(app: &AppHandle, visible: bool) -> tauri::Result<()> {
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .icon_as_template(true)
        .tooltip("grab")
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                toggle_mini(tray.app_handle(), rect);
            }
        })
        .build(app)?;
    tray.set_visible(visible)?;

    let mini = WebviewWindowBuilder::new(app, MINI_LABEL, WebviewUrl::App("mini.html".into()))
        .title("grab")
        .inner_size(MINI_WIDTH, MINI_HEIGHT)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .build()?;
    let hidden = mini.clone();
    mini.on_window_event(move |event| {
        if let WindowEvent::Focused(false) = event {
            // A popover closes when focus moves elsewhere.
            let _ = hidden.hide();
        }
    });
    Ok(())
}

pub fn show(app: &AppHandle, visible: bool) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        // The setting is saved either way; a tray the OS refuses only
        // means the mini window stays out of reach until the next launch.
        let _ = tray.set_visible(visible);
    }
    if !visible && let Some(mini) = app.get_webview_window(MINI_LABEL) {
        let _ = mini.hide();
    }
}

/// Opens the mini window centred under the icon, or closes it.
fn toggle_mini(app: &AppHandle, icon: Rect) {
    let Some(mini) = app.get_webview_window(MINI_LABEL) else {
        return;
    };
    if mini.is_visible().unwrap_or(false) {
        let _ = mini.hide();
        return;
    }
    let scale = mini.scale_factor().unwrap_or(1.0);
    let position = icon.position.to_physical::<f64>(scale);
    let size = icon.size.to_physical::<f64>(scale);
    let x = position.x + size.width / 2.0 - MINI_WIDTH * scale / 2.0;
    let y = position.y + size.height;
    let _ = mini.set_position(PhysicalPosition::new(x.max(0.0), y));
    let _ = mini.show();
    let _ = mini.set_focus();
}

/// Brings the main window forward (the mini window's "Open grab").
pub fn show_main(app: &AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.show();
        let _ = main.unminimize();
        let _ = main.set_focus();
    }
    if let Some(mini) = app.get_webview_window(MINI_LABEL) {
        let _ = mini.hide();
    }
}
