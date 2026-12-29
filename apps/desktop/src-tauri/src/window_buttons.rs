//! Places the macOS close, minimize and zoom buttons on the sidebar's title row.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSWindow, NSWindowButton, NSWindowStyleMask};
use tauri::utils::config::LogicalPosition;

/// Distance from the window's left edge to the close button, in points.
const LEFT: f64 = 16.0;

/// Distance from the window's top edge to the middle of the title row in
/// `Sidebar.tsx`: 9px of padding plus half of the 44px row.
const TITLE_ROW_CENTER: f64 = 31.0;

/// The position to give Tauri so that the buttons are centered on the title row.
///
/// The size of the buttons and of the title bar depends on the macOS version
/// and on the SDK the app was linked with: 16pt in 28pt for SDK 15, 14pt in
/// 32pt for SDK 26 on macOS 27. So the position is measured, not fixed.
///
/// Tauri makes the title bar `y` + the button height tall, and macOS keeps the
/// button at its usual distance from the bottom of the title bar.
pub fn position() -> Option<LogicalPosition> {
    let main_thread = MainThreadMarker::new()?;
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    let button = NSWindow::standardWindowButton_forStyleMask(
        NSWindowButton::CloseButton,
        style,
        main_thread,
    )?
    .frame();
    let button_height = button.size.height;
    // Any rectangle works as the content: a frame adds only the title bar.
    let title_bar_height = NSWindow::frameRectForContentRect_styleMask(button, style, main_thread)
        .size
        .height
        - button_height;

    Some(LogicalPosition {
        x: LEFT,
        y: TITLE_ROW_CENTER + title_bar_height / 2.0 - button_height,
    })
}
