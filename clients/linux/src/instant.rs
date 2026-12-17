//! Instant commands: model-free local execution for common navigation,
//! scrolling, editing, and app-launch phrases.
//!
//! Ported from Freefall's macOS/Python instant grammar (`src/freefall/instant.py`
//! and `app/Sources/FreefallCore/Protocol.swift`), with Linux keybindings
//! (`ctrl+...`, `alt+left`, `alt+right`) instead of macOS `cmd+...`.
//!
//! Any phrase that looks like a multi-step or ambiguous task ("open the settings
//! and turn on dark mode", "type a reply to Anna", bare "forward") returns `None`
//! so it falls through to the model.

use freefall_client_core::lines::{MAX_OPEN_CHARS as MAX_LINK_CHARS, MAX_TYPE_CHARS};

/// Shown in the popover tooltip and onboarding demo (mirrors macOS `Freefall.instantExamples`).
pub const INSTANT_EXAMPLES: &[&str] = &[
    "scroll down",
    "next tab",
    "zoom in",
    "open Firefox",
    "again",
];

pub const REPEAT_WINDOW_S: f64 = 15.0;
pub const NOTCH_PX: i32 = 120;
pub const DEFAULT_NOTCHES: i32 = 3;
pub const MAX_NOTCHES: i32 = 30;
pub const MAX_OPEN_CHARS: usize = 60;
pub const PAGE_FRACTION: f64 = 0.85;
pub const MAX_PAGES: i32 = 10;

/// Result of matching a user phrase locally without a model call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstantMatch {
    /// Freefall wire command line(s) (`scroll X Y DX DY`, `press ctrl+z`, etc.).
    pub commands: Vec<String>,
    /// Short human-readable summary for the UI / toast / activity log.
    pub summary: String,
}

/// Optional session context for full parity with `src/freefall/instant.py`.
#[derive(Debug, Clone, Default)]
pub struct InstantContext {
    /// Center of the active viewport in frame pixels `(x, y)`.
    pub viewport_center: (i32, i32),
    /// Full viewport height in frame pixels (defaults to `max(viewport_center.1 * 2, 800)`).
    pub viewport_height: Option<i32>,
    /// Pointer position in frame pixels if inside the viewport; scrolls and clicks land here.
    pub pointer: Option<(i32, i32)>,
    /// Last scroll `(timestamp_secs, dx, dy)` for `"again"` / `"a little more"`.
    pub last_scroll: Option<(f64, i32, i32)>,
    /// Current session timestamp in seconds (paired with `last_scroll`).
    pub now_secs: Option<f64>,
    /// Active target/frontmost application name. When `Some`, browser-only shortcuts
    /// (`find`, `back`, `forward`, `reload`, `new tab`) match only for known browsers.
    pub app: Option<String>,
}

impl InstantContext {
    pub fn from_center(viewport_center: (i32, i32)) -> Self {
        Self {
            viewport_center,
            ..Self::default()
        }
    }

    fn effective_point(&self) -> (i32, i32) {
        self.pointer.unwrap_or(self.viewport_center)
    }

    fn effective_height(&self) -> i32 {
        if let Some(h) = self.viewport_height {
            if h > 0 {
                return h;
            }
        }
        if self.viewport_center.1 > 0 {
            self.viewport_center.1.saturating_mul(2)
        } else {
            800
        }
    }
}

/// Match a user phrase locally using `viewport_center` for pointer/scroll coordinates.
///
/// Returns `None` for any phrase that should be handled by the model.
pub fn match_instant(text: &str, viewport_center: (i32, i32)) -> Option<InstantMatch> {
    match_instant_with_context(text, &InstantContext::from_center(viewport_center))
}

/// Match a user phrase locally with full session context (active app, viewport height,
/// pointer position, and recent scroll history for `"again"` / `"a little more"`).
pub fn match_instant_with_context(text: &str, ctx: &InstantContext) -> Option<InstantMatch> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || text.chars().count() > MAX_TYPE_CHARS + 16 {
        return None;
    }

    let request = strip_polite(trimmed);
    if request.is_empty() {
        return None;
    }

    // 1. Check `open <url>` before stripping sentence punctuation so URLs keep
    //    dots in paths/queries, while retrying bare domains without trailing '.'.
    if let Some(rest) = strip_prefix_word_ci(&request, "open") {
        let rest = rest.trim();
        let quoted = unquote_outer(rest);
        if quoted.is_some() || !rest.chars().any(char::is_whitespace) {
            let candidate = quoted.unwrap_or(rest);
            let mut link = instant_link(candidate);
            if quoted.is_none()
                && rest.ends_with('.')
                && !rest.contains('/')
                && !rest.contains('#')
                && !rest.contains('?')
                && !link.as_deref().is_some_and(|l| l.starts_with("https://"))
            {
                if let Some(retry) = instant_link(&rest[..rest.len() - 1]) {
                    if retry.starts_with("https://") {
                        link = Some(retry);
                    }
                }
            }
            if let Some(url) = link {
                if !is_safe_open_url(&url) || url.chars().count() > MAX_LINK_CHARS {
                    return None;
                }
                return Some(InstantMatch {
                    commands: vec![format!("open {}", quote_arg(&url))],
                    summary: format!("Open {url}"),
                });
            }
        }
    }

    // 2. Normalize curly apostrophe and trailing sentence punctuation.
    let s = request
        .replace('’', "'")
        .trim_end_matches(|c: char| matches!(c, ' ' | '\t' | '.' | '!' | '?'))
        .trim()
        .to_string();
    if s.is_empty() {
        return None;
    }

    let low = s.to_lowercase();
    let (verb, rest) = split_first_word(&s);
    let verb_low = verb.to_lowercase();

    // 3. Common app/browser shortcuts (English & Spanish, exact phrasing only).
    //    Quoted words are text to act on, never a shortcut ("search 'undo'").
    if !has_quote_char(&s) {
        let norm = normalize_spanish_accents(&low)
            .trim_start_matches(['¡', '¿'])
            .trim()
            .to_string();
        if let Some((_name, keys, summary, browser_only)) = match_shortcut_phrase(&norm) {
            if browser_only {
                if let Some(ref app) = ctx.app {
                    if !is_browser(app) {
                        // Do not fall through to `open "find bar"`.
                        return None;
                    }
                }
            }
            return Some(InstantMatch {
                commands: vec![format!("press {}", keys.join("+"))],
                summary: summary.to_string(),
            });
        }
    }

    // 4. `type <text>`
    if verb_low == "type" && !rest.is_empty() {
        let body = if let Some(q) = unquote_outer(rest) {
            q
        } else {
            if starts_with_article(rest) || is_tasky(rest) {
                return None;
            }
            rest
        };
        if body.is_empty()
            || body.chars().count() > MAX_TYPE_CHARS
            || body.contains('\n')
            || body.chars().any(char::is_control)
        {
            return None;
        }
        return Some(InstantMatch {
            commands: vec![format!("type {}", quote_arg(body))],
            summary: format!("Type {body}"),
        });
    }

    // 5. `open <app or folder>`
    if verb_low == "open" && !rest.is_empty() {
        let mut name = rest.trim().to_string();
        if let Some(stripped) = strip_prefix_word_ci(&name, "the")
            .or_else(|| strip_prefix_word_ci(&name, "my"))
        {
            name = stripped.trim().to_string();
        }
        if let Some(stripped) = strip_suffix_word_ci(&name, "application")
            .or_else(|| strip_suffix_word_ci(&name, "app"))
        {
            name = stripped.trim().to_string();
        }
        if let Some(stripped) = strip_suffix_word_ci(&name, "folder") {
            name = stripped.trim().to_string();
        }
        let name_low = name.to_lowercase();
        let word_count = name.split_whitespace().count();
        if name.is_empty()
            || name.chars().count() > MAX_OPEN_CHARS
            || word_count > 4
            || !is_valid_open_name(&name)
            || starts_with_article(&name)
            || is_tasky(&name)
            || matches!(
                name_low.as_str(),
                "tab" | "window" | "it" | "this" | "that" | "up" | "a new tab" | "new tab"
            )
        {
            return None;
        }
        return Some(InstantMatch {
            commands: vec![format!("open {}", quote_arg(&name))],
            summary: format!("Open {name}"),
        });
    }

    let (px, py) = ctx.effective_point();
    let tokens: Vec<&str> = low.split_whitespace().collect();

    // 6. Scroll notches: `scroll up|down [by] [N [times|notches|steps|lines] | a little [bit] | a lot | more]`
    if let Some((dir, dy)) = parse_scroll_notches(&tokens) {
        return Some(InstantMatch {
            commands: vec![format!("scroll {px} {py} 0 {dy}")],
            summary: format!("Scroll {dir}"),
        });
    }

    // 7. Page scroll: `scroll|go|move up|down [by] (half [a|of a] | N [full|whole|entire]) page(s)|screen(s)`
    //    and `page up` / `page down`.
    if let Some((dir, pages)) = parse_page_scroll(&tokens) {
        let dy = pages_to_dy(pages, ctx.effective_height());
        return Some(InstantMatch {
            commands: vec![format!("scroll {px} {py} 0 {dy}")],
            summary: format!("Page {dir}"),
        });
    }

    // 8. `another [full] page|screen`, `one more [full] page|screen`, `next [full] page|screen`, `another [one]`
    if let Some(is_bare_another) = parse_another_page(&tokens) {
        if let Some((dx, dy)) = recent_scroll(ctx) {
            return Some(InstantMatch {
                commands: vec![format!("scroll {px} {py} {dx} {dy}")],
                summary: "Scroll again".into(),
            });
        }
        if is_bare_another {
            return None;
        }
        let dy = pages_to_dy(1.0, ctx.effective_height());
        return Some(InstantMatch {
            commands: vec![format!("scroll {px} {py} 0 {dy}")],
            summary: "Page down".into(),
        });
    }

    // 9. Tab switching: `[go|switch to] [the] next|previous|prev tab`
    if let Some(is_next) = parse_tab_switch(&tokens) {
        let (keys, summary) = if is_next {
            ("ctrl+tab", "Next tab")
        } else {
            ("ctrl+shift+tab", "Previous tab")
        };
        return Some(InstantMatch {
            commands: vec![format!("press {keys}")],
            summary: summary.into(),
        });
    }

    // 10. Zoom: `zoom in`, `zoom out`, `reset zoom` / `zoom reset`
    match tokens.as_slice() {
        ["zoom", "in"] => {
            return Some(InstantMatch {
                commands: vec!["press ctrl+=".into()],
                summary: "Zoom in".into(),
            });
        }
        ["zoom", "out"] => {
            return Some(InstantMatch {
                commands: vec!["press ctrl+-".into()],
                summary: "Zoom out".into(),
            });
        }
        ["reset", "zoom"] | ["zoom", "reset"] => {
            return Some(InstantMatch {
                commands: vec!["press ctrl+0".into()],
                summary: "Reset zoom".into(),
            });
        }
        _ => {}
    }

    // 11. `press [the] <key chord> [key|keys]`
    if verb_low == "press" && !rest.is_empty() {
        let mut chord = rest.trim().to_string();
        if let Some(stripped) = strip_prefix_word_ci(&chord, "the") {
            chord = stripped.trim().to_string();
        }
        if let Some(stripped) = strip_suffix_word_ci(&chord, "keys")
            .or_else(|| strip_suffix_word_ci(&chord, "key"))
        {
            chord = stripped.trim().to_string();
        }
        if let Some(keys) = parse_press_chord(&chord) {
            let joined = keys.join("+");
            return Some(InstantMatch {
                commands: vec![format!("press {joined}")],
                summary: format!("Press {joined}"),
            });
        }
    }

    // 12. Click: `[double|right] click [here|there|it|that]`
    if let Some((cmd, summary)) = parse_click(&low, px, py) {
        return Some(InstantMatch {
            commands: vec![cmd],
            summary: summary.into(),
        });
    }

    // 13. Repeat scroll (`again`, `once more`, `keep scrolling`, `a little more`, etc.)
    if let Some(scale) = parse_repeat(&tokens) {
        if let Some((dx, dy)) = recent_scroll(ctx) {
            let sdx = scale_scroll(dx, scale);
            let sdy = scale_scroll(dy, scale);
            let summary = if scale < 1.0 {
                "Scroll a little more"
            } else {
                "Scroll again"
            };
            return Some(InstantMatch {
                commands: vec![format!("scroll {px} {py} {sdx} {sdy}")],
                summary: summary.into(),
            });
        }
    }

    None
}

/// True when `app` (a reported or target app name) is a known web browser
/// (mirrors `is_browser` in `src/freefall/instant.py`).
pub fn is_browser(app: &str) -> bool {
    let trimmed = app.trim().to_ascii_lowercase();
    let name = trimmed.strip_suffix(".exe").unwrap_or(&trimmed).trim();
    const EXACT: &[&str] = &[
        "chrome",
        "msedge",
        "edge",
        "arc",
        "orion",
        "zen",
        "zen browser",
        "duckduckgo",
        "librewolf",
        "waterfox",
        "floorp",
        "vivaldi",
        "sigmaos",
        "dia",
        "comet",
        "thorium",
        "yandex",
        "whale",
        "naver whale",
        "epiphany",
        "gnome web",
        "konqueror",
    ];
    if EXACT.contains(&name) {
        return true;
    }
    const FAMILIES: &[&str] = &[
        "google chrome",
        "chromium",
        "microsoft edge",
        "mozilla firefox",
        "firefox",
        "safari",
        "brave browser",
        "brave",
        "opera",
    ];
    FAMILIES
        .iter()
        .any(|fam| name == *fam || name.strip_prefix(fam).is_some_and(|r| r.starts_with(' ')))
}

// ------------------------------------------------------------------ helpers

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn strip_ascii_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let start = s.len().checked_sub(suffix.len())?;
    let tail = s.get(start..)?;
    if tail.eq_ignore_ascii_case(suffix) {
        Some(&s[..start])
    } else {
        None
    }
}

fn strip_polite(input: &str) -> String {
    let mut s = input.trim();
    loop {
        if let Some(rest) = strip_ascii_prefix_ci(s, "please ") {
            s = rest.trim_start();
        } else if let Some(rest) = strip_ascii_prefix_ci(s, "can you ") {
            s = rest.trim_start();
        } else if let Some(rest) = strip_ascii_prefix_ci(s, "could you ") {
            s = rest.trim_start();
        } else if let Some(rest) = strip_ascii_prefix_ci(s, "hey freefall") {
            let after = rest.trim_start_matches([',', ' ', '\t']);
            if after.len() < rest.len() {
                s = after;
            } else {
                break;
            }
        } else if let Some(rest) = strip_ascii_prefix_ci(s, "freefall") {
            let after = rest.trim_start_matches([',', ' ', '\t']);
            if after.len() < rest.len() {
                s = after;
            } else {
                break;
            }
        } else {
            break;
        }
    }

    // Trailing ` please[.!]*`
    let trimmed_punct = s.trim_end_matches(['.', '!']);
    if let Some(before) = strip_ascii_suffix_ci(trimmed_punct, " please") {
        before.trim_end().trim_end_matches(',').trim_end().to_string()
    } else {
        s.to_string()
    }
}

fn split_first_word(s: &str) -> (&str, &str) {
    let s = s.trim();
    match s.find(char::is_whitespace) {
        Some(idx) => (&s[..idx], s[idx..].trim()),
        None => (s, ""),
    }
}

fn strip_prefix_word_ci<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let (first, rest) = split_first_word(s);
    if first.eq_ignore_ascii_case(word) && !rest.is_empty() {
        Some(rest)
    } else {
        None
    }
}

fn strip_suffix_word_ci<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let s = s.trim();
    let idx = s.rfind(char::is_whitespace)?;
    let last = s[idx..].trim();
    if last.eq_ignore_ascii_case(word) {
        Some(s[..idx].trim_end())
    } else {
        None
    }
}

fn unquote_outer(s: &str) -> Option<&str> {
    let s = s.trim();
    if s.len() < 2 {
        return None;
    }
    if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')) {
        return Some(&s[1..s.len() - 1]);
    }
    if let Some(inner) = s.strip_prefix('“').and_then(|r| r.strip_suffix('”')) {
        return Some(inner);
    }
    if let Some(inner) = s.strip_prefix('“').and_then(|r| r.strip_suffix('“')) {
        return Some(inner);
    }
    None
}

fn has_quote_char(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '«' | '»'))
}

fn quote_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn normalize_spanish_accents(s: &str) -> String {
    s.replace("a\u{0301}", "á")
        .replace("e\u{0301}", "é")
        .replace("i\u{0301}", "í")
        .replace("o\u{0301}", "ó")
        .replace("u\u{0301}", "ú")
        .replace("n\u{0303}", "ñ")
}

fn starts_with_article(s: &str) -> bool {
    let (first, _) = split_first_word(s);
    matches!(
        first.to_ascii_lowercase().as_str(),
        "a" | "an" | "the" | "my" | "some" | "this" | "that" | "new"
    )
}

fn is_tasky(s: &str) -> bool {
    if s.chars().any(|c| matches!(c, ',' | ';' | ':' | '!' | '?')) {
        return true;
    }
    s.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "and"
                    | "then"
                    | "in"
                    | "into"
                    | "on"
                    | "onto"
                    | "to"
                    | "with"
                    | "for"
                    | "from"
                    | "at"
                    | "about"
                    | "after"
                    | "before"
                    | "until"
                    | "so"
                    | "that"
                    | "which"
                    | "if"
            )
        })
}

fn is_valid_open_name(name: &str) -> bool {
    name.chars().all(|c| {
        c.is_alphanumeric() || matches!(c, ' ' | '.' | '\'' | '&' | '+' | '~' | '/' | '-' | '_')
    })
}

/// Recognize URLs or bare domains for `open` (mirrors `open_links.instant_link`).
fn instant_link(name: &str) -> Option<String> {
    let host_end = name.find(['/', '#', '?']).unwrap_or(name.len());
    let host = &name[..host_end];
    let (domain, port) = match host.split_once(':') {
        Some((d, p)) => (d, Some(p)),
        None => (host, None),
    };
    let domain_low = domain.to_ascii_lowercase();
    let dot_count = domain_low.matches('.').count();
    let local_bundle = (domain_low.starts_with("com.")
        || domain_low.starts_with("org.")
        || domain_low.starts_with("net.")
        || domain_low.starts_with("io."))
        && dot_count >= 2;
    let local_ext = [".app", ".exe", ".txt", ".md", ".pdf", ".docx", ".xlsx"]
        .iter()
        .any(|ext| domain_low.ends_with(ext));
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if !local_bundle && !local_ext && port_ok && is_domain_with_known_tld(&domain_low) {
        return Some(format!("https://{name}"));
    }
    if has_scheme(name) {
        return Some(name.to_string());
    }
    None
}

fn has_scheme(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn is_domain_with_known_tld(domain: &str) -> bool {
    let Some((_, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    const TLDS: &[&str] = &[
        "com", "org", "net", "edu", "gov", "io", "co", "dev", "ai", "jp", "uk", "de", "fr", "es",
        "ca", "au", "nl", "se", "ch", "it", "br", "in", "kr", "cn", "eu", "info", "me", "tv", "gg",
        "sh", "xyz", "page", "site", "news", "wiki", "so", "fm", "ly",
    ];
    if !TLDS.contains(&tld) {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

fn is_safe_open_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    let scheme_low = scheme.to_ascii_lowercase();
    if !matches!(scheme_low.as_str(), "http" | "https" | "mailto") {
        return false;
    }
    if url
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '\\' | '"' | '<' | '>') || c.is_control())
    {
        return false;
    }
    if scheme_low == "mailto" {
        !rest.starts_with("//") && !rest.contains('#') && rest.contains('@')
    } else {
        let Some(after) = rest.strip_prefix("//") else {
            return false;
        };
        let authority = after.split(['/', '?', '#']).next().unwrap_or("");
        !authority.is_empty() && !authority.contains('@') && !authority.ends_with(':')
    }
}

/// Match English & Spanish instant shortcut phrases, returning
/// `(id, linux_keys, summary, browser_only)`.
fn match_shortcut_phrase(
    s: &str,
) -> Option<(&'static str, &'static [&'static str], &'static str, bool)> {
    // Collapse internal whitespace runs to single spaces.
    let compact: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let phrase = compact.as_str();

    // Browser-only shortcuts (matching `BROWSER_ONLY` in `instant.py`)
    match phrase {
        // Find
        "find"
        | "find on page"
        | "find in page"
        | "find on this page"
        | "find on the page"
        | "find in this page"
        | "find in the page"
        | "open find"
        | "open the find"
        | "open find bar"
        | "open the find bar"
        | "show find"
        | "show the find"
        | "show find bar"
        | "show the find bar"
        | "search this page"
        | "search the page"
        | "search on this page"
        | "search on the page"
        | "abre barra de búsqueda"
        | "abra barra de búsqueda"
        | "abre la barra de búsqueda"
        | "abra la barra de búsqueda"
        | "abre barra de busqueda"
        | "abra barra de busqueda"
        | "abre la barra de busqueda"
        | "abra la barra de busqueda"
        | "buscar en la página"
        | "buscar en esta página"
        | "buscar en la pagina"
        | "buscar en esta pagina" => return Some(("find", &["ctrl", "f"], "Find on page", true)),

        // Back
        "back"
        | "go back"
        | "go back a page"
        | "atrás"
        | "atras"
        | "ir atrás"
        | "ir atras"
        | "vuelve atrás"
        | "vuelve atras"
        | "volver"
        | "volver atrás"
        | "volver atras"
        | "regresar" => return Some(("back", &["alt", "left"], "Go back", true)),

        // Forward (note: bare "forward" intentionally excluded, could mean forwarding email)
        "go forward" | "adelante" | "ir adelante" | "avanzar" => {
            return Some(("forward", &["alt", "right"], "Go forward", true));
        }

        // Reload
        "reload"
        | "reload the page"
        | "reload this page"
        | "refresh"
        | "refresh the page"
        | "refresh this page"
        | "recarga"
        | "recargar"
        | "actualiza"
        | "actualizar"
        | "recarga la página"
        | "recarga esta página"
        | "recargar la página"
        | "recargar esta página"
        | "actualiza la página"
        | "actualiza esta página"
        | "actualizar la página"
        | "actualizar esta página"
        | "recarga la pagina"
        | "recarga esta pagina"
        | "recargar la pagina"
        | "recargar esta pagina"
        | "actualiza la pagina"
        | "actualiza esta pagina"
        | "actualizar la pagina"
        | "actualizar esta pagina" => return Some(("reload", &["ctrl", "r"], "Reload page", true)),

        // New tab
        "new tab"
        | "a new tab"
        | "open new tab"
        | "open a new tab"
        | "nueva pestaña"
        | "una nueva pestaña"
        | "abre nueva pestaña"
        | "abra nueva pestaña"
        | "abre una nueva pestaña"
        | "abra una nueva pestaña"
        | "nueva pestana"
        | "una nueva pestana"
        | "abre nueva pestana"
        | "abra nueva pestana"
        | "abre una nueva pestana"
        | "abra una nueva pestana" => return Some(("new_tab", &["ctrl", "t"], "New tab", true)),

        // Close tab
        "close tab"
        | "close this tab"
        | "close the tab"
        | "cerrar pestaña"
        | "cerrar la pestaña"
        | "cerrar esta pestaña" => return Some(("close_tab", &["ctrl", "w"], "Close tab", true)),

        // Global editing shortcuts (work in any app)
        "undo"
        | "undo that"
        | "undo it"
        | "undo this"
        | "deshacer"
        | "deshace"
        | "deshacer eso"
        | "deshace eso" => return Some(("undo", &["ctrl", "z"], "Undo", false)),

        "redo"
        | "redo that"
        | "redo it"
        | "redo this"
        | "rehacer"
        | "rehace"
        | "rehacer eso"
        | "rehace eso" => return Some(("redo", &["ctrl", "shift", "z"], "Redo", false)),

        "copy" | "copy that" | "copy it" | "copy this" | "copiar" | "copiar eso" => {
            return Some(("copy", &["ctrl", "c"], "Copy", false));
        }

        "paste" | "paste that" | "paste it" | "paste this" | "pegar" | "pegar eso" => {
            return Some(("paste", &["ctrl", "v"], "Paste", false));
        }

        "cut" | "cut that" | "cut it" | "cut this" | "cortar" | "cortar eso" => {
            return Some(("cut", &["ctrl", "x"], "Cut", false));
        }

        "select all" | "seleccionar todo" => {
            return Some(("select_all", &["ctrl", "a"], "Select all", false));
        }

        "save" | "save this" | "save it" | "save the file" | "guardar" => {
            return Some(("save", &["ctrl", "s"], "Save", false));
        }

        _ => None,
    }
}

fn parse_scroll_notches(tokens: &[&str]) -> Option<(&'static str, i32)> {
    if tokens.first().copied() != Some("scroll") {
        return None;
    }
    let (dir, sign) = match tokens.get(1).copied()? {
        "down" => ("down", 1),
        "up" => ("up", -1),
        _ => return None,
    };
    let rest = &tokens[2..];
    let notches = match rest {
        [] => DEFAULT_NOTCHES,
        ["more"] => DEFAULT_NOTCHES,
        ["a", "little"] | ["a", "bit"] | ["a", "little", "bit"] => 1,
        ["a", "lot"] => 8,
        [n] | ["by", n]
        | [n, "times" | "notches" | "steps" | "lines"]
        | ["by", n, "times" | "notches" | "steps" | "lines"] => {
            let v = n.parse::<i32>().ok()?;
            if !(1..=MAX_NOTCHES).contains(&v) {
                return None;
            }
            v
        }
        _ => return None,
    };
    Some((dir, sign * notches * NOTCH_PX))
}

fn parse_page_scroll(tokens: &[&str]) -> Option<(&'static str, f64)> {
    if let ["page", dir @ ("up" | "down")] = tokens {
        return Some((
            if *dir == "down" { "down" } else { "up" },
            if *dir == "down" { 1.0 } else { -1.0 },
        ));
    }
    if !matches!(tokens.first().copied(), Some("scroll" | "go" | "move")) {
        return None;
    }
    let (dir, sign) = match tokens.get(1).copied()? {
        "down" => ("down", 1.0),
        "up" => ("up", -1.0),
        _ => return None,
    };
    let mut rest = &tokens[2..];
    if rest.first().copied() == Some("by") {
        rest = &rest[1..];
    }
    let last = *rest.last()?;
    if !matches!(last, "page" | "pages" | "screen" | "screens") {
        return None;
    }
    let qty = &rest[..rest.len() - 1];
    match qty {
        ["half"] | ["half", "a"] | ["half", "of", "a"] => Some((dir, sign * 0.5)),
        [num] | [num, "full" | "whole" | "entire"] => {
            let n = match *num {
                "a" | "one" => 1,
                "two" => 2,
                "three" => 3,
                "four" => 4,
                "five" => 5,
                other => other.parse::<i32>().ok()?,
            };
            if !(1..=MAX_PAGES).contains(&n) {
                return None;
            }
            Some((dir, sign * f64::from(n)))
        }
        _ => None,
    }
}

/// Returns `Some(true)` for bare `"another"` / `"another one"`, `Some(false)` for
/// `"another|one more|next [full] page|screen"`.
fn parse_another_page(tokens: &[&str]) -> Option<bool> {
    match tokens {
        ["another"] | ["another", "one"] => Some(true),
        ["another", "page" | "screen"]
        | ["another", "full", "page" | "screen"]
        | ["one", "more", "page" | "screen"]
        | ["one", "more", "full", "page" | "screen"]
        | ["next", "page" | "screen"]
        | ["next", "full", "page" | "screen"] => Some(false),
        _ => None,
    }
}

fn parse_tab_switch(tokens: &[&str]) -> Option<bool> {
    let mut t = tokens;
    if matches!(t, ["go" | "switch", "to", ..]) {
        t = &t[2..];
    }
    if t.first().copied() == Some("the") {
        t = &t[1..];
    }
    match t {
        ["next", "tab"] => Some(true),
        ["previous" | "prev", "tab"] => Some(false),
        _ => None,
    }
}

fn parse_press_chord(chord: &str) -> Option<Vec<String>> {
    let words: Vec<&str> = chord
        .split(|c: char| c.is_whitespace() || c == '+')
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() || words.len() > 5 {
        return None;
    }
    let mut out = Vec::with_capacity(words.len());
    for raw in words {
        let key = normalize_press_key(raw)?;
        out.push(key);
    }
    Some(out)
}

fn normalize_press_key(raw: &str) -> Option<String> {
    let k = raw.to_ascii_lowercase();
    let mapped = match k.as_str() {
        "ctrl" | "control" | "ctl" | "⌃" => "ctrl",
        "alt" | "option" | "opt" | "⌥" => "alt",
        "shift" | "⇧" => "shift",
        "super" | "cmd" | "command" | "meta" | "win" | "⌘" => "super",
        "return" | "enter" | "ret" | "↩" => "return",
        "escape" | "esc" => "escape",
        "tab" => "tab",
        "space" | "spacebar" => "space",
        "backspace" | "bksp" | "delete" => "delete",
        "del" | "forwarddelete" => "forwarddelete",
        "home" => "home",
        "end" => "end",
        "pageup" | "pgup" | "page_up" => "pageup",
        "pagedown" | "pgdn" | "page_down" => "pagedown",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "minus" => "-",
        "equal" | "equals" => "=",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        "backslash" => "\\",
        "semicolon" => ";",
        "quote" => "'",
        "backtick" | "grave" => "`",
        _ => {
            if let Some(n) = k.strip_prefix('f').and_then(|s| s.parse::<u32>().ok()) {
                if (1..=12).contains(&n) {
                    return Some(k);
                }
            }
            let mut chars = k.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                if c.is_ascii_alphanumeric()
                    || matches!(
                        c,
                        '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/' | '`'
                    )
                {
                    return Some(c.to_string());
                }
            }
            return None;
        }
    };
    Some(mapped.to_string())
}

fn parse_click(low: &str, x: i32, y: i32) -> Option<(String, &'static str)> {
    let normalized = low.replace('-', " ");
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    match tokens.as_slice() {
        ["click"] | ["click", "here" | "there" | "it" | "that"] => {
            Some((format!("click {x} {y}"), "Click"))
        }
        ["double", "click"] | ["double", "click", "here" | "there" | "it" | "that"] => {
            Some((format!("double {x} {y}"), "Double click"))
        }
        ["right", "click"] | ["right", "click", "here" | "there" | "it" | "that"] => {
            Some((format!("click {x} {y} right"), "Right click"))
        }
        _ => None,
    }
}

fn parse_repeat(tokens: &[&str]) -> Option<f64> {
    match tokens {
        ["again"]
        | ["once", "more"]
        | ["one", "more", "time"]
        | ["keep", "going"]
        | ["keep", "scrolling"]
        | ["scroll", "more"]
        | ["more"] => Some(1.0),
        ["little" | "tiny" | "bit" | "wee", "more"]
        | ["a", "little" | "tiny" | "bit" | "wee", "more"]
        | ["little" | "tiny" | "bit" | "wee", "bit", "more"]
        | ["a", "little" | "tiny" | "bit" | "wee", "bit", "more"] => Some(0.5),
        _ => None,
    }
}

fn recent_scroll(ctx: &InstantContext) -> Option<(i32, i32)> {
    let (t, dx, dy) = ctx.last_scroll?;
    let now = ctx.now_secs?;
    let elapsed = now - t;
    if (0.0..=REPEAT_WINDOW_S).contains(&elapsed) && (dx != 0 || dy != 0) {
        Some((dx, dy))
    } else {
        None
    }
}

fn pages_to_dy(pages: f64, height: i32) -> i32 {
    let mag = (pages.abs() * f64::from(height) * PAGE_FRACTION)
        .round()
        .max(f64::from(NOTCH_PX)) as i32;
    if pages < 0.0 { -mag } else { mag }
}

fn scale_scroll(v: i32, k: f64) -> i32 {
    if v == 0 {
        return 0;
    }
    let mag = ((f64::from(v.abs()) * k).round() as i32).max(40);
    if v < 0 { -mag } else { mag }
}

// ------------------------------------------------------------------ unit tests

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::lines;

    const CENTER: (i32, i32) = (640, 400);

    fn assert_valid_wire_lines(m: &InstantMatch) {
        assert!(!m.commands.is_empty());
        for cmd in &m.commands {
            assert!(
                lines::parse(cmd).is_ok(),
                "generated command {cmd:?} failed core line parser"
            );
        }
    }

    #[test]
    fn matches_scroll_and_page_commands() {
        let down = match_instant("scroll down", CENTER).unwrap();
        assert_eq!(down.commands, vec!["scroll 640 400 0 360"]);
        assert_valid_wire_lines(&down);

        let up = match_instant("scroll up", CENTER).unwrap();
        assert_eq!(up.commands, vec!["scroll 640 400 0 -360"]);

        let five = match_instant("scroll down 5 lines", CENTER).unwrap();
        assert_eq!(five.commands, vec!["scroll 640 400 0 600"]);

        let little = match_instant("scroll up a little bit", CENTER).unwrap();
        assert_eq!(little.commands, vec!["scroll 640 400 0 -120"]);

        let lot = match_instant("scroll down a lot", CENTER).unwrap();
        assert_eq!(lot.commands, vec!["scroll 640 400 0 960"]);

        // Height inferred from CENTER.1 * 2 = 800 -> 800 * 0.85 = 680.
        let pg = match_instant("page down", CENTER).unwrap();
        assert_eq!(pg.commands, vec!["scroll 640 400 0 680"]);

        let half = match_instant("scroll up half a page", CENTER).unwrap();
        assert_eq!(half.commands, vec!["scroll 640 400 0 -340"]);

        let two_pages = match_instant("go down 2 full pages", CENTER).unwrap();
        assert_eq!(two_pages.commands, vec!["scroll 640 400 0 1360"]);

        // Exceeding MAX_NOTCHES / MAX_PAGES falls through to model.
        assert_eq!(match_instant("scroll down 99", CENTER), None);
        assert_eq!(match_instant("scroll down 20 pages", CENTER), None);
    }

    #[test]
    fn matches_linux_ctrl_and_alt_shortcuts() {
        let cases = [
            ("next tab", "press ctrl+tab"),
            ("switch to the previous tab", "press ctrl+shift+tab"),
            ("zoom in", "press ctrl+="),
            ("zoom out", "press ctrl+-"),
            ("reset zoom", "press ctrl+0"),
            ("go back", "press alt+left"),
            ("go forward", "press alt+right"),
            ("reload the page", "press ctrl+r"),
            ("open a new tab", "press ctrl+t"),
            ("close tab", "press ctrl+w"),
            ("open the find bar", "press ctrl+f"),
            ("undo", "press ctrl+z"),
            ("redo that", "press ctrl+shift+z"),
            ("copy", "press ctrl+c"),
            ("paste", "press ctrl+v"),
            ("cut", "press ctrl+x"),
            ("select all", "press ctrl+a"),
            ("save", "press ctrl+s"),
        ];
        for (phrase, expected) in cases {
            let m = match_instant(phrase, CENTER)
                .unwrap_or_else(|| panic!("expected instant match for {phrase:?}"));
            assert_eq!(m.commands, vec![expected], "phrase: {phrase:?}");
            assert_valid_wire_lines(&m);
        }
    }

    #[test]
    fn normalizes_case_punctuation_and_polite_wrappers() {
        let m1 = match_instant("  Please, Scroll Down!  ", CENTER);
        assert_eq!(m1, None, "comma after please is not stripped by macOS grammar");

        let m2 = match_instant("Please scroll down.", CENTER).unwrap();
        assert_eq!(m2.commands, vec!["scroll 640 400 0 360"]);

        let m3 = match_instant("Hey Freefall, could you GO BACK please!", CENTER).unwrap();
        assert_eq!(m3.commands, vec!["press alt+left"]);

        let m4 = match_instant("Freefall, copy that, please.", CENTER).unwrap();
        assert_eq!(m4.commands, vec!["press ctrl+c"]);
    }

    #[test]
    fn matches_spanish_variants_including_decomposed_accents() {
        assert_eq!(
            match_instant("buscar en esta página", CENTER).unwrap().commands,
            vec!["press ctrl+f"]
        );
        // Decomposed combining acute accent on `a` (`atra\u{0301}s`) + inverted exclamation
        assert_eq!(
            match_instant("¡ir atra\u{0301}s!", CENTER).unwrap().commands,
            vec!["press alt+left"]
        );
        assert_eq!(
            match_instant("ir adelante", CENTER).unwrap().commands,
            vec!["press alt+right"]
        );
        assert_eq!(
            match_instant("recargar la página", CENTER).unwrap().commands,
            vec!["press ctrl+r"]
        );
        assert_eq!(
            match_instant("abre una nueva pestaña", CENTER).unwrap().commands,
            vec!["press ctrl+t"]
        );
        assert_eq!(
            match_instant("deshacer eso", CENTER).unwrap().commands,
            vec!["press ctrl+z"]
        );
    }

    #[test]
    fn enforces_browser_only_guard_when_app_context_is_known() {
        let browser_ctx = InstantContext {
            viewport_center: CENTER,
            app: Some("Mozilla Firefox".into()),
            ..InstantContext::default()
        };
        assert_eq!(
            match_instant_with_context("open the find bar", &browser_ctx)
                .unwrap()
                .commands,
            vec!["press ctrl+f"]
        );

        let editor_ctx = InstantContext {
            viewport_center: CENTER,
            app: Some("Code".into()),
            ..InstantContext::default()
        };
        // Must NOT fall through to `open "find bar"` in a non-browser app!
        assert_eq!(match_instant_with_context("open the find bar", &editor_ctx), None);
        assert_eq!(match_instant_with_context("go back", &editor_ctx), None);
        // Global editing shortcuts still work in non-browser apps.
        assert_eq!(
            match_instant_with_context("undo", &editor_ctx).unwrap().commands,
            vec!["press ctrl+z"]
        );
    }

    #[test]
    fn matches_open_type_press_and_click() {
        let open_app = match_instant("open Firefox", CENTER).unwrap();
        assert_eq!(open_app.commands, vec![r#"open "Firefox""#]);
        assert_valid_wire_lines(&open_app);

        let open_url = match_instant("Open example.com.", CENTER).unwrap();
        assert_eq!(open_url.commands, vec![r#"open "https://example.com""#]);

        // Unsafe URL scheme must be rejected.
        assert_eq!(match_instant("open javascript:alert(1)", CENTER), None);

        let typed = match_instant("type \"hello, world!\"", CENTER).unwrap();
        assert_eq!(typed.commands, vec![r#"type "hello, world!""#]);
        assert_valid_wire_lines(&typed);

        let press = match_instant("press ctrl+shift+k", CENTER).unwrap();
        assert_eq!(press.commands, vec!["press ctrl+shift+k"]);
        assert_valid_wire_lines(&press);

        let click = match_instant("double click here", CENTER).unwrap();
        assert_eq!(click.commands, vec!["double 640 400"]);
        assert_valid_wire_lines(&click);

        let rclick = match_instant("right-click it", CENTER).unwrap();
        assert_eq!(rclick.commands, vec!["click 640 400 right"]);
        assert_valid_wire_lines(&rclick);
    }

    #[test]
    fn supports_contextual_repeat_within_window() {
        let ctx = InstantContext {
            viewport_center: CENTER,
            last_scroll: Some((100.0, 0, 360)),
            now_secs: Some(110.0),
            ..InstantContext::default()
        };
        assert_eq!(
            match_instant_with_context("again", &ctx).unwrap().commands,
            vec!["scroll 640 400 0 360"]
        );
        assert_eq!(
            match_instant_with_context("a little more", &ctx)
                .unwrap()
                .commands,
            vec!["scroll 640 400 0 180"]
        );

        // Expired (> 15s) returns None.
        let expired = InstantContext {
            now_secs: Some(120.0),
            ..ctx
        };
        assert_eq!(match_instant_with_context("again", &expired), None);
    }

    #[test]
    fn rejects_tasky_and_ambiguous_non_matches() {
        let non_matches = [
            "",
            "   ",
            "scroll down\nand click",
            "open the settings and turn on dark mode",
            "type a reply to Anna",
            "forward", // bare forward could mean forwarding an email
            "find Jev on this page",
            "go back to the inbox",
            "search 'undo'",
            "open tab",
            "open it",
            "another", // bare another without prior scroll
        ];
        for phrase in non_matches {
            assert_eq!(
                match_instant(phrase, CENTER),
                None,
                "expected None for non-instant phrase {phrase:?}"
            );
        }
    }

    #[test]
    fn instant_examples_are_non_empty() {
        assert!(!INSTANT_EXAMPLES.is_empty());
        // Every example except contextual "again" matches standalone.
        for &ex in INSTANT_EXAMPLES {
            if ex != "again" {
                assert!(
                    match_instant(ex, CENTER).is_some(),
                    "example {ex:?} should match locally"
                );
            }
        }
    }
}
