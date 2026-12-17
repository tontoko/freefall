//! CSS theme matching Freefall's macOS design language (Canopy green, Hold amber, Cutaway red).

use gtk4::CssProvider;
use gtk4::gdk::Display;

pub const APP_CSS: &str = r#"
window.freefall-popover {
    border-radius: 12px;
}
.ff-header-title {
    font-weight: 700;
    font-size: 15px;
}
.ff-section-title {
    font-weight: 600;
    font-size: 12px;
    opacity: 0.72;
}
.ff-caption {
    font-size: 11px;
    opacity: 0.72;
}
.ff-mono {
    font-family: monospace;
    font-size: 11px;
}
.ff-card {
    background-color: alpha(@theme_fg_color, 0.05);
    border: 1px solid alpha(@theme_fg_color, 0.12);
    border-radius: 10px;
    padding: 10px;
}
.ff-warning-card {
    background-color: alpha(#e69b00, 0.10);
    border: 1px solid alpha(#e69b00, 0.55);
    border-radius: 10px;
    padding: 10px;
}
.ff-pill-window {
    background-color: rgba(24, 26, 30, 0.94);
    color: #f5f7fa;
    border: 1.5px solid #e69b00;
    border-radius: 14px;
    padding: 12px 16px;
}
.ff-pill-title {
    font-weight: 700;
    font-size: 13px;
    color: #ffffff;
}
.ff-pill-sub {
    font-size: 11px;
    color: #cfd6e0;
}
.ff-status-ready { color: #0fa968; font-weight: 600; }
.ff-status-warn  { color: #e69b00; font-weight: 600; }
.ff-status-err   { color: #e03e3e; font-weight: 600; }
.ff-status-idle  { opacity: 0.65; }
.ff-mic-active {
    background-color: #0fa968;
    color: #ffffff;
    border-radius: 999px;
}
.ff-mic-idle {
    border: 1.5px solid #0fa968;
    color: #0fa968;
    border-radius: 999px;
}
.ff-accent-btn {
    background-color: #0fa968;
    color: #ffffff;
    font-weight: 600;
    border-radius: 8px;
}
.ff-danger-btn {
    background-color: #e03e3e;
    color: #ffffff;
    font-weight: 600;
    border-radius: 8px;
}
.ff-overlay-window {
    background-color: transparent;
}
"#;

pub fn install_css() {
    let provider = CssProvider::new();
    provider.load_from_data(APP_CSS);
    if let Some(display) = Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}
