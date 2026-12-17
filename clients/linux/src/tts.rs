//! Spoken replies (TTS) for Linux.
//!
//! Mirrors macOS `Speech.swift`:
//! - System TTS (offline, nothing leaves the computer): `spd-say` or `espeak-ng` / `espeak`.
//! - OpenAI cloud TTS (when enabled and `OPENAI_API_KEY` is saved): streams PCM to `pw-play`/`paplay`/`aplay`.
//! - Instant cancellation via `stop()` when the user presses Esc or holds Push-to-Talk.

use std::process::{Child, Command, Stdio};

use crate::keyring;
use crate::settings::{AppSettings, TtsEngine};

pub struct SpeechPlayer {
    child: Option<Child>,
}

impl Default for SpeechPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeechPlayer {
    pub fn new() -> Self {
        Self { child: None }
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
                if let Some(key) = keyring::get_key("OPENAI_API_KEY").or_else(|| std::env::var("OPENAI_API_KEY").ok()) {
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
        if let Some(mut c) = self.child.take() {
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
            cmd.arg(text)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            self.child = Some(cmd.spawn().map_err(|e| format!("spd-say: {e}"))?);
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
        cmd.arg(text)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        self.child = Some(cmd.spawn().map_err(|e| format!("{bin}: {e}"))?);
        Ok(())
    }

    fn speak_openai(&mut self, text: &str, api_key: &str, settings: &AppSettings) -> Result<(), String> {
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

        let player_cmd = if command_exists("pw-play") {
            "pw-play --format=s16 --rate=24000 --channels=1 --raw -"
        } else if command_exists("paplay") {
            "paplay --raw --format=s16le --rate=24000 --channels=1"
        } else if command_exists("aplay") {
            "aplay -q -t raw -f S16_LE -r 24000 -c 1"
        } else {
            return Err("No audio player found".into());
        };

        let child = Command::new("sh")
            .args([
                "-c",
                &format!(
                    "curl -sS -X POST https://api.openai.com/v1/audio/speech \
                     -H \"Authorization: Bearer $FREEFALL_TTS_KEY\" \
                     -H \"Content-Type: application/json\" \
                     --data-binary \"$FREEFALL_TTS_BODY\" | {player_cmd}"
                ),
            ])
            .env("FREEFALL_TTS_KEY", api_key)
            .env("FREEFALL_TTS_BODY", body)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("openai tts: {e}"))?;
        self.child = Some(child);
        Ok(())
    }
}

impl Drop for SpeechPlayer {
    fn drop(&mut self) {
        self.stop();
    }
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
