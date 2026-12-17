//! Linux microphone capture (24 kHz mono PCM16, 40 ms chunks) and Live voice playback.
//!
//! Uses PipeWire (`pw-record` / `pw-play`), falling back to PulseAudio (`parec` / `paplay`)
//! and ALSA (`arecord` / `aplay`), so it works natively across CachyOS/Arch, Fedora, Ubuntu,
//! and Debian without fragile native audio library linkage.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

/// 24 kHz * 0.040 s * 2 bytes/sample = 1920 bytes per 40 ms chunk (matches macOS Audio.swift).
pub const SAMPLE_RATE: u32 = 24_000;
pub const CHUNK_BYTES: usize = 1920;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInputDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub pcm16: Vec<u8>,
    /// Normalized RMS level in `0.0..=1.0` for the buddy listening rings.
    pub level: f32,
}

/// Enumerate available microphone input devices via `pactl` (PipeWire-Pulse / PulseAudio).
pub fn list_input_devices() -> Vec<AudioInputDevice> {
    if let Ok(out) = Command::new("pactl")
        .args(["list", "short", "sources"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut devices = Vec::new();
            for line in text.lines() {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() >= 2 {
                    let id = cols[1].trim();
                    // Skip output monitors (loopbacks), keep real microphones.
                    if id.ends_with(".monitor") {
                        continue;
                    }
                    devices.push(AudioInputDevice {
                        id: id.to_string(),
                        name: id.to_string(),
                    });
                }
            }
            if !devices.is_empty() {
                return devices;
            }
        }
    }
    Vec::new()
}

/// Check whether any Linux audio capture backend is available.
pub fn capture_backend_name() -> Option<&'static str> {
    if command_exists("pw-record") {
        Some("PipeWire (pw-record)")
    } else if command_exists("parec") {
        Some("PulseAudio (parec)")
    } else if command_exists("arecord") {
        Some("ALSA (arecord)")
    } else {
        None
    }
}

/// Compute normalized RMS level (`0.0..=1.0`) from little-endian PCM16 samples.
pub fn pcm16_rms_level(pcm16: &[u8]) -> f32 {
    if pcm16.len() < 2 {
        return 0.0;
    }
    let mut sum_sq: f64 = 0.0;
    let mut count = 0usize;
    for chunk in pcm16.chunks_exact(2) {
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
        sum_sq += sample * sample;
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    let rms = (sum_sq / count as f64).sqrt();
    // Boost typical speech RMS (~0.05..0.25) into a responsive 0..1 ring level.
    ((rms * 4.5).clamp(0.0, 1.0)) as f32
}

pub struct MicCapture {
    stop: Arc<AtomicBool>,
    rx: Receiver<AudioChunk>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MicCapture {
    pub fn start(device: Option<&str>) -> Result<Self, String> {
        let mut child = spawn_recorder(device)?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "recorder stdout unavailable".to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();

        let handle = thread::spawn(move || {
            let mut buf = vec![0u8; CHUNK_BYTES];
            while !stop_flag.load(Ordering::Relaxed) {
                match read_exact_or_eof(&mut stdout, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let pcm16 = buf[..n].to_vec();
                        let level = pcm16_rms_level(&pcm16);
                        if tx.send(AudioChunk { pcm16, level }).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });

        Ok(Self {
            stop,
            rx,
            handle: Some(handle),
        })
    }

    pub fn drain_chunks(&self) -> Vec<AudioChunk> {
        let mut out = Vec::new();
        while let Ok(c) = self.rx.try_recv() {
            out.push(c);
        }
        out
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MicCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn spawn_recorder(device: Option<&str>) -> Result<Child, String> {
    if command_exists("pw-record") {
        let mut cmd = Command::new("pw-record");
        cmd.args([
            "--format=s16",
            "--rate=24000",
            "--channels=1",
            "--raw",
        ]);
        if let Some(dev) = device.filter(|d| !d.is_empty()) {
            cmd.arg(format!("--target={dev}"));
        }
        cmd.arg("-")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        return cmd.spawn().map_err(|e| format!("spawn pw-record: {e}"));
    }
    if command_exists("parec") {
        let mut cmd = Command::new("parec");
        cmd.args([
            "--format=s16le",
            "--rate=24000",
            "--channels=1",
            "--latency-msec=40",
        ]);
        if let Some(dev) = device.filter(|d| !d.is_empty()) {
            cmd.args(["-d", dev]);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        return cmd.spawn().map_err(|e| format!("spawn parec: {e}"));
    }
    if command_exists("arecord") {
        let mut cmd = Command::new("arecord");
        cmd.args(["-q", "-t", "raw", "-f", "S16_LE", "-r", "24000", "-c", "1"]);
        if let Some(dev) = device.filter(|d| !d.is_empty()) {
            cmd.args(["-D", dev]);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        return cmd.spawn().map_err(|e| format!("spawn arecord: {e}"));
    }
    Err("No Linux audio recorder found (install pipewire-utils, pulseaudio-utils, or alsa-utils).".into())
}

fn read_exact_or_eof(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Streaming PCM16 24 kHz mono audio player for Live mode agent voice (`VoiceOut`).
pub struct AudioPlayer {
    child: Option<Child>,
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    pub fn new() -> Self {
        Self { child: None }
    }

    pub fn write_pcm16(&mut self, pcm16: &[u8]) {
        if pcm16.is_empty() {
            return;
        }
        if self.child.is_none() {
            self.child = spawn_player().ok();
        }
        if let Some(child) = self.child.as_mut() {
            if let Some(stdin) = child.stdin.as_mut() {
                if stdin.write_all(pcm16).is_err() {
                    self.stop();
                }
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_player() -> Result<Child, String> {
    if command_exists("pw-play") {
        return Command::new("pw-play")
            .args(["--format=s16", "--rate=24000", "--channels=1", "--raw", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn pw-play: {e}"));
    }
    if command_exists("paplay") {
        return Command::new("paplay")
            .args(["--raw", "--format=s16le", "--rate=24000", "--channels=1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn paplay: {e}"));
    }
    if command_exists("aplay") {
        return Command::new("aplay")
            .args(["-q", "-t", "raw", "-f", "S16_LE", "-r", "24000", "-c", "1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn aplay: {e}"));
    }
    Err("No Linux audio player found".into())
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
    fn rms_level_is_zero_for_silence_and_positive_for_signal() {
        let silence = vec![0u8; CHUNK_BYTES];
        assert_eq!(pcm16_rms_level(&silence), 0.0);

        let mut tone = Vec::with_capacity(CHUNK_BYTES);
        for i in 0..(CHUNK_BYTES / 2) {
            let s = if i % 2 == 0 { 8000i16 } else { -8000i16 };
            tone.extend_from_slice(&s.to_le_bytes());
        }
        let lvl = pcm16_rms_level(&tone);
        assert!(lvl > 0.5 && lvl <= 1.0, "unexpected level {lvl}");
    }
}
