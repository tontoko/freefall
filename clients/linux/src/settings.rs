//! Persistent XDG settings for the Freefall Linux desktop app.
//!
//! Stored at `$XDG_CONFIG_HOME/freefall/settings.json` (or `~/.config/freefall/settings.json`).
//! API keys are NEVER stored in this file; they stay in the Freedesktop Secret Service keyring.

use std::fs;
use std::path::PathBuf;

use freefall_client_core::protocol::{DEFAULT_BRAIN_URL, Mode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureMode {
    #[default]
    Screen,
    App,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CursorSpeed {
    Slow,
    #[default]
    Normal,
    Fast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PointerTolerance {
    Tight,
    #[default]
    Normal,
    Generous,
}

impl PointerTolerance {
    pub fn title(self) -> &'static str {
        match self {
            PointerTolerance::Tight => "Tight",
            PointerTolerance::Normal => "Normal",
            PointerTolerance::Generous => "Generous",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            PointerTolerance::Tight => "Small pointer moves pause the agent immediately.",
            PointerTolerance::Normal => "Deliberate pointer moves pause the agent.",
            PointerTolerance::Generous => "Ignores slight desk bumps; firm moves pause the agent.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TtsEngine {
    #[default]
    System,
    OpenAI,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSpec {
    pub name: &'static str,
    pub default_model: &'static str,
    pub key_env: Option<&'static str>,
}

pub const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        name: "openai",
        default_model: "gpt-5.4",
        key_env: Some("OPENAI_API_KEY"),
    },
    ProviderSpec {
        name: "anthropic",
        default_model: "claude-sonnet-4-6",
        key_env: Some("ANTHROPIC_API_KEY"),
    },
    ProviderSpec {
        name: "gemini",
        default_model: "gemini-3.1-flash-lite",
        key_env: Some("GEMINI_API_KEY"),
    },
    ProviderSpec {
        name: "openrouter",
        default_model: "anthropic/claude-haiku-5.5",
        key_env: Some("OPENROUTER_API_KEY"),
    },
    // The user's ChatGPT plan through the signed-in Codex CLI; an empty model
    // is Codex's own default.
    ProviderSpec {
        name: "chatgpt",
        default_model: "",
        key_env: None,
    },
    ProviderSpec {
        name: "ollama",
        default_model: "qwen2.5vl:7b",
        key_env: None,
    },
    ProviderSpec {
        name: "lmstudio",
        default_model: "local-model",
        key_env: None,
    },
    ProviderSpec {
        name: "vllm",
        default_model: "local-model",
        key_env: None,
    },
    ProviderSpec {
        name: "fake",
        default_model: "demo",
        key_env: None,
    },
];

pub const KEY_ACCOUNTS: &[&str] = &[
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "OPENROUTER_API_KEY",
];

pub const VOICE_LANGUAGES: &[(&str, &str)] = &[
    ("", "Auto-detect"),
    ("en", "English"),
    ("ja", "日本語 (Japanese)"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("zh", "中文"),
    ("ko", "한국어"),
];

pub const CLOUD_VOICES: &[&str] = &["alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer"];

pub fn provider_spec(name: &str) -> &'static ProviderSpec {
    PROVIDERS
        .iter()
        .find(|p| p.name == name)
        .unwrap_or(&PROVIDERS[PROVIDERS.len() - 1])
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    // General & Behaviour
    pub mode: Mode,
    /// 0.0 = Careful, 0.5 = Balanced, 1.0 = Fast
    pub speed: f64,
    pub show_buddy: bool,
    pub follow_cursor: bool,

    // Drawing on screen
    pub drawing_on: bool,
    pub drawings_visible: bool,
    pub cursor_speed: CursorSpeed,

    // Safety
    pub confirm_risky: bool,
    pub countdown_secs: u32,
    pub drive_consent: bool,
    pub pointer_tolerance: PointerTolerance,

    // Brain & Models
    pub brain_url: String,
    pub auto_start_brain: bool,
    pub provider: String,
    pub model: String,
    pub decider: String,

    // Privacy
    pub capture_mode: CaptureMode,
    pub private_app: String,
    pub let_model_see_freefall: bool,
    pub memory_enabled: bool,

    // Voice & TTS
    pub microphone_id: Option<String>,
    pub voice_local: bool,
    pub voice_local_url: String,
    pub voice_language: String,
    pub tts_enabled: bool,
    pub tts_engine: TtsEngine,
    pub tts_voice: String,
    pub tts_rate: f64,

    // Shortcuts
    pub shortcut_talk: String,
    pub shortcut_open: String,
    pub shortcut_stop: String,

    // Startup & Onboarding
    pub launch_at_login: bool,
    pub update_daily: bool,
    pub onboarding_completed: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            mode: Mode::DryRun,
            speed: 0.5,
            show_buddy: true,
            follow_cursor: true,
            drawing_on: true,
            drawings_visible: true,
            cursor_speed: CursorSpeed::Normal,
            confirm_risky: true,
            countdown_secs: 5,
            drive_consent: false,
            pointer_tolerance: PointerTolerance::Normal,
            brain_url: DEFAULT_BRAIN_URL.to_string(),
            auto_start_brain: true,
            provider: "fake".to_string(),
            model: "demo".to_string(),
            decider: "local".to_string(),
            capture_mode: CaptureMode::Screen,
            private_app: String::new(),
            let_model_see_freefall: false,
            memory_enabled: true,
            microphone_id: None,
            voice_local: false,
            voice_local_url: "http://127.0.0.1:8178/inference".to_string(),
            voice_language: String::new(),
            tts_enabled: false,
            tts_engine: TtsEngine::System,
            tts_voice: String::new(),
            tts_rate: 0.5,
            shortcut_talk: crate::shortcuts::DEFAULT_TALK.to_string(),
            shortcut_open: "Super+Shift+F".to_string(),
            shortcut_stop: String::new(),
            launch_at_login: false,
            update_daily: false,
            onboarding_completed: false,
        }
    }
}

impl AppSettings {
    pub fn provider_string(&self) -> String {
        format!("{}:{}", self.provider, self.model)
    }

    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("freefall").join("settings.json")
    }

    pub fn state_dir() -> PathBuf {
        let base = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("state")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("freefall")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::config_path())
    }

    pub fn load_from(path: &PathBuf) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::config_path())
    }

    pub fn save_to(&self, path: &PathBuf) -> Result<(), String> {
        crate::memory::write_private_json(path, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_defaults() {
        let dir = std::env::temp_dir().join(format!("freefall-settings-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        let mut s = AppSettings::default();
        assert_eq!(s.mode, Mode::DryRun);
        assert!(!s.drive_consent);
        assert!(s.confirm_risky);
        assert_eq!(s.provider_string(), "fake:demo");

        s.provider = "gemini".into();
        s.model = "gemini-3.1-flash-lite".into();
        s.drive_consent = true;
        s.countdown_secs = 7;
        s.save_to(&path).unwrap();

        let loaded = AppSettings::load_from(&path);
        assert_eq!(loaded, s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "settings.json must be written with mode 0600");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_lookup_falls_back_to_fake() {
        assert_eq!(provider_spec("openai").key_env, Some("OPENAI_API_KEY"));
        assert_eq!(provider_spec("ollama").key_env, None);
        assert_eq!(provider_spec("unknown").name, "fake");
        let plan = provider_spec("chatgpt");
        let s = AppSettings {
            provider: plan.name.into(),
            model: plan.default_model.into(),
            ..AppSettings::default()
        };
        assert_eq!((s.provider_string().as_str(), plan.key_env), ("chatgpt:", None));
    }
}
