//! Spoken replies (TTS) for Linux.
//!
//! Mirrors macOS `Speech.swift`:
//! - System TTS (offline, nothing leaves the computer): `spd-say` or `espeak-ng` / `espeak`.
//! - OpenAI cloud TTS (when enabled and `OPENAI_API_KEY` is saved): streams PCM from `curl`
//!   directly to `pw-play`/`paplay`/`aplay` without invoking a shell or putting secrets in `argv`.
//! - Instant cancellation via `stop()` when the user presses Esc or holds Push-to-Talk.

use std::io::Write;
use std::process::{Child, Command, Stdio};

use crate::keyring;
use crate::settings::{AppSettings, TtsEngine};

pub struct SpeechPlayer {
    children: Vec<Child>,
}

impl Default for SpeechPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechPlayer {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
        }
    }

    /// Speak `text` according to `settings`. Any prior utterance is stopped immediately.
    pub fn speak(&mut self, text: &str, settings: &AppSettings) {
        self.stop();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        match settings.tts_engine {
            TtsEngine::OpenAI => {
                if let Some(key) =
                    keyring::get_key("OPENAI_API_KEY").or_else(|| std::env::var("OPENAI_API_KEY").ok())
                {
                    if self.speak_openai(trimmed, &key, settings).is_ok() {
                        return;
                    }
                }
                // Fallback to local system speech if OpenAI key is missing.
                let _ = self.speak_system(trimmed, settings);
            }
            TtsEngine::System => {
                let _ = self.speak_system(trimmed, settings);
            }
        }
    }

    pub fn stop(&mut self) {
        for mut c in self.children.drain(..) {
            let _ = c.kill();
            let _ = c.wait();
        }
        // Also cancel speech-dispatcher queue if spd-say was used.
        if command_exists("spd-say") {
            let _ = Command::new("spd-say")
                .arg("--cancel")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    fn speak_system(&mut self, text: &str, settings: &AppSettings) -> Result<(), String> {
        let rate = settings.tts_rate.clamp(0.0, 1.0);
        if command_exists("spd-say") {
            // spd-say rate is -100..+100
            let spd_rate = ((rate - 0.5) * 160.0).round() as i32;
            let mut cmd = Command::new("spd-say");
            cmd.args(["-r", &spd_rate.to_string()]);
            if !settings.tts_voice.is_empty() {
                cmd.args(["-t", &settings.tts_voice]);
            }
            cmd.arg("--")
                .arg(text)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            self.children
                .push(cmd.spawn().map_err(|e| format!("spd-say: {e}"))?);
            return Ok(());
        }
        let bin = if command_exists("espeak-ng") {
            "espeak-ng"
        } else if command_exists("espeak") {
            "espeak"
        } else {
            return Err("No system TTS engine found (install speech-dispatcher or espeak-ng)".into());
        };
        // espeak-ng words per minute: 110..260
        let wpm = (110.0 + rate * 150.0).round() as i32;
        let mut cmd = Command::new(bin);
        cmd.args(["-s", &wpm.to_string()]);
        if !settings.tts_voice.is_empty() {
            cmd.args(["-v", &settings.tts_voice]);
        }
        cmd.arg("--")
            .arg(text)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        self.children
            .push(cmd.spawn().map_err(|e| format!("{bin}: {e}"))?);
        Ok(())
    }

    fn speak_openai(&mut self, text: &str, api_key: &str, settings: &AppSettings) -> Result<(), String> {
        let clean_key = api_key.trim();
        if clean_key.is_empty() || clean_key.chars().any(|c| c.is_control()) {
            return Err("Invalid OpenAI API key".into());
        }
        let voice = if settings.tts_voice.is_empty() {
            "alloy"
        } else {
            settings.tts_voice.as_str()
        };
        let speed = 0.7 + settings.tts_rate.clamp(0.0, 1.0) * 0.8;
        let body = serde_json::json!({
            "model": "gpt-4o-mini-tts",
            "voice": voice,
            "input": text,
            "response_format": "pcm",
            "speed": speed,
        })
        .to_string();

        let (player_bin, player_args): (&str, &[&str]) = if command_exists("pw-play") {
            ("pw-play", &["--format=s16", "--rate=24000", "--channels=1", "--raw", "-"])
        } else if command_exists("paplay") {
            ("paplay", &["--raw", "--format=s16le", "--rate=24000", "--channels=1"])
        } else if command_exists("aplay") {
            ("aplay", &["-q", "-t", "raw", "-f", "S16_LE", "-r", "24000", "-c", "1"])
        } else {
            return Err("No audio player found".into());
        };

        // Pass the API key and JSON body via curl's stdin `--config -` so neither
        // the secret nor spoken text ever appears in `/proc/<pid>/cmdline`.
        let mut curl = Command::new("curl")
            .args([
                "-sS",
                "-X",
                "POST",
                "https://api.openai.com/v1/audio/speech",
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("openai tts curl: {e}"))?;

        if let Some(mut curl_in) = curl.stdin.take() {
            let cfg = format!(
                "header = \"Authorization: Bearer {}\"\nheader = \"Content-Type: application/json\"\ndata-raw = \"{}\"\n",
                curl_config_escape(clean_key),
                curl_config_escape(&body),
            );
            let _ = curl_in.write_all(cfg.as_bytes());
        }

        let curl_stdout = curl
            .stdout
            .take()
            .ok_or_else(|| "openai tts: missing curl stdout".to_string())?;

        let player = Command::new(player_bin)
            .args(player_args)
            .stdin(Stdio::from(curl_stdout))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                let _ = curl.kill();
                let _ = curl.wait();
                format!("openai tts {player_bin}: {e}")
            })?;

        self.children.push(curl);
        self.children.push(player);
        Ok(())
    }
}

impl Drop for SpeechPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn curl_config_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn command_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_config_escape_quotes_and_controls() {
        assert_eq!(curl_config_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }
}
