//! Background session worker bridging the GTK4 UI thread with `freefall_client_core::session::Client`,
//! `BrainManager`, `MicCapture`, `AudioPlayer`, `SpeechPlayer`, `MemoryStore`, and `HistoryStore`.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use freefall_client_core::fakes;
use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::{BrainEvent, ConfirmRequest, InkDraw, Mode};
use freefall_client_core::runner::FAKE_TARGET;
use freefall_client_core::safety::ConfirmPolicy;
use freefall_client_core::session::{Client, ClientConfig};
use freefall_client_core::transport::WsTransport;

use crate::audio::{AudioPlayer, MicCapture};
use crate::brain::BrainManager;
use crate::history::{HistoryItem, HistoryStore};
use crate::memory::MemoryStore;
use crate::settings::{AppSettings, CaptureMode};
use crate::instant;
use crate::own_windows;
use crate::routines::RoutineStore;
use crate::tts::SpeechPlayer;
use crate::whisper::{self, ManagedWhisperServer};

pub const APP_CLIENT_NAME: &str = concat!(
    "freefall-linux-app/",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    Off,
    Connecting,
    Connected,
    Unreachable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuddyState {
    Idle,
    Listening,
    Thinking,
    Acting,
    Confirming,
    Done,
    Error,
}

#[derive(Debug, Clone)]
pub enum UiCommand {
    Connect,
    RestartBrainAndConnect,
    Ask(String),
    StartListening,
    StopListening,
    SetMode { mode: Mode, drive_consent: bool },
    SetLive(bool),
    ReplyConfirm { confirm_id: String, approved: bool },
    StopAll,
    ClearDrawings,
    UpdateSettings(AppSettings),
    SyncMemory,
    SyncRoutines,
    StartLocalWhisper,
    StopLocalWhisper,
    PlayTestSpeech,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum UiUpdate {
    Status {
        status: ConnectionStatus,
        note: Option<String>,
        provider: Option<String>,
    },
    BuddyState(BuddyState),
    MicLevel(f32),
    Listening(bool),
    LiveState {
        on: bool,
        detail: Option<String>,
    },
    Answer(String),
    Label {
        label: String,
        detail: Option<String>,
    },
    Step(String),
    ConfirmRequest(ConfirmRequest),
    ConfirmDismissed(String),
    InkDraw(InkDraw),
    InkClear,
    BuddyFlyTo {
        x: f64,
        y: f64,
        click: bool,
    },
    Bubble(String),
    WhisperStatus(String),
    TaskFinished {
        request: String,
        status: String,
        summary: String,
    },
    Error(String),
}

pub struct WorkerHandle {
    pub tx: Sender<UiCommand>,
    pub rx: Receiver<UiUpdate>,
}

impl WorkerHandle {
    pub fn spawn(initial_settings: AppSettings, fake_backends: bool) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();
        thread::spawn(move || {
            run_worker(initial_settings, fake_backends, cmd_rx, upd_tx);
        });
        Self { tx: cmd_tx, rx: upd_rx }
    }
}

fn run_worker(
    mut settings: AppSettings,
    fake_backends: bool,
    cmd_rx: Receiver<UiCommand>,
    upd_tx: Sender<UiUpdate>,
) {
    let mut brain = BrainManager::new();
    let mut client: Option<Client<WsTransport>> = None;
    let mut mic: Option<MicCapture> = None;
    let mut audio_player = AudioPlayer::new();
    let mut speech = SpeechPlayer::new();
    let memory = MemoryStore::default_store();
    let routines = RoutineStore::default_store();
    let history = HistoryStore::default_store();
    let mut whisper_srv: Option<ManagedWhisperServer> = None;
    own_windows::set_let_model_see_freefall(settings.let_model_see_freefall);

    let mut active_request: Option<String> = None;
    let mut active_steps: Vec<String> = Vec::new();
    let mut live_on = false;
    let mut using_fake_fallback = false;
    let mut was_stopped = false;
    let mut last_capture = Instant::now() - Duration::from_secs(10);

    loop {
        // 1. Handle UI commands.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                UiCommand::Shutdown => {
                    if let Some(m) = mic.take() {
                        m.stop();
                    }
                    audio_player.stop();
                    speech.stop();
                    if let Some(mut w) = whisper_srv.take() {
                        w.stop();
                    }
                    brain.stop();
                    return;
                }
                UiCommand::UpdateSettings(new_s) => {
                    let needs_restart = new_s.provider != settings.provider
                        || new_s.model != settings.model
                        || new_s.decider != settings.decider
                        || new_s.voice_local != settings.voice_local
                        || new_s.voice_local_url != settings.voice_local_url
                        || new_s.voice_language != settings.voice_language;
                    let needs_reconnect = new_s.capture_mode != settings.capture_mode
                        || new_s.private_app != settings.private_app
                        || new_s.brain_url != settings.brain_url
                        || new_s.drawings_visible != settings.drawings_visible;
                    let memory_changed = new_s.memory_enabled != settings.memory_enabled;
                    settings = new_s;
                    own_windows::set_let_model_see_freefall(settings.let_model_see_freefall);
                    if let Some(c) = client.as_mut() {
                        c.cfg.confirm = if settings.confirm_risky {
                            ConfirmPolicy::Interactive
                        } else {
                            ConfirmPolicy::Approve
                        };
                        if memory_changed {
                            let summary = if settings.memory_enabled {
                                memory.load().summary()
                            } else {
                                String::new()
                            };
                            let _ = c.send_memory(&summary);
                        }
                    }
                    if needs_restart && settings.auto_start_brain {
                        client = None;
                        using_fake_fallback = connect_session(&mut brain, &settings, fake_backends, &memory, &routines, &upd_tx, &mut client, true);
                    } else if needs_reconnect && client.is_some() {
                        client = None;
                        using_fake_fallback = connect_session(&mut brain, &settings, fake_backends, &memory, &routines, &upd_tx, &mut client, false);
                    }
                }
                UiCommand::Connect => {
                    using_fake_fallback = connect_session(&mut brain, &settings, fake_backends, &memory, &routines, &upd_tx, &mut client, false);
                }
                UiCommand::RestartBrainAndConnect => {
                    client = None;
                    using_fake_fallback = connect_session(&mut brain, &settings, fake_backends, &memory, &routines, &upd_tx, &mut client, true);
                }
                UiCommand::Ask(text) => {
                    let trimmed = text.trim().to_string();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if client.is_none() {
                        using_fake_fallback = connect_session(&mut brain, &settings, fake_backends, &memory, &routines, &upd_tx, &mut client, false);
                    }
                    if let Some(c) = client.as_mut() {
                        c.reset_stop();
                        // Model-free Instant Command fast path (macOS parity):
                        // runs through core's exact mode/consent/private safety gates.
                        let _ = c.capture_once();
                        last_capture = Instant::now();
                        let center = c.viewport_center();
                        if let Some(matched) = instant::match_instant(&trimmed, center) {
                            let mut steps_done = Vec::new();
                            let mut first_err: Option<String> = None;
                            for line in &matched.commands {
                                match c.run_local_command(line) {
                                    Ok(_) => {
                                        steps_done.push(line.clone());
                                        let _ = upd_tx.send(UiUpdate::Step(line.clone()));
                                    }
                                    Err(e) => {
                                        first_err = Some(e);
                                        break;
                                    }
                                }
                            }
                            if first_err.is_none() {
                                let is_dry = settings.mode.posts_nothing();
                                let summary = if is_dry {
                                    format!("Dry-run planned: {}", matched.summary)
                                } else {
                                    matched.summary.clone()
                                };
                                let status = if is_dry { "dry-run" } else { "instant" };
                                let _ = upd_tx.send(UiUpdate::Answer(summary.clone()));
                                let _ = upd_tx.send(UiUpdate::Bubble(summary.clone()));
                                let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Done));
                                let _ = history.append(HistoryItem {
                                    timestamp: unix_now(),
                                    request: trimmed.clone(),
                                    mode: settings.mode.as_str().into(),
                                    status: status.into(),
                                    summary: summary.clone(),
                                    steps: steps_done,
                                });
                                let _ = upd_tx.send(UiUpdate::TaskFinished {
                                    request: trimmed,
                                    status: status.into(),
                                    summary,
                                });
                                continue;
                            } else if !steps_done.is_empty() {
                                // Never fall through to the LLM after partial local execution.
                                let err = first_err.unwrap_or_else(|| "instant command failed".into());
                                let _ = upd_tx.send(UiUpdate::Error(format!("Instant command stopped: {err}")));
                                let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Error));
                                continue;
                            }
                        }
                        let _ = c.capture_once();
                        last_capture = Instant::now();
                        match c.send_text(&trimmed) {
                            Ok(()) => {
                                active_request = Some(trimmed.clone());
                                active_steps.clear();
                                if settings.memory_enabled {
                                    let _ = memory.record_task(&trimmed);
                                }
                                let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Thinking));
                            }
                            Err(e) => {
                                let _ = upd_tx.send(UiUpdate::Error(format!("Send failed: {e}")));
                                client = None;
                            }
                        }
                    }
                }
                UiCommand::StartListening => {
                    speech.stop();
                    audio_player.stop();
                    if mic.is_none() {
                        match MicCapture::start(settings.microphone_id.as_deref()) {
                            Ok(m) => {
                                mic = Some(m);
                                let _ = upd_tx.send(UiUpdate::Listening(true));
                                let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Listening));
                            }
                            Err(e) => {
                                let _ = upd_tx.send(UiUpdate::Error(e));
                            }
                        }
                    }
                }
                UiCommand::StopListening => {
                    if let Some(m) = mic.take() {
                        for chunk in m.drain_chunks() {
                            if let Some(c) = client.as_mut() {
                                let _ = c.send_audio_pcm16(&chunk.pcm16);
                            }
                        }
                        m.stop();
                        if let Some(c) = client.as_mut() {
                            let _ = c.send_audio_end();
                        }
                        let _ = upd_tx.send(UiUpdate::Listening(false));
                        let _ = upd_tx.send(UiUpdate::MicLevel(0.0));
                        let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Thinking));
                    }
                }
                UiCommand::SetMode { mode, drive_consent } => {
                    let prev_mode = settings.mode;
                    if mode == Mode::Drive && !drive_consent {
                        let _ = upd_tx.send(UiUpdate::Error(
                            "Drive mode requires enabling Allow Drive mode in Safety.".into(),
                        ));
                        continue;
                    }
                    settings.mode = mode;
                    settings.drive_consent = drive_consent;
                    let needs_rebuild = (prev_mode == Mode::Drive) != (mode == Mode::Drive)
                        || (using_fake_fallback && !mode.posts_nothing());
                    if needs_rebuild && client.is_some() {
                        client = None;
                        using_fake_fallback = connect_session(
                            &mut brain,
                            &settings,
                            fake_backends,
                            &memory,
                            &routines,
                            &upd_tx,
                            &mut client,
                            false,
                        );
                    } else if let Some(c) = client.as_mut() {
                        let _ = c.set_mode(mode, drive_consent);
                    }
                }
                UiCommand::SetLive(on) => {
                    if on && settings.voice_local {
                        let _ = upd_tx.send(UiUpdate::Error(
                            "Live mode stays off while local Whisper voice is enabled.".into(),
                        ));
                        let _ = upd_tx.send(UiUpdate::LiveState { on: false, detail: None });
                        continue;
                    }
                    if on && client.is_none() {
                        using_fake_fallback = connect_session(&mut brain, &settings, fake_backends, &memory, &routines, &upd_tx, &mut client, false);
                    }
                    if let Some(c) = client.as_mut() {
                        if on {
                            if let Err(e) = c.start_live(None, Some(settings.tts_enabled)) {
                                let _ = upd_tx.send(UiUpdate::Error(format!("Live start failed: {e}")));
                                let _ = upd_tx.send(UiUpdate::LiveState { on: false, detail: None });
                            } else {
                                live_on = true;
                                if mic.is_none() {
                                    if let Ok(m) = MicCapture::start(settings.microphone_id.as_deref()) {
                                        mic = Some(m);
                                    }
                                }
                                let _ = upd_tx.send(UiUpdate::LiveState {
                                    on: true,
                                    detail: Some("Listening and watching".into()),
                                });
                            }
                        } else {
                            let _ = c.stop_live();
                            live_on = false;
                            if let Some(m) = mic.take() {
                                m.stop();
                            }
                            audio_player.stop();
                            let _ = upd_tx.send(UiUpdate::LiveState { on: false, detail: None });
                            let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Idle));
                        }
                    }
                }
                UiCommand::ReplyConfirm { confirm_id, approved } => {
                    if let Some(c) = client.as_mut() {
                        let _ = c.reply_confirm(&confirm_id, approved);
                    }
                    let _ = upd_tx.send(UiUpdate::ConfirmDismissed(confirm_id));
                    let _ = upd_tx.send(UiUpdate::BuddyState(if approved {
                        BuddyState::Acting
                    } else {
                        BuddyState::Idle
                    }));
                }
                UiCommand::StopAll => {
                    speech.stop();
                    audio_player.stop();
                    if let Some(m) = mic.take() {
                        m.stop();
                    }
                    live_on = false;
                    if let Some(c) = client.as_mut() {
                        let _ = c.stop_all("Stopped by user");
                    }
                    let _ = upd_tx.send(UiUpdate::Listening(false));
                    let _ = upd_tx.send(UiUpdate::LiveState { on: false, detail: None });
                    let _ = upd_tx.send(UiUpdate::InkClear);
                    let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Idle));
                }
                UiCommand::ClearDrawings => {
                    if let Some(c) = client.as_mut() {
                        let _ = c.send_draw_event("cleared", None);
                    }
                    let _ = upd_tx.send(UiUpdate::InkClear);
                }
                UiCommand::SyncMemory => {
                    if let Some(c) = client.as_mut() {
                        let summary = if settings.memory_enabled {
                            memory.load().summary()
                        } else {
                            String::new()
                        };
                        let _ = c.send_memory(&summary);
                    }
                }
                UiCommand::SyncRoutines => {
                    if let Some(c) = client.as_mut() {
                        let payload = routines.to_wire_payload();
                        let _ = c.send_routines(&payload);
                    }
                }
                UiCommand::StartLocalWhisper => {
                    if whisper::is_server_healthy(&settings.voice_local_url) {
                        let _ = upd_tx.send(UiUpdate::WhisperStatus(format!(
                            "Local Whisper already running at {}",
                            settings.voice_local_url
                        )));
                    } else if let Some(model) = whisper::list_local_models().into_iter().next() {
                        match ManagedWhisperServer::start_default(&model) {
                            Ok(srv) => {
                                let url = srv.url();
                                whisper_srv = Some(srv);
                                let _ = upd_tx.send(UiUpdate::WhisperStatus(format!(
                                    "Started local Whisper at {url}"
                                )));
                            }
                            Err(e) => {
                                let _ = upd_tx.send(UiUpdate::Error(format!("Whisper start failed: {e}")));
                            }
                        }
                    } else {
                        let _ = upd_tx.send(UiUpdate::Error(
                            "No local Whisper model (.bin/.gguf) found in ~/.local/share/freefall/whisper/".into(),
                        ));
                    }
                }
                UiCommand::StopLocalWhisper => {
                    if let Some(mut w) = whisper_srv.take() {
                        w.stop();
                        let _ = upd_tx.send(UiUpdate::WhisperStatus("Stopped local Whisper.".into()));
                    } else {
                        let _ = upd_tx.send(UiUpdate::WhisperStatus("Local Whisper is not managed by Freefall.".into()));
                    }
                }
                UiCommand::PlayTestSpeech => {
                    speech.speak("Freefall is ready on Linux.", &settings);
                }
            }
        }

        // 2. Drain microphone audio chunks and stream to brain.
        if let Some(m) = mic.as_ref() {
            let chunks = m.drain_chunks();
            let mut max_lvl = 0.0f32;
            for chunk in chunks {
                max_lvl = max_lvl.max(chunk.level);
                if let Some(c) = client.as_mut() {
                    let _ = c.send_audio_pcm16(&chunk.pcm16);
                }
            }
            if max_lvl > 0.0 {
                let _ = upd_tx.send(UiUpdate::MicLevel(max_lvl));
            }
        }

        // 3. Pump connected brain session & periodic capture.
        if let Some(c) = client.as_mut() {
            let capture_interval = if live_on {
                Duration::from_millis(900)
            } else if active_request.is_some() {
                Duration::from_millis(500)
            } else {
                Duration::from_secs(3)
            };
            if last_capture.elapsed() >= capture_interval && !c.stopped() {
                let _ = c.capture_once();
                last_capture = Instant::now();
            }

            match c.pump(Duration::from_millis(25)) {
                Ok(Some(ev)) => {
                    handle_brain_event(
                        ev,
                        &settings,
                        &upd_tx,
                        &mut speech,
                        &history,
                        &mut active_request,
                        &mut active_steps,
                        &mut live_on,
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = upd_tx.send(UiUpdate::Status {
                        status: ConnectionStatus::Unreachable,
                        note: Some(e),
                        provider: None,
                    });
                    let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Error));
                    client = None;
                }
            }

            // If Esc x2 tripped KillAll inside `pump()`, notify UI to dismiss pill & clear ink.
            if let Some(c) = client.as_ref() {
                let now_stopped = c.stopped();
                if now_stopped && !was_stopped {
                    speech.stop();
                    audio_player.stop();
                    live_on = false;
                    let _ = upd_tx.send(UiUpdate::ConfirmDismissed("*".into()));
                    let _ = upd_tx.send(UiUpdate::InkClear);
                    let _ = upd_tx.send(UiUpdate::LiveState { on: false, detail: None });
                    let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Idle));
                }
                was_stopped = now_stopped;
            }

            // Play any incoming Live voice PCM16 audio chunks.
            if let Some(c) = client.as_mut() {
                while let Some(pcm) = c.voice_out.pop_front() {
                    if settings.tts_enabled {
                        audio_player.write_pcm16(&pcm);
                    }
                }
            }
        } else {
            thread::sleep(Duration::from_millis(30));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn connect_session(
    brain: &mut BrainManager,
    settings: &AppSettings,
    fake_backends: bool,
    memory: &MemoryStore,
    routines: &RoutineStore,
    upd_tx: &Sender<UiUpdate>,
    client_slot: &mut Option<Client<WsTransport>>,
    restart: bool,
) -> bool {
    let _ = upd_tx.send(UiUpdate::Status {
        status: ConnectionStatus::Connecting,
        note: Some("Starting or connecting to the brain...".into()),
        provider: None,
    });

    let start_res = if restart {
        brain.restart(settings)
    } else {
        brain.ensure_started(settings)
    };
    if let Err(e) = start_res {
        let _ = upd_tx.send(UiUpdate::Status {
            status: ConnectionStatus::Unreachable,
            note: Some(e),
            provider: None,
        });
        return false;
    }

    let private_opt = if settings.capture_mode == CaptureMode::App && !settings.private_app.trim().is_empty() {
        Some(settings.private_app.trim())
    } else {
        None
    };

    let mut used_fake_fallback = false;
    let (backends, target, monitor) = if fake_backends {
        (fakes::backends(private_opt.map(|_| FAKE_TARGET)).0, private_opt.map(|_| FAKE_TARGET), None)
    } else {
        match crate::real_backends(settings.mode, private_opt) {
            Ok(real) => {
                let monitor = if settings.mode.posts_nothing() {
                    real.monitor
                } else {
                    match crate::require_monitor(settings.mode, real.monitor) {
                        Ok(m) => Some(m),
                        Err(e) => {
                            let _ = upd_tx.send(UiUpdate::Status {
                                status: ConnectionStatus::Unreachable,
                                note: Some(crate::with_cause(e, real.monitor_error)),
                                provider: None,
                            });
                            return false;
                        }
                    }
                };
                (real.backends, real.target, monitor)
            }
            Err(e) => {
                // Fall back gracefully to fake capture in dry-run if display server isn't ready.
                if settings.mode.posts_nothing() {
                    used_fake_fallback = true;
                    let _ = upd_tx.send(UiUpdate::Error(format!("Backend fallback ({e})")));
                    (fakes::backends(private_opt.map(|_| FAKE_TARGET)).0, private_opt.map(|_| FAKE_TARGET), None)
                } else {
                    let _ = upd_tx.send(UiUpdate::Status {
                        status: ConnectionStatus::Unreachable,
                        note: Some(e),
                        provider: None,
                    });
                    return false;
                }
            }
        }
    };

    // Connect only after the backends are up: on Wayland the user may take up to
    // 120 s in the screen picker, and the brain drops a connection that sends no
    // session.create within 10 s.
    let transport = match WsTransport::connect(&settings.brain_url, Duration::from_secs(5)) {
        Ok(t) => t,
        Err(e) => {
            let _ = upd_tx.send(UiUpdate::Status {
                status: ConnectionStatus::Unreachable,
                note: Some(e),
                provider: None,
            });
            return false;
        }
    };

    let mut cfg = ClientConfig::new(APP_CLIENT_NAME);
    cfg.mode = settings.mode;
    cfg.drive_consent = settings.drive_consent;
    cfg.confirm = if settings.confirm_risky {
        ConfirmPolicy::Interactive
    } else {
        ConfirmPolicy::Approve
    };
    cfg.extra_capabilities = vec!["live".into(), "draw".into(), "voice.out".into(), "routines".into()];
    if settings.drawings_visible {
        cfg.extra_capabilities.push("draw.visible".into());
    }
    if let (Some(name), Some(binding)) = (private_opt, target) {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding,
            name: name.to_string(),
        };
    }

    let mut c = Client::new(cfg, transport, backends);
    if let Some(m) = monitor {
        c.set_user_monitor(crate::user_monitor(m));
    }
    match c.start(Duration::from_secs(5)) {
        Ok(created) => {
            if settings.memory_enabled {
                let sum = memory.load().summary();
                if !sum.is_empty() {
                    let _ = c.send_memory(&sum);
                }
            }
            let r_payload = routines.to_wire_payload();
            if r_payload.get("routines").and_then(|v| v.as_array()).is_some_and(|a| !a.is_empty()) {
                let _ = c.send_routines(&r_payload);
            }
            let _ = upd_tx.send(UiUpdate::Status {
                status: ConnectionStatus::Connected,
                note: None,
                provider: created.provider,
            });
            let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Idle));
            *client_slot = Some(c);
        }
        Err(e) => {
            let _ = upd_tx.send(UiUpdate::Status {
                status: ConnectionStatus::Unreachable,
                note: Some(e),
                provider: None,
            });
        }
    }
    used_fake_fallback
}

#[allow(clippy::too_many_arguments)]
fn handle_brain_event(
    ev: BrainEvent,
    settings: &AppSettings,
    upd_tx: &Sender<UiUpdate>,
    speech: &mut SpeechPlayer,
    history: &HistoryStore,
    active_request: &mut Option<String>,
    active_steps: &mut Vec<String>,
    live_on: &mut bool,
) {
    match ev {
        BrainEvent::Label(l) => {
            let state = match l.label.as_str() {
                "Listening" => BuddyState::Idle,
                "Thinking" | "Planning" => BuddyState::Thinking,
                "Acting" | "Running" => BuddyState::Acting,
                "Confirming" => BuddyState::Confirming,
                "Paused" => BuddyState::Done,
                _ => BuddyState::Idle,
            };
            let _ = upd_tx.send(UiUpdate::BuddyState(state));
            let _ = upd_tx.send(UiUpdate::Label {
                label: l.label.clone(),
                detail: l.detail.clone(),
            });
            if matches!(l.label.as_str(), "Paused" | "Listening") {
                if let Some(req) = active_request.take() {
                    let summary = l.detail.unwrap_or_else(|| "Completed".into());
                    let _ = history.append(HistoryItem {
                        timestamp: unix_now(),
                        request: req.clone(),
                        mode: settings.mode.as_str().into(),
                        status: "done".into(),
                        summary: summary.clone(),
                        steps: std::mem::take(active_steps),
                    });
                    let _ = upd_tx.send(UiUpdate::TaskFinished {
                        request: req,
                        status: "done".into(),
                        summary,
                    });
                }
            }
        }
        BrainEvent::Commands(batch) => {
            let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Acting));
            for cmd in batch.cmds {
                if let Some(t) = cmd.target {
                    let is_click = cmd.line.starts_with("click") || cmd.line.starts_with("double") || cmd.line.starts_with("right");
                    let _ = upd_tx.send(UiUpdate::BuddyFlyTo {
                        x: t.x,
                        y: t.y,
                        click: is_click,
                    });
                }
                active_steps.push(cmd.line.clone());
                let _ = upd_tx.send(UiUpdate::Step(cmd.line));
            }
        }
        BrainEvent::Say(s) => {
            let _ = upd_tx.send(UiUpdate::Answer(s.text.clone()));
            let _ = upd_tx.send(UiUpdate::Bubble(s.text.clone()));
            if settings.tts_enabled {
                speech.speak(&s.text, settings);
            }
        }
        BrainEvent::ConfirmRequest(req) => {
            let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Confirming));
            let _ = upd_tx.send(UiUpdate::ConfirmRequest(req));
        }
        BrainEvent::InkDraw(ink) => {
            if settings.drawing_on {
                if ink.shape == "clear" {
                    let _ = upd_tx.send(UiUpdate::InkClear);
                } else {
                    let _ = upd_tx.send(UiUpdate::InkDraw(ink));
                }
            }
        }
        BrainEvent::LiveState(ls) => {
            *live_on = ls.on;
            let detail = ls.error.or(ls.provider.map(|p| format!("Live ({p})")));
            let _ = upd_tx.send(UiUpdate::LiveState { on: ls.on, detail });
        }
        BrainEvent::LiveTranscript(lt) => {
            if lt.role == "agent" && !lt.text.trim().is_empty() {
                let _ = upd_tx.send(UiUpdate::Bubble(lt.text.clone()));
                let _ = upd_tx.send(UiUpdate::Answer(lt.text));
            }
        }
        BrainEvent::LiveActivity(la) => {
            if la.who == "user" && la.active {
                let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Listening));
            } else if la.who == "agent" && la.active {
                let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Acting));
            }
        }
        BrainEvent::Error(e) => {
            let _ = upd_tx.send(UiUpdate::Error(format!("{}: {}", e.code, e.message)));
            let _ = upd_tx.send(UiUpdate::BuddyState(BuddyState::Error));
        }
        BrainEvent::SessionCreated(_) | BrainEvent::TaskUpdated(_) | BrainEvent::AxQuery(_) | BrainEvent::Other(_) => {}
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
