//! Styled SVG run-summary card generator and Linux share/clipboard helpers.
//!
//! Renders a self-contained SVG card showing Freefall branding, task request,
//! mode badge, step count, summary, and timestamp, saves it to
//! `$XDG_PICTURES_DIR/Freefall/` (or `~/Pictures/Freefall/`), and optionally
//! copies it to the Wayland (`wl-copy`) or X11 (`xclip`) clipboard.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::history::HistoryItem;

const CARD_WIDTH: usize = 720;
const CARD_HEIGHT: usize = 420;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareResult {
    pub path: PathBuf,
    pub clipboard_backend: Option<&'static str>,
    pub clipboard_warning: Option<String>,
}

/// Escape text safely for XML/SVG element bodies and attribute values.
/// Control characters disallowed in XML 1.0 are replaced with spaces.
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() && !matches!(c, '\t' | '\n' | '\r') => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Format a Unix timestamp (seconds since 1970-01-01) as `YYYY-MM-DD HH:MM UTC`.
pub fn format_timestamp_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// Render a clean, styled SVG run-summary card for a [`HistoryItem`].
pub fn render_share_svg(item: &HistoryItem) -> String {
    let mode_label = if item.mode.trim().is_empty() {
        "dry-run"
    } else {
        item.mode.trim()
    };
    let (mode_bg, mode_fg) = mode_badge_colors(mode_label);

    let status_label = if item.status.trim().is_empty() {
        "done"
    } else {
        item.status.trim()
    };
    let (status_bg, status_fg) = status_badge_colors(status_label);

    let step_count = item.steps.len();
    let steps_label = if step_count == 1 {
        "1 step".to_string()
    } else {
        format!("{step_count} steps")
    };

    let request_text = if item.request.trim().is_empty() {
        "Untitled task"
    } else {
        item.request.trim()
    };
    let request_lines = wrap_lines(request_text, 44, 2);

    let summary_text = if item.summary.trim().is_empty() {
        "Run completed."
    } else {
        item.summary.trim()
    };
    let summary_lines = wrap_lines(summary_text, 68, 4);

    let timestamp_str = format_timestamp_utc(item.timestamp);

    let mut request_svg = String::new();
    for (idx, line) in request_lines.iter().enumerate() {
        let y = 136 + idx * 32;
        request_svg.push_str(&format!(
            "  <text x=\"44\" y=\"{y}\" font-family=\"Inter, system-ui, -apple-system, sans-serif\" font-size=\"24\" font-weight=\"700\" fill=\"#F8FAFC\">{}</text>\n",
            xml_escape(line)
        ));
    }

    let summary_start_y = 136 + request_lines.len() * 32 + 24;
    let mut summary_svg = String::new();
    for (idx, line) in summary_lines.iter().enumerate() {
        let y = summary_start_y + idx * 24;
        summary_svg.push_str(&format!(
            "  <text x=\"44\" y=\"{y}\" font-family=\"Inter, system-ui, -apple-system, sans-serif\" font-size=\"15\" fill=\"#CBD5E1\">{}</text>\n",
            xml_escape(line)
        ));
    }

    let mode_width = (mode_label.chars().count() * 8 + 26).clamp(72, 160);
    let mode_x = CARD_WIDTH - 44 - mode_width;
    let status_width = (status_label.chars().count() * 8 + 24).clamp(64, 140);
    let status_x = mode_x - 10 - status_width;

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{CARD_WIDTH}" height="{CARD_HEIGHT}" viewBox="0 0 {CARD_WIDTH} {CARD_HEIGHT}" role="img" aria-label="Freefall run summary">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#0F172A"/>
      <stop offset="100%" stop-color="#1E293B"/>
    </linearGradient>
    <linearGradient id="drop" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="#38BDF8"/>
      <stop offset="100%" stop-color="#6366F1"/>
    </linearGradient>
  </defs>
  <rect x="0" y="0" width="{CARD_WIDTH}" height="{CARD_HEIGHT}" rx="20" fill="url(#bg)"/>
  <rect x="1" y="1" width="{inner_w}" height="{inner_h}" rx="19" fill="none" stroke="#334155" stroke-width="1.5"/>

  <!-- Freefall brand mark -->
  <path d="M56 38 C56 38 44 53 44 61 A12 12 0 0 0 68 61 C68 53 56 38 56 38 Z" fill="url(#drop)"/>
  <text x="80" y="64" font-family="Inter, system-ui, -apple-system, sans-serif" font-size="20" font-weight="700" fill="#F8FAFC">Freefall</text>

  <!-- Status badge -->
  <rect x="{status_x}" y="42" width="{status_width}" height="28" rx="14" fill="{status_bg}"/>
  <text x="{status_cx}" y="61" text-anchor="middle" font-family="Inter, system-ui, -apple-system, sans-serif" font-size="12" font-weight="600" fill="{status_fg}">{status_escaped}</text>

  <!-- Mode badge -->
  <rect x="{mode_x}" y="42" width="{mode_width}" height="28" rx="14" fill="{mode_bg}"/>
  <text x="{mode_cx}" y="61" text-anchor="middle" font-family="Inter, system-ui, -apple-system, sans-serif" font-size="12" font-weight="600" fill="{mode_fg}">{mode_escaped}</text>

  <line x1="44" y1="92" x2="{line_x2}" y2="92" stroke="#334155" stroke-width="1"/>

  <!-- Task request -->
{request_svg}
  <!-- Summary -->
{summary_svg}
  <line x1="44" y1="348" x2="{line_x2}" y2="348" stroke="#334155" stroke-width="1"/>

  <!-- Footer: step count & timestamp -->
  <rect x="44" y="364" width="96" height="28" rx="14" fill="#0F172A" stroke="#475569" stroke-width="1"/>
  <text x="92" y="383" text-anchor="middle" font-family="Inter, system-ui, -apple-system, sans-serif" font-size="12" font-weight="600" fill="#E2E8F0">{steps_escaped}</text>
  <text x="{line_x2}" y="383" text-anchor="end" font-family="Inter, system-ui, -apple-system, sans-serif" font-size="12" fill="#94A3B8">{ts_escaped}</text>
</svg>
"##,
        inner_w = CARD_WIDTH - 2,
        inner_h = CARD_HEIGHT - 2,
        line_x2 = CARD_WIDTH - 44,
        status_cx = status_x + status_width / 2,
        mode_cx = mode_x + mode_width / 2,
        status_escaped = xml_escape(status_label),
        mode_escaped = xml_escape(mode_label),
        steps_escaped = xml_escape(&steps_label),
        ts_escaped = xml_escape(&timestamp_str),
    )
}

/// Default output directory: `$XDG_PICTURES_DIR/Freefall` or `~/Pictures/Freefall`.
pub fn share_output_dir() -> PathBuf {
    let pictures = std::env::var_os("XDG_PICTURES_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Pictures")
        });
    pictures.join("Freefall")
}

/// Save a rendered SVG run-summary card into `$XDG_PICTURES_DIR/Freefall/` (or `~/Pictures/Freefall/`).
pub fn save_share_svg(item: &HistoryItem) -> Result<PathBuf, String> {
    save_share_svg_to_dir(item, &share_output_dir())
}

/// Save a rendered SVG run-summary card into the specified directory.
pub fn save_share_svg_to_dir(item: &HistoryItem, dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("create share dir {}: {e}", dir.display()))?;
    let slug = slugify(&item.request, 32);
    let filename = if slug.is_empty() {
        format!("freefall-run-{}.svg", item.timestamp)
    } else {
        format!("freefall-run-{}-{slug}.svg", item.timestamp)
    };
    let path = dir.join(filename);
    let svg = render_share_svg(item);
    fs::write(&path, svg).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Copy SVG markup to the Linux clipboard via `wl-copy` (Wayland) or `xclip` (X11).
pub fn copy_svg_to_clipboard(svg: &str) -> Result<&'static str, String> {
    let prefer_wayland = std::env::var_os("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false);

    let candidates: &[(&'static str, &[&str])] = if prefer_wayland {
        &[
            ("wl-copy", &["--type", "image/svg+xml"]),
            ("xclip", &["-selection", "clipboard", "-t", "image/svg+xml"]),
        ]
    } else {
        &[
            ("xclip", &["-selection", "clipboard", "-t", "image/svg+xml"]),
            ("wl-copy", &["--type", "image/svg+xml"]),
        ]
    };

    let mut last_err = String::new();
    for (bin, args) in candidates {
        match pipe_to_command(bin, args, svg.as_bytes()) {
            Ok(()) => return Ok(*bin),
            Err(err) => last_err = err,
        }
    }
    Err(format!(
        "clipboard copy unavailable (tried wl-copy and xclip): {last_err}"
    ))
}

/// Save the run-summary SVG card and optionally copy it to the clipboard.
pub fn share_run(item: &HistoryItem, copy_to_clipboard: bool) -> Result<ShareResult, String> {
    let path = save_share_svg(item)?;
    if !copy_to_clipboard {
        return Ok(ShareResult {
            path,
            clipboard_backend: None,
            clipboard_warning: None,
        });
    }
    let svg = render_share_svg(item);
    match copy_svg_to_clipboard(&svg) {
        Ok(backend) => Ok(ShareResult {
            path,
            clipboard_backend: Some(backend),
            clipboard_warning: None,
        }),
        Err(warn) => Ok(ShareResult {
            path,
            clipboard_backend: None,
            clipboard_warning: Some(warn),
        }),
    }
}

fn pipe_to_command(bin: &str, args: &[&str], data: &[u8]) -> Result<(), String> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{bin}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(data)
            .map_err(|e| format!("{bin} write: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("{bin} wait: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{bin} exited with {status}"))
    }
}

fn mode_badge_colors(mode: &str) -> (&'static str, &'static str) {
    match mode.to_ascii_lowercase().as_str() {
        "drive" => ("#312E81", "#C7D2FE"),
        "background" => ("#064E3B", "#A7F3D0"),
        "guide" => ("#78350F", "#FDE68A"),
        _ => ("#1E3A8A", "#BFDBFE"),
    }
}

fn status_badge_colors(status: &str) -> (&'static str, &'static str) {
    match status.to_ascii_lowercase().as_str() {
        "done" | "ok" | "completed" => ("#14532D", "#BBF7D0"),
        "stopped" | "cancelled" => ("#78350F", "#FDE68A"),
        "error" | "failed" => ("#7F1D1D", "#FECACA"),
        _ => ("#334155", "#E2E8F0"),
    }
}

fn wrap_lines(text: &str, max_chars: usize, max_lines: usize) -> Vec<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() || max_lines == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut truncated = false;

    for word in words {
        let word_len = word.chars().count();
        let cur_len = current.chars().count();
        if current.is_empty() {
            if word_len <= max_chars {
                current.push_str(word);
            } else {
                let take_n = max_chars.saturating_sub(1);
                current = format!("{}…", word.chars().take(take_n).collect::<String>());
                truncated = true;
            }
        } else if cur_len + 1 + word_len <= max_chars {
            current.push(' ');
            current.push_str(word);
        } else if lines.len() + 1 < max_lines {
            lines.push(current);
            if word_len <= max_chars {
                current = word.to_string();
            } else {
                let take_n = max_chars.saturating_sub(1);
                current = format!("{}…", word.chars().take(take_n).collect::<String>());
                truncated = true;
            }
        } else {
            truncated = true;
            break;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if truncated {
        if let Some(last) = lines.last_mut() {
            if !last.ends_with('…') {
                let mut trimmed: String = last
                    .chars()
                    .take(max_chars.saturating_sub(1))
                    .collect();
                trimmed = trimmed.trim_end().to_string();
                trimmed.push('…');
                *last = trimmed;
            }
        }
    }
    lines
}

fn slugify(input: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if out.len() >= max_len {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Howard Hinnant's civil-from-days conversion (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_NONCE: AtomicU64 = AtomicU64::new(0);

    fn test_dir(tag: &str) -> PathBuf {
        let nonce = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
        let base = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".test-tmp"));
        let dir = base.join(format!("share-{tag}-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn xml_escape_escapes_all_special_chars() {
        assert_eq!(
            xml_escape(r#"<a href="x">& 'ok'</a>"#),
            "&lt;a href=&quot;x&quot;&gt;&amp; &#39;ok&#39;&lt;/a&gt;"
        );
    }

    #[test]
    fn timestamp_formats_utc_correctly() {
        assert_eq!(format_timestamp_utc(0), "1970-01-01 00:00 UTC");
        // 2026-12-17 00:00:00 UTC = 1797465600
        assert_eq!(format_timestamp_utc(1_797_465_600), "2026-12-17 00:00 UTC");
    }

    #[test]
    fn render_share_svg_escapes_and_includes_all_fields() {
        let item = HistoryItem {
            timestamp: 1_797_465_600,
            request: "Search <Rust> & \"GTK4\"".into(),
            mode: "drive".into(),
            status: "done".into(),
            summary: "Opened docs & clicked 'Guide'".into(),
            steps: vec!["click 100 200".into(), "type Rust".into()],
        };
        let svg = render_share_svg(&item);
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.contains("Freefall"));
        assert!(svg.contains("drive"));
        assert!(svg.contains("done"));
        assert!(svg.contains("2 steps"));
        assert!(svg.contains("2026-12-17 00:00 UTC"));
        assert!(svg.contains("Search &lt;Rust&gt; &amp; &quot;GTK4&quot;"));
        assert!(svg.contains("Opened docs &amp; clicked &#39;Guide&#39;"));
        assert!(!svg.contains("<Rust>"));
    }

    #[test]
    fn save_share_svg_writes_file_to_target_dir() {
        let dir = test_dir("save");
        let item = HistoryItem {
            timestamp: 1_797_465_600,
            request: "Export weekly report!".into(),
            mode: "dry-run".into(),
            status: "done".into(),
            summary: "Previewed 1 step".into(),
            steps: vec!["press Export".into()],
        };
        let saved = save_share_svg_to_dir(&item, &dir).unwrap();
        assert!(saved.exists());
        assert!(
            saved
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("freefall-run-1797465600-export-weekly-report")
        );
        let content = fs::read_to_string(&saved).unwrap();
        assert!(content.contains("1 step"));

        let _ = fs::remove_dir_all(&dir);
    }
}
