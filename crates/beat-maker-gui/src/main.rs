mod ai;
mod chat;
mod settings;
mod sync;
mod theme;
mod timeline;
mod visualizer;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use beat_maker_core::{
    AudioEngine, BUILTIN_SYNTH_NAME, Category, ClipId, Command, CommandOutcome,
    DEFAULT_STEPS_PER_BAR, MAX_BPM, MIN_BPM, PatternId, ProjectState, Track, discover_soundfonts,
    draft_pattern_from_prompt, export_wav, load_soundfont_synth, save_project_json_atomic,
};
use iced::alignment;
use iced::widget::{
    Space, button, canvas, column, container, mouse_area, pick_list, row, scrollable, shader,
    slider, stack, text,
};
use iced::{Color, Element, Font, Length, Size, Subscription, Task, mouse, window};

use chat::{ChatCallbacks, ChatMessage, ChatPanelProps, ChatRole};
use settings::{AiSettings, KeySource};
use sync::{EXPORTS_DIR, PendingSynth, PersistError, SOUNDFONTS_DIR, WatchEvent};
use timeline::{RULER_HEIGHT, TRACK_HEIGHT, TimelineCanvas, TimelineEvent};
use visualizer::{BeatVisualizer, compute_beat_energy};

const DEFAULT_EXPORT_SAMPLE_RATE: u32 = 44_100;

const DEFAULT_LIBRARY_WIDTH: f32 = 240.0;
const LIBRARY_MIN_WIDTH: f32 = 170.0;
const LIBRARY_MAX_WIDTH: f32 = 440.0;
const TRACK_HEADER_WIDTH: f32 = 185.0;
const DEFAULT_CHAT_WIDTH: f32 = 300.0;
const CHAT_MIN_WIDTH: f32 = 220.0;
const CHAT_MAX_WIDTH: f32 = 520.0;
const INSPECTOR_HEIGHT: f32 = 132.0;

pub fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .title("BEAT-MAKER")
        .theme(App::theme)
        .subscription(App::subscription)
        .window(window::Settings {
            size: Size::new(1440.0, 780.0),
            min_size: Some(Size::new(1120.0, 620.0)),
            ..Default::default()
        })
        .run()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizePane {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportFormat {
    Wav,
    Json,
}

impl ExportFormat {
    const ALL: [ExportFormat; 2] = [ExportFormat::Wav, ExportFormat::Json];

    fn label(self) -> &'static str {
        match self {
            ExportFormat::Wav => "WAV",
            ExportFormat::Json => "JSON",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            ExportFormat::Wav => "wav",
            ExportFormat::Json => "json",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ResizeState {
    pane: ResizePane,
    anchor_x: Option<f32>,
    start_width: f32,
}

struct App {
    project: ProjectState,
    project_path: Option<PathBuf>,
    last_saved_json: Option<Vec<u8>>,
    sync_active: bool,
    audio_engine: Option<AudioEngine>,
    audio_init_error: Option<String>,
    soundfont_options: Vec<String>,
    loaded_soundfont_name: String,
    soundfont_loading: bool,
    selected_pattern_id: PatternId,
    selected_clip_id: Option<ClipId>,
    previewing_pattern_id: Option<PatternId>,
    dragging_library_pattern: Option<PatternId>,
    library_filter: Option<Category>,
    ai_only_filter: bool,
    library_width: f32,
    chat_width: f32,
    resizing_pane: Option<ResizeState>,
    visualizer_enabled: bool,
    timeline_cache: canvas::Cache,
    ai_chat_open: bool,
    ai_input: String,
    ai_messages: Vec<ChatMessage>,
    ai_settings: AiSettings,
    env_api_key: Option<String>,
    ai_settings_open: bool,
    ai_key_input: String,
    ai_model_input: String,
    ai_settings_status: Option<String>,
    ai_settings_is_error: bool,
    available_models: Vec<String>,
    fetching_models: bool,
    ai_busy: bool,
    streaming_msg_idx: Option<usize>,
    export_open: bool,
    export_format: ExportFormat,
    exporting: bool,
    export_status: Option<String>,
    export_is_error: bool,
    last_tick: Option<Instant>,
    status_error: Option<String>,
}

#[derive(Debug, Clone)]
enum Message {
    TogglePlay,
    Stop,
    ToggleLoop,
    ChangeBpm(i16),
    SelectSoundFont(String),
    SoundFontLoaded {
        name: String,
        persist_on_load: bool,
        result: Result<PendingSynth, String>,
    },
    ToggleVisualizer,
    ToggleAiChat,
    ToggleExport,
    SetExportFormat(ExportFormat),
    RunExport,
    ExportFinished(Result<String, String>),
    AiInputChanged(String),
    SendAiChat,
    SendQuickPrompt(&'static str),
    ToggleAiSettings,
    AiKeyInputChanged(String),
    AiModelInputChanged(String),
    SelectAiModel(String),
    RefreshModels,
    ModelsFetched(Result<Vec<String>, String>),
    SaveAiSettings,
    ClearAiSettings,
    AiStreamEvent(ai::AiStreamEvent),
    SetLibraryFilter(Option<Category>),
    ToggleAiFilter,
    TogglePreviewPattern(PatternId),
    StartLibraryDrag(PatternId),
    CancelLibraryDrag,
    StartResize(ResizePane),
    ResizeMove(f32),
    EndResize,
    AddTrack(Category),
    DeleteSelectedClip,
    ToggleMute(u32),
    ToggleSolo(u32),
    SetTrackVolume(u32, f32),
    CommitTrackVolume,
    ToggleStep(u8),
    Timeline(TimelineEvent),
    ExternalProjectChanged,
    WatcherError(String),
    Tick(Instant),
}

impl From<TimelineEvent> for Message {
    fn from(event: TimelineEvent) -> Self {
        Message::Timeline(event)
    }
}

impl App {
    fn boot() -> (Self, Task<Message>) {
        let boot = sync::load_boot_project(sync::parse_project_arg());
        let sync_active = boot.project_path.is_some();

        let selected_pattern_id = boot
            .project
            .patterns
            .first()
            .map(|p| p.id)
            .unwrap_or(PatternId(1));

        let mut soundfont_options = vec![BUILTIN_SYNTH_NAME.to_string()];
        for path in discover_soundfonts(Path::new(SOUNDFONTS_DIR)) {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                soundfont_options.push(name.to_string());
            }
        }

        let (audio_engine, audio_init_error) = match AudioEngine::start(&boot.project) {
            Ok(engine) => (Some(engine), None),
            Err(err) => (None, Some(err.to_string())),
        };

        let ai_settings = settings::load_settings();
        let env_api_key = std::env::var("GEMINI_API_KEY").ok();
        let ai_key_input = ai_settings.api_key.clone();
        let ai_model_input = ai_settings.normalized_model().to_string();
        let mut available_models: Vec<String> = settings::MODEL_PRESETS
            .iter()
            .map(|m| (*m).to_string())
            .collect();
        if !ai_model_input.is_empty() && !available_models.contains(&ai_model_input) {
            available_models.push(ai_model_input.clone());
        }
        let effective_key = ai_settings.effective_api_key_with_env(env_api_key.as_deref());
        let (fetching_models, model_task) = match &effective_key {
            Some((key, _)) => (
                true,
                Task::perform(
                    ai::fetch_available_models(key.clone()),
                    Message::ModelsFetched,
                ),
            ),
            None => (false, Task::none()),
        };
        let initial_greeting = match effective_key {
            Some((_, KeySource::Saved)) => {
                "Gemini mode active (saved key). Describe a beat, bassline, chord progression, or timeline edit."
            }
            Some((_, KeySource::EnvVar)) => {
                "Gemini mode active (GEMINI_API_KEY). Describe a beat, bassline, chord progression, or timeline edit."
            }
            None => {
                "Describe a loop (e.g. 'dense trap drums', 'acid bassline', 'warm pad') to generate a pattern into your library. Click [ KEY ] to enable Gemini AI."
            }
        };

        let mut app = Self {
            project: boot.project,
            project_path: boot.project_path,
            last_saved_json: boot.last_saved_json,
            sync_active,
            audio_engine,
            audio_init_error,
            soundfont_options,
            loaded_soundfont_name: BUILTIN_SYNTH_NAME.to_string(),
            soundfont_loading: false,
            selected_pattern_id,
            selected_clip_id: None,
            previewing_pattern_id: None,
            dragging_library_pattern: None,
            library_filter: None,
            ai_only_filter: false,
            library_width: DEFAULT_LIBRARY_WIDTH,
            chat_width: DEFAULT_CHAT_WIDTH,
            resizing_pane: None,
            visualizer_enabled: true,
            timeline_cache: canvas::Cache::default(),
            ai_chat_open: true,
            ai_input: String::new(),
            ai_messages: vec![ChatMessage::assistant(initial_greeting)],
            ai_settings,
            env_api_key,
            ai_settings_open: false,
            ai_key_input,
            ai_model_input,
            ai_settings_status: None,
            ai_settings_is_error: false,
            available_models,
            fetching_models,
            ai_busy: false,
            streaming_msg_idx: None,
            export_open: false,
            export_format: ExportFormat::Wav,
            exporting: false,
            export_status: None,
            export_is_error: false,
            last_tick: None,
            status_error: boot.error,
        };
        let sf_task = app.sync_soundfont_task(app.project.soundfont_name.clone(), false);
        (app, Task::batch([model_task, sf_task]))
    }

    fn effective_api_key(&self) -> Option<(String, KeySource)> {
        self.ai_settings
            .effective_api_key_with_env(self.env_api_key.as_deref())
    }

    fn invalidate_timeline(&mut self) {
        self.timeline_cache.clear();
    }

    fn push_chat(&mut self, msg: ChatMessage) {
        chat::push_message(&mut self.ai_messages, &mut self.streaming_msg_idx, msg);
    }

    fn ensure_current_model_in_list(&mut self) {
        let current = self.ai_model_input.trim();
        if !current.is_empty() && !self.available_models.iter().any(|m| m == current) {
            self.available_models.push(current.to_string());
        }
    }

    fn trigger_model_fetch(&mut self) -> Task<Message> {
        let Some((api_key, _)) = self.effective_api_key() else {
            return Task::none();
        };
        self.fetching_models = true;
        Task::perform(ai::fetch_available_models(api_key), Message::ModelsFetched)
    }

    fn sync_soundfont_task(&mut self, target: String, persist_on_load: bool) -> Task<Message> {
        if target == self.loaded_soundfont_name {
            if persist_on_load {
                self.run_command(Command::SelectSoundFont(target));
            }
            return Task::none();
        }

        if target == BUILTIN_SYNTH_NAME {
            if let Some(engine) = &mut self.audio_engine {
                engine.use_fallback_synth();
                engine.collect_garbage();
            }
            self.loaded_soundfont_name = BUILTIN_SYNTH_NAME.to_string();
            if persist_on_load {
                self.run_command(Command::SelectSoundFont(target));
            }
            return Task::none();
        }

        let sf_path = match sync::resolve_soundfont_path(&target) {
            Ok(Some(path)) => path,
            Ok(None) => return Task::none(),
            Err(err) => {
                self.status_error = Some(err);
                return Task::none();
            }
        };

        let Some(engine) = &self.audio_engine else {
            self.loaded_soundfont_name = target.clone();
            if persist_on_load {
                self.run_command(Command::SelectSoundFont(target));
            }
            return Task::none();
        };

        let sample_rate = engine.sample_rate();
        self.soundfont_loading = true;
        let name = target.clone();
        Task::perform(
            async move {
                let res = tokio::task::spawn_blocking(move || {
                    load_soundfont_synth(&sf_path, sample_rate)
                        .map(PendingSynth::new)
                        .map_err(|e| e.to_string())
                })
                .await;
                let result = match res {
                    Ok(inner) => inner,
                    Err(join_err) => Err(format!("soundfont loader task failed: {join_err}")),
                };
                Message::SoundFontLoaded {
                    name,
                    persist_on_load,
                    result,
                }
            },
            std::convert::identity,
        )
    }

    fn persist_project(&mut self) -> Task<Message> {
        let Some(path) = self.project_path.clone() else {
            return Task::none();
        };
        match sync::persist_if_unchanged(&self.project, &path, self.last_saved_json.as_deref()) {
            Ok(bytes) => {
                self.last_saved_json = Some(bytes);
                Task::none()
            }
            Err(PersistError::Conflict) => {
                let task = self.reload_external_project();
                self.status_error =
                    Some("Project changed on disk; reloaded external changes".to_string());
                task
            }
            Err(PersistError::Failed(err)) => {
                self.status_error = Some(err);
                Task::none()
            }
        }
    }

    fn apply_loaded_project(&mut self, loaded: ProjectState) {
        let (live_playing, live_beat) = if self.previewing_pattern_id.is_some() {
            (false, self.project.playhead_beats)
        } else if let Some(engine) = &self.audio_engine {
            let clock = engine.clock();
            (clock.is_playing(), clock.playhead_beats())
        } else {
            (self.project.is_playing, self.project.playhead_beats)
        };

        self.project = loaded;
        self.project.is_playing = live_playing;
        self.project.playhead_beats = live_beat.clamp(0.0, self.project.total_beats());
        self.status_error = None;

        if self
            .selected_clip_id
            .is_some_and(|id| self.project.clip(id).is_none())
        {
            self.selected_clip_id = None;
        }
        if self.project.pattern(self.selected_pattern_id).is_none() {
            self.selected_pattern_id = self
                .project
                .patterns
                .first()
                .map(|p| p.id)
                .unwrap_or(PatternId(1));
        }
        if self
            .previewing_pattern_id
            .is_some_and(|id| self.project.pattern(id).is_none())
        {
            self.previewing_pattern_id = None;
        }
        if self
            .dragging_library_pattern
            .is_some_and(|id| self.project.pattern(id).is_none())
        {
            self.dragging_library_pattern = None;
        }
        self.invalidate_timeline();
    }

    fn reload_external_project(&mut self) -> Task<Message> {
        let Some(path) = self.project_path.clone() else {
            return Task::none();
        };
        let bytes = match std::fs::read(&path) {
            Ok(data) => data,
            Err(err) => {
                self.status_error = Some(format!("project reload error: {err}"));
                return Task::none();
            }
        };

        // Ignore filesystem notifications caused by our own atomic save.
        if self.last_saved_json.as_deref() == Some(bytes.as_slice()) {
            return Task::none();
        }

        let loaded: ProjectState = match serde_json::from_slice(&bytes) {
            Ok(project) => project,
            Err(err) => {
                self.status_error = Some(format!("project JSON error: {err}"));
                return Task::none();
            }
        };

        self.apply_loaded_project(loaded);
        self.last_saved_json = Some(bytes);
        self.sync_audio();
        let target_sf = self.project.soundfont_name.clone();
        self.sync_soundfont_task(target_sf, false)
    }

    fn sync_audio(&mut self) {
        if let Some(pid) = self.previewing_pattern_id {
            if let Some(pattern) = self.project.pattern(pid).cloned() {
                if let Some(engine) = &mut self.audio_engine {
                    engine.sync_pattern_preview(&pattern, self.project.bpm);
                    engine.collect_garbage();
                }
            } else {
                self.stop_preview();
            }
            return;
        }
        if let Some(engine) = &mut self.audio_engine {
            engine.sync_project(&self.project);
            engine.collect_garbage();
        }
    }

    fn stop_preview(&mut self) {
        self.previewing_pattern_id = None;
        if let Some(engine) = &mut self.audio_engine {
            engine.set_playing(false);
            engine.sync_project(&self.project);
            engine.seek_beat(self.project.playhead_beats);
            engine.collect_garbage();
        }
    }

    fn theme(&self) -> iced::Theme {
        theme::app_theme()
    }

    fn subscription(&self) -> Subscription<Message> {
        let keyboard = iced::event::listen_with(|event, status, _window| match (event, status) {
            (
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Space),
                    repeat: false,
                    ..
                }),
                iced::event::Status::Ignored,
            ) => Some(Message::TogglePlay),
            (
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                    key:
                        iced::keyboard::Key::Named(
                            iced::keyboard::key::Named::Backspace
                            | iced::keyboard::key::Named::Delete,
                        ),
                    repeat: false,
                    ..
                }),
                iced::event::Status::Ignored,
            ) => Some(Message::DeleteSelectedClip),
            _ => None,
        });

        let mut subs = vec![keyboard];
        if self.dragging_library_pattern.is_some() {
            subs.push(iced::event::listen_with(|event, status, _window| {
                match (event, status) {
                    (
                        iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                        iced::event::Status::Ignored,
                    ) => Some(Message::CancelLibraryDrag),
                    _ => None,
                }
            }));
        }
        if self.resizing_pane.is_some() {
            subs.push(iced::event::listen_with(
                |event, _status, _window| match event {
                    iced::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                        Some(Message::ResizeMove(position.x))
                    }
                    iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                        Some(Message::EndResize)
                    }
                    _ => None,
                },
            ));
        }
        if self.project.is_playing || self.previewing_pattern_id.is_some() {
            subs.push(iced::time::every(Duration::from_millis(16)).map(Message::Tick));
        }
        if let Some(path) = &self.project_path {
            subs.push(
                Subscription::run_with(path.clone(), sync::watch_project_file).map(|ev| match ev {
                    WatchEvent::Changed => Message::ExternalProjectChanged,
                    WatchEvent::Error(err) => Message::WatcherError(err),
                }),
            );
        }
        Subscription::batch(subs)
    }

    fn run_command(&mut self, command: Command) -> Option<CommandOutcome> {
        let should_persist = !matches!(
            command,
            Command::TogglePlay
                | Command::Stop
                | Command::SeekBeat(_)
                | Command::AdvancePlayhead { .. }
        );
        let affects_timeline = !matches!(
            command,
            Command::TogglePlay
                | Command::Stop
                | Command::ToggleLoop
                | Command::SetBpm(_)
                | Command::SeekBeat(_)
                | Command::AdvancePlayhead { .. }
                | Command::SetTrackVolume { .. }
                | Command::SelectSoundFont(_)
        );
        match self.project.apply(command) {
            Ok(outcome) => {
                self.status_error = None;
                if affects_timeline {
                    self.invalidate_timeline();
                }
                if should_persist {
                    let _ = self.persist_project();
                }
                Some(outcome)
            }
            Err(err) => {
                self.status_error = Some(err.to_string());
                None
            }
        }
    }

    fn submit_ai_prompt(&mut self, prompt: &str) -> Task<Message> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() || self.ai_busy {
            return Task::none();
        }

        if let Some((api_key, _source)) = self.effective_api_key() {
            let recent_history: Vec<(bool, String)> = self
                .ai_messages
                .iter()
                .map(|m| (m.role == ChatRole::User, m.text.clone()))
                .collect();
            let model = self.ai_settings.normalized_model().to_string();
            let initial_context = ai::compact_project_context(&self.project);
            let user_prompt = trimmed.to_string();

            self.push_chat(ChatMessage::user(trimmed));
            self.push_chat(ChatMessage::assistant_streaming("Connecting..."));
            self.streaming_msg_idx = Some(self.ai_messages.len() - 1);
            self.ai_input.clear();
            self.ai_busy = true;

            return Task::run(
                ai::stream_agent_turn(api_key, model, user_prompt, initial_context, recent_history),
                Message::AiStreamEvent,
            );
        }

        self.push_chat(ChatMessage::user(trimmed));

        let (name, category, bars, notes) = draft_pattern_from_prompt(trimmed);
        let summary_name = name.clone();
        if let Some(CommandOutcome::PatternCreated(new_id)) =
            self.run_command(Command::CreatePattern {
                name,
                category,
                bars,
                notes,
                is_ai_generated: true,
            })
        {
            self.selected_pattern_id = new_id;
            self.library_filter = None;
            self.ai_input.clear();
            self.invalidate_timeline();
            let bar_label = if bars == 1 {
                "1 bar".to_string()
            } else {
                format!("{bars} bars")
            };
            self.push_chat(ChatMessage::assistant(format!(
                "Generated \"{summary_name}\" ({}, {bar_label}) and selected it in the library. Click any empty timeline cell to place it.",
                category.label(),
            )));
        } else {
            self.push_chat(ChatMessage::assistant(
                "Could not generate pattern. Check the status message in the inspector.",
            ));
        }
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TogglePlay => {
                if self.previewing_pattern_id.is_some() {
                    self.stop_preview();
                }
                if self.run_command(Command::TogglePlay).is_some()
                    && let Some(engine) = &mut self.audio_engine
                {
                    engine.set_playing(self.project.is_playing);
                }
                self.last_tick = if self.project.is_playing {
                    Some(Instant::now())
                } else {
                    None
                };
            }
            Message::Stop => {
                if self.previewing_pattern_id.is_some() {
                    self.stop_preview();
                }
                if self.run_command(Command::Stop).is_some()
                    && let Some(engine) = &mut self.audio_engine
                {
                    engine.stop();
                }
                self.last_tick = None;
            }
            Message::ToggleLoop => {
                if self.run_command(Command::ToggleLoop).is_some() {
                    self.sync_audio();
                }
            }
            Message::ChangeBpm(delta) => {
                let target = (self.project.bpm as i32 + delta as i32)
                    .clamp(MIN_BPM as i32, MAX_BPM as i32) as u16;
                if self.run_command(Command::SetBpm(target)).is_some() {
                    if self.previewing_pattern_id.is_some() {
                        if let Some(engine) = &mut self.audio_engine {
                            engine.set_bpm(self.project.bpm);
                        }
                    } else {
                        self.sync_audio();
                    }
                }
            }
            Message::SelectSoundFont(name) => {
                return self.sync_soundfont_task(name, true);
            }
            Message::SoundFontLoaded {
                name,
                persist_on_load,
                result,
            } => {
                self.soundfont_loading = false;
                if !persist_on_load && name != self.project.soundfont_name {
                    return Task::none();
                }
                match result {
                    Ok(pending) => {
                        if let Some(synth) = pending.take()
                            && let Some(engine) = &mut self.audio_engine
                        {
                            if let Err(err) = engine.install_soundfont_synth(synth) {
                                self.status_error = Some(err.to_string());
                                return Task::none();
                            }
                            engine.collect_garbage();
                        }
                        self.loaded_soundfont_name = name.clone();
                        self.status_error = None;
                        if persist_on_load {
                            self.run_command(Command::SelectSoundFont(name));
                        }
                    }
                    Err(err) => {
                        self.status_error = Some(err);
                    }
                }
            }
            Message::ToggleVisualizer => {
                self.visualizer_enabled = !self.visualizer_enabled;
                self.invalidate_timeline();
            }
            Message::ToggleAiChat => {
                self.ai_chat_open = !self.ai_chat_open;
            }
            Message::ToggleExport => {
                self.export_open = !self.export_open;
                if !self.export_open {
                    self.export_status = None;
                    self.export_is_error = false;
                }
            }
            Message::SetExportFormat(format) => {
                self.export_format = format;
                self.export_status = None;
                self.export_is_error = false;
            }
            Message::RunExport => {
                if self.exporting {
                    return Task::none();
                }
                let stem = format!("beat-maker_{}bpm", self.project.bpm);
                let out_path = sync::unique_export_path(
                    Path::new(EXPORTS_DIR),
                    &stem,
                    self.export_format.extension(),
                );
                match self.export_format {
                    ExportFormat::Wav => {
                        let sf_path =
                            match sync::resolve_soundfont_path(&self.project.soundfont_name) {
                                Ok(path) => path,
                                Err(err) => {
                                    self.export_is_error = true;
                                    self.export_status = Some(format!("Export failed: {err}"));
                                    return Task::none();
                                }
                            };
                        let sample_rate = self
                            .audio_engine
                            .as_ref()
                            .map(AudioEngine::sample_rate)
                            .unwrap_or(DEFAULT_EXPORT_SAMPLE_RATE);
                        let project = self.project.clone();
                        self.exporting = true;
                        self.export_is_error = false;
                        self.export_status = Some("Exporting WAV...".to_string());
                        return Task::perform(
                            async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    export_wav(&project, &out_path, sample_rate, sf_path.as_deref())
                                        .map(|report| {
                                            format!(
                                                "Saved {} ({:.1}s)",
                                                report.path.display(),
                                                report.duration_seconds
                                            )
                                        })
                                        .map_err(|err| format!("Export failed: {err}"))
                                })
                                .await;
                                match res {
                                    Ok(inner) => inner,
                                    Err(join_err) => Err(format!("Export task failed: {join_err}")),
                                }
                            },
                            Message::ExportFinished,
                        );
                    }
                    ExportFormat::Json => {
                        match save_project_json_atomic(&self.project, &out_path) {
                            Ok(()) => {
                                self.export_is_error = false;
                                self.export_status = Some(format!("Saved {}", out_path.display()));
                            }
                            Err(err) => {
                                self.export_is_error = true;
                                self.export_status = Some(format!("Export failed: {err}"));
                            }
                        }
                    }
                }
            }
            Message::ExportFinished(result) => {
                self.exporting = false;
                match result {
                    Ok(msg) => {
                        self.export_is_error = false;
                        self.export_status = Some(msg);
                    }
                    Err(err) => {
                        self.export_is_error = true;
                        self.export_status = Some(err);
                    }
                }
            }
            Message::AiInputChanged(value) => {
                self.ai_input = value;
            }
            Message::SendAiChat => {
                let prompt = self.ai_input.clone();
                return self.submit_ai_prompt(&prompt);
            }
            Message::SendQuickPrompt(prompt) => {
                return self.submit_ai_prompt(prompt);
            }
            Message::ToggleAiSettings => {
                self.ai_settings_open = !self.ai_settings_open;
            }
            Message::AiKeyInputChanged(value) => {
                self.ai_key_input = value;
                self.ai_settings_status = None;
                self.ai_settings_is_error = false;
            }
            Message::AiModelInputChanged(value) => {
                self.ai_model_input = value;
                self.ai_settings_status = None;
                self.ai_settings_is_error = false;
            }
            Message::SelectAiModel(model) => {
                self.ai_model_input = model;
                self.ai_settings_status = None;
                self.ai_settings_is_error = false;
            }
            Message::RefreshModels => {
                if self.fetching_models {
                    return Task::none();
                }
                self.env_api_key = std::env::var("GEMINI_API_KEY").ok();
                if self.effective_api_key().is_none() {
                    self.ai_settings_is_error = true;
                    self.ai_settings_status =
                        Some("Save an API key or set GEMINI_API_KEY first".to_string());
                    return Task::none();
                }
                self.ai_settings_is_error = false;
                self.ai_settings_status = Some("Fetching models...".to_string());
                return self.trigger_model_fetch();
            }
            Message::ModelsFetched(result) => {
                self.fetching_models = false;
                match result {
                    Ok(models) => {
                        let count = models.len();
                        self.available_models = models;
                        self.ensure_current_model_in_list();
                        self.ai_settings_is_error = false;
                        self.ai_settings_status = Some(format!("Loaded {count} models from API"));
                    }
                    Err(err) => {
                        self.ai_settings_is_error = true;
                        self.ai_settings_status = Some(err);
                    }
                }
            }
            Message::SaveAiSettings => {
                let raw_model = {
                    let trimmed = self.ai_model_input.trim();
                    if trimmed.is_empty() {
                        settings::DEFAULT_MODEL
                    } else {
                        trimmed
                    }
                };
                let model = match ai::validate_model_name(raw_model) {
                    Ok(valid) => valid,
                    Err(err) => {
                        self.ai_settings_is_error = true;
                        self.ai_settings_status = Some(err);
                        return Task::none();
                    }
                };
                let next = AiSettings {
                    api_key: self.ai_key_input.trim().to_string(),
                    model: model.clone(),
                };
                match settings::save_settings(&next) {
                    Ok(_path) => {
                        self.ai_settings = next;
                        self.env_api_key = std::env::var("GEMINI_API_KEY").ok();
                        self.ai_key_input = self.ai_settings.api_key.clone();
                        self.ai_model_input = model;
                        self.ensure_current_model_in_list();
                        self.ai_settings_is_error = false;
                        let status = if cfg!(unix) {
                            "Saved to OS app config (0600)"
                        } else {
                            "Saved to OS app config"
                        };
                        self.ai_settings_status = Some(status.to_string());
                        return self.trigger_model_fetch();
                    }
                    Err(err) => {
                        self.ai_settings_is_error = true;
                        self.ai_settings_status = Some(err);
                    }
                }
            }
            Message::ClearAiSettings => {
                let next = AiSettings {
                    api_key: String::new(),
                    model: self.ai_settings.normalized_model().to_string(),
                };
                match settings::save_settings(&next) {
                    Ok(_path) => {
                        self.ai_settings = next;
                        self.env_api_key = std::env::var("GEMINI_API_KEY").ok();
                        self.ai_key_input.clear();
                        self.ai_settings_is_error = false;
                        self.ai_settings_status = Some("Cleared saved key".to_string());
                    }
                    Err(err) => {
                        self.ai_settings_is_error = true;
                        self.ai_settings_status = Some(err);
                    }
                }
            }
            Message::AiStreamEvent(event) => match event {
                ai::AiStreamEvent::Status(status) => {
                    if let Some(idx) = self.streaming_msg_idx
                        && let Some(msg) = self.ai_messages.get_mut(idx)
                    {
                        msg.status = Some(status);
                    }
                }
                ai::AiStreamEvent::ToolCall { name, args, reply } => {
                    let exec = ai::execute_tool_call(&mut self.project, &name, &args);
                    let mut reload_task = Task::none();
                    if let Some(pid) = exec.created_pattern_id
                        && self.project.pattern(pid).is_some()
                    {
                        self.selected_pattern_id = pid;
                        self.library_filter = None;
                    }
                    if let Some(label) = exec.action.clone() {
                        if let Some(idx) = self.streaming_msg_idx
                            && let Some(msg) = self.ai_messages.get_mut(idx)
                        {
                            msg.actions.push(label);
                        }
                        self.invalidate_timeline();
                        self.sync_audio();
                        reload_task = self.persist_project();
                    }
                    reply.send(exec);
                    return reload_task;
                }
                ai::AiStreamEvent::TextDelta(delta) => {
                    if let Some(idx) = self.streaming_msg_idx
                        && let Some(msg) = self.ai_messages.get_mut(idx)
                    {
                        msg.status = None;
                        msg.text.push_str(&delta);
                    }
                }
                ai::AiStreamEvent::Finished => {
                    if let Some(idx) = self.streaming_msg_idx
                        && let Some(msg) = self.ai_messages.get_mut(idx)
                    {
                        msg.status = None;
                        if msg.text.is_empty() && !msg.actions.is_empty() {
                            msg.text = "Done.".to_string();
                        }
                    }
                    self.ai_busy = false;
                    self.streaming_msg_idx = None;
                }
                ai::AiStreamEvent::Error(err) => {
                    if let Some(idx) = self.streaming_msg_idx
                        && let Some(msg) = self.ai_messages.get_mut(idx)
                    {
                        msg.status = None;
                        if !msg.text.is_empty() {
                            msg.text.push_str("\n\n");
                        }
                        msg.text.push_str(&format!("Error: {err}"));
                    } else {
                        self.push_chat(ChatMessage::assistant(format!("Error: {err}")));
                    }
                    self.ai_busy = false;
                    self.streaming_msg_idx = None;
                }
            },
            Message::SetLibraryFilter(filter) => {
                self.library_filter = filter;
            }
            Message::ToggleAiFilter => {
                self.ai_only_filter = !self.ai_only_filter;
            }
            Message::TogglePreviewPattern(pid) => {
                if self.previewing_pattern_id == Some(pid) {
                    self.stop_preview();
                } else if let Some(pattern) = self.project.pattern(pid).cloned() {
                    self.project.is_playing = false;
                    self.previewing_pattern_id = Some(pid);
                    self.selected_pattern_id = pid;
                    self.invalidate_timeline();
                    if let Some(engine) = &mut self.audio_engine {
                        engine.start_pattern_preview(&pattern, self.project.bpm);
                    }
                }
            }
            Message::StartLibraryDrag(pattern_id) => {
                self.selected_pattern_id = pattern_id;
                self.dragging_library_pattern = Some(pattern_id);
                self.invalidate_timeline();
            }
            Message::CancelLibraryDrag => {
                self.dragging_library_pattern = None;
                self.invalidate_timeline();
            }
            Message::StartResize(pane) => {
                let start_width = match pane {
                    ResizePane::Left => self.library_width,
                    ResizePane::Right => self.chat_width,
                };
                self.resizing_pane = Some(ResizeState {
                    pane,
                    anchor_x: None,
                    start_width,
                });
            }
            Message::ResizeMove(x) => {
                if let Some(state) = self.resizing_pane.as_mut() {
                    let anchor = *state.anchor_x.get_or_insert(x);
                    let delta = x - anchor;
                    match state.pane {
                        ResizePane::Left => {
                            self.library_width = (state.start_width + delta)
                                .clamp(LIBRARY_MIN_WIDTH, LIBRARY_MAX_WIDTH);
                        }
                        ResizePane::Right => {
                            self.chat_width =
                                (state.start_width - delta).clamp(CHAT_MIN_WIDTH, CHAT_MAX_WIDTH);
                        }
                    }
                }
            }
            Message::EndResize => {
                self.resizing_pane = None;
            }
            Message::AddTrack(category) => {
                let next_num = self.project.tracks.len() + 1;
                let (name, instrument_name) = match category {
                    Category::Drums => (format!("{next_num:02} DRUMS"), "808 Kit"),
                    Category::Bass => (format!("{next_num:02} BASS"), "Sub Bass"),
                    Category::Chords => (format!("{next_num:02} CHORDS"), "Electric Pad"),
                    Category::Lead => (format!("{next_num:02} LEAD"), "Mono Lead"),
                };
                if self
                    .run_command(Command::AddTrack {
                        name,
                        category,
                        instrument_name: instrument_name.to_string(),
                    })
                    .is_some()
                {
                    self.sync_audio();
                }
            }
            Message::DeleteSelectedClip => {
                if let Some(clip_id) = self.selected_clip_id
                    && self
                        .run_command(Command::RemoveClip { clip_id: clip_id.0 })
                        .is_some()
                {
                    self.selected_clip_id = None;
                    self.sync_audio();
                }
            }
            Message::ToggleMute(track_id) => {
                if self.run_command(Command::ToggleMute { track_id }).is_some() {
                    self.sync_audio();
                }
            }
            Message::ToggleSolo(track_id) => {
                if self.run_command(Command::ToggleSolo { track_id }).is_some() {
                    self.sync_audio();
                }
            }
            Message::SetTrackVolume(track_id, volume) => {
                // Apply live for immediate feedback without fsyncing on every drag pixel.
                match self
                    .project
                    .apply(Command::SetTrackVolume { track_id, volume })
                {
                    Ok(_) => {
                        self.status_error = None;
                        self.sync_audio();
                    }
                    Err(err) => {
                        self.status_error = Some(err.to_string());
                    }
                }
            }
            Message::CommitTrackVolume => {
                return self.persist_project();
            }
            Message::ToggleStep(step) => {
                let pitch = self
                    .project
                    .pattern(self.selected_pattern_id)
                    .map(|p| p.category.default_pitch())
                    .unwrap_or(60);
                if self
                    .run_command(Command::TogglePatternStep {
                        pattern_id: self.selected_pattern_id.0,
                        step,
                        pitch,
                    })
                    .is_some()
                {
                    self.sync_audio();
                }
            }
            Message::Timeline(event) => match event {
                TimelineEvent::SeekBeat(beat) => {
                    if self.previewing_pattern_id.is_some() {
                        self.stop_preview();
                    }
                    if self.run_command(Command::SeekBeat(beat)).is_some()
                        && let Some(engine) = &mut self.audio_engine
                    {
                        engine.seek_beat(self.project.playhead_beats);
                    }
                }
                TimelineEvent::SelectClip(clip_id) => {
                    self.selected_clip_id = Some(clip_id);
                    if let Some(clip) = self.project.clip(clip_id) {
                        self.selected_pattern_id = clip.pattern_id;
                    }
                    self.invalidate_timeline();
                }
                TimelineEvent::PlaceClip {
                    track_id,
                    pattern_id,
                    start_bar,
                } => {
                    if let Some(CommandOutcome::ClipPlaced(new_id)) =
                        self.run_command(Command::PlaceClip {
                            track_id: track_id.0,
                            pattern_id: pattern_id.0,
                            start_bar,
                        })
                    {
                        self.selected_clip_id = Some(new_id);
                        self.sync_audio();
                    }
                }
                TimelineEvent::DropLibraryPattern {
                    pattern_id,
                    track_id,
                    start_bar,
                } => {
                    self.dragging_library_pattern = None;
                    if let Some(CommandOutcome::ClipPlaced(new_id)) =
                        self.run_command(Command::PlaceClip {
                            track_id: track_id.0,
                            pattern_id: pattern_id.0,
                            start_bar,
                        })
                    {
                        self.selected_clip_id = Some(new_id);
                        self.selected_pattern_id = pattern_id;
                        self.sync_audio();
                    }
                    self.invalidate_timeline();
                }
                TimelineEvent::MoveClip {
                    clip_id,
                    target_track_id,
                    target_start_bar,
                } => {
                    if self
                        .run_command(Command::MoveClip {
                            clip_id,
                            target_track_id,
                            target_start_bar,
                        })
                        .is_some()
                    {
                        self.selected_clip_id = Some(clip_id);
                        self.sync_audio();
                    }
                }
                TimelineEvent::RemoveClip(clip_id) => {
                    if self
                        .run_command(Command::RemoveClip { clip_id: clip_id.0 })
                        .is_some()
                    {
                        if self.selected_clip_id == Some(clip_id) {
                            self.selected_clip_id = None;
                        }
                        self.sync_audio();
                    }
                }
                TimelineEvent::CancelLibraryDrag => {
                    self.dragging_library_pattern = None;
                    self.invalidate_timeline();
                }
            },
            Message::ExternalProjectChanged => {
                return self.reload_external_project();
            }
            Message::WatcherError(err) => {
                self.sync_active = false;
                self.status_error = Some(err);
            }
            Message::Tick(now) => {
                if self.previewing_pattern_id.is_some() {
                    if let Some(engine) = &mut self.audio_engine {
                        engine.collect_garbage();
                    }
                } else if let Some(engine) = &mut self.audio_engine {
                    let clock = engine.clock();
                    self.project.playhead_beats = clock.playhead_beats();
                    self.project.is_playing = clock.is_playing();
                    engine.collect_garbage();
                    self.last_tick = if self.project.is_playing {
                        Some(now)
                    } else {
                        None
                    };
                } else {
                    let dt = self
                        .last_tick
                        .map(|prev| now.saturating_duration_since(prev).as_secs_f32().min(0.25))
                        .unwrap_or(0.016);
                    self.last_tick = Some(now);
                    self.run_command(Command::AdvancePlayhead { delta_seconds: dt });
                    if !self.project.is_playing {
                        self.last_tick = None;
                    }
                }
            }
        }
        Task::none()
    }

    fn view_splitter(&self, pane: ResizePane) -> Element<'_, Message> {
        let active = self.resizing_pane.is_some_and(|r| r.pane == pane);
        let line_color = if active {
            theme::ACCENT_LOOP
        } else {
            theme::BORDER
        };
        let handle = container(
            container(Space::new())
                .width(1)
                .height(Length::Fill)
                .style(move |_| theme::flat_bg(line_color)),
        )
        .width(6)
        .height(Length::Fill)
        .align_x(alignment::Horizontal::Center)
        .style(|_| theme::flat_bg(theme::BG_DEEP));

        mouse_area(handle)
            .on_press(Message::StartResize(pane))
            .interaction(mouse::Interaction::ResizingHorizontally)
            .into()
    }

    fn view(&self) -> Element<'_, Message> {
        let top_bar = self.view_transport_bar();
        let mut body = row![
            self.view_loop_library(),
            self.view_splitter(ResizePane::Left),
            self.view_timeline_area(),
        ]
        .height(Length::Fill)
        .width(Length::Fill);

        if self.ai_chat_open {
            body = body
                .push(self.view_splitter(ResizePane::Right))
                .push(self.view_ai_chat_panel());
        }

        let bottom = self.view_step_inspector();

        let mut layout = column![
            top_bar,
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::divider()),
        ];

        if self.export_open {
            layout = layout.push(self.view_export_strip()).push(
                container(Space::new())
                    .width(Length::Fill)
                    .height(1)
                    .style(|_| theme::divider()),
            );
        }

        let layout = layout.push(body).push(
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::divider()),
        );
        let layout = layout.push(bottom);

        container(layout)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| theme::flat_bg(theme::BG_DEEP))
            .into()
    }

    fn view_transport_bar(&self) -> Element<'_, Message> {
        let (bar, beat) = self.project.position_bar_beat();
        let pos_text = format!("BAR {bar:02}.{beat}");

        let brand = text("BEAT-MAKER")
            .size(14)
            .font(Font::MONOSPACE)
            .color(theme::TEXT);

        let play_label = if self.project.is_playing {
            "■ PAUSE"
        } else {
            "▶ PLAY"
        };
        let play_btn = button(text(play_label).size(11).font(Font::MONOSPACE))
            .padding([6, 12])
            .style(theme::transport_button(
                self.project.is_playing,
                theme::ACCENT_PLAY,
            ))
            .on_press(Message::TogglePlay);

        let rew_btn = button(text("⏮ REW").size(11).font(Font::MONOSPACE))
            .padding([6, 10])
            .style(theme::transport_button(false, theme::TEXT_MUTED))
            .on_press(Message::Stop);

        let loop_btn = button(text("⟳ LOOP").size(11).font(Font::MONOSPACE))
            .padding([6, 10])
            .style(theme::transport_button(
                self.project.loop_enabled,
                theme::ACCENT_LOOP,
            ))
            .on_press(Message::ToggleLoop);

        let position_readout = container(
            text(pos_text)
                .size(13)
                .font(Font::MONOSPACE)
                .color(theme::TEXT),
        )
        .padding([5, 12])
        .style(|_| theme::pill_badge(theme::BORDER_STRONG, theme::BG_DEEP, theme::TEXT));

        let bpm_group = row![
            button(text("−").size(12).font(Font::MONOSPACE))
                .padding([5, 9])
                .style(theme::transport_button(false, theme::TEXT_MUTED))
                .on_press(Message::ChangeBpm(-5)),
            container(
                text(format!("{:3} BPM", self.project.bpm))
                    .size(12)
                    .font(Font::MONOSPACE)
                    .color(theme::TEXT),
            )
            .padding([5, 10])
            .style(|_| theme::pill_badge(theme::BORDER, theme::BG_DEEP, theme::TEXT)),
            button(text("+").size(12).font(Font::MONOSPACE))
                .padding([5, 9])
                .style(theme::transport_button(false, theme::TEXT_MUTED))
                .on_press(Message::ChangeBpm(5)),
        ]
        .spacing(4)
        .align_y(alignment::Vertical::Center);

        let sf_options: Vec<String> = self.soundfont_options.clone();
        let sf_picker = row![
            text(if self.soundfont_loading {
                "SF2…"
            } else {
                "SF2"
            })
            .size(10)
            .font(Font::MONOSPACE)
            .color(theme::TEXT_MUTED),
            pick_list(
                sf_options,
                Some(self.project.soundfont_name.clone()),
                Message::SelectSoundFont
            )
            .text_size(11)
            .padding([5, 10])
            .width(152)
            .style(theme::dark_pick_list)
            .menu_style(theme::dark_pick_list_menu),
        ]
        .spacing(6)
        .align_y(alignment::Vertical::Center);

        let vis_btn = button(text("[ 3D BG ]").size(11).font(Font::MONOSPACE))
            .padding([6, 10])
            .style(theme::transport_button(
                self.visualizer_enabled,
                theme::ACCENT_LOOP,
            ))
            .on_press(Message::ToggleVisualizer);

        let ai_btn = button(text("◆ AI CHAT").size(11).font(Font::MONOSPACE))
            .padding([6, 12])
            .style(theme::transport_button(self.ai_chat_open, theme::ACCENT_AI))
            .on_press(Message::ToggleAiChat);

        let export_btn = button(text("[ EXPORT ]").size(11).font(Font::MONOSPACE))
            .padding([6, 12])
            .style(theme::transport_button(
                self.export_open,
                theme::ACCENT_LOOP,
            ))
            .on_press(Message::ToggleExport);

        let bar_row = row![
            brand,
            container(Space::new())
                .width(1)
                .height(22)
                .style(|_| theme::divider()),
            row![play_btn, rew_btn, loop_btn]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
            position_readout,
            bpm_group,
            Space::new().width(Length::Fill),
            sf_picker,
            vis_btn,
            ai_btn,
            export_btn,
        ]
        .spacing(12)
        .padding([10, 14])
        .align_y(alignment::Vertical::Center);

        container(bar_row)
            .width(Length::Fill)
            .style(|_| theme::flat_bg(theme::BG_PANEL))
            .into()
    }

    fn view_export_strip(&self) -> Element<'_, Message> {
        let mut format_pills = row![].spacing(4).align_y(alignment::Vertical::Center);
        for fmt in ExportFormat::ALL {
            let active = self.export_format == fmt;
            format_pills = format_pills.push(
                button(text(fmt.label()).size(10).font(Font::MONOSPACE))
                    .padding([4, 9])
                    .style(theme::filter_chip(active, theme::ACCENT_LOOP))
                    .on_press(Message::SetExportFormat(fmt)),
            );
        }

        let summary = text(format!(
            "{} BPM · {} BARS",
            self.project.bpm, self.project.total_bars
        ))
        .size(10)
        .font(Font::MONOSPACE)
        .color(theme::TEXT_MUTED);

        let mut strip = row![
            text("FORMAT")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_DIM),
            format_pills,
            container(Space::new())
                .width(1)
                .height(16)
                .style(|_| theme::divider()),
            summary,
        ]
        .spacing(10)
        .padding([7, 14])
        .align_y(alignment::Vertical::Center);

        if let Some(status) = &self.export_status {
            let status_color = if self.export_is_error {
                theme::DANGER
            } else {
                theme::ACCENT_PLAY
            };
            strip = strip.push(
                text(status.clone())
                    .size(10)
                    .font(Font::MONOSPACE)
                    .color(status_color),
            );
        }

        let export_label = if self.exporting {
            "[ EXPORTING... ]"
        } else {
            "[ EXPORT NOW ]"
        };
        let mut export_now_btn = button(text(export_label).size(10).font(Font::MONOSPACE))
            .padding([4, 10])
            .style(theme::transport_button(!self.exporting, theme::ACCENT_PLAY));
        if !self.exporting {
            export_now_btn = export_now_btn.on_press(Message::RunExport);
        }

        let close_btn = button(text("[ × ]").size(10).font(Font::MONOSPACE))
            .padding([4, 8])
            .style(theme::transport_button(false, theme::TEXT_MUTED))
            .on_press(Message::ToggleExport);

        strip = strip
            .push(Space::new().width(Length::Fill))
            .push(export_now_btn)
            .push(close_btn);

        container(strip)
            .width(Length::Fill)
            .style(|_| theme::flat_bg(theme::BG_PANEL))
            .into()
    }

    fn view_ai_chat_panel(&self) -> Element<'_, Message> {
        let key_source = self.effective_api_key().map(|(_, src)| src);
        chat::view_panel(
            ChatPanelProps {
                width: self.chat_width,
                messages: &self.ai_messages,
                input: &self.ai_input,
                ai_busy: self.ai_busy,
                key_source,
                settings_open: self.ai_settings_open,
                key_input: &self.ai_key_input,
                model_input: &self.ai_model_input,
                settings_status: self.ai_settings_status.as_deref(),
                settings_is_error: self.ai_settings_is_error,
                available_models: &self.available_models,
                fetching_models: self.fetching_models,
            },
            ChatCallbacks {
                on_input: Message::AiInputChanged,
                on_send: Message::SendAiChat,
                on_quick_prompt: Message::SendQuickPrompt,
                on_toggle_settings: Message::ToggleAiSettings,
                on_key_input: Message::AiKeyInputChanged,
                on_model_input: Message::AiModelInputChanged,
                on_select_model: Message::SelectAiModel,
                on_refresh_models: Message::RefreshModels,
                on_save_settings: Message::SaveAiSettings,
                on_clear_settings: Message::ClearAiSettings,
            },
        )
    }

    fn view_loop_library(&self) -> Element<'_, Message> {
        let header = row![
            text("LOOP LIBRARY")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_MUTED),
            Space::new().width(Length::Fill),
            text(format!("{}", self.project.patterns.len()))
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_DIM),
        ]
        .padding([10, 12]);

        let mut filters = row![
            button(text("ALL").size(9).font(Font::MONOSPACE))
                .padding([4, 6])
                .style(theme::filter_chip(
                    self.library_filter.is_none(),
                    theme::TEXT_MUTED,
                ))
                .on_press(Message::SetLibraryFilter(None)),
        ]
        .spacing(4);

        for cat in Category::ALL {
            let short = match cat {
                Category::Drums => "DRM",
                Category::Bass => "BAS",
                Category::Chords => "CHD",
                Category::Lead => "LED",
            };
            filters = filters.push(
                button(text(short).size(9).font(Font::MONOSPACE))
                    .padding([4, 6])
                    .style(theme::filter_chip(
                        self.library_filter == Some(cat),
                        theme::from_rgb_array(cat.accent_rgb()),
                    ))
                    .on_press(Message::SetLibraryFilter(Some(cat))),
            );
        }

        filters = filters.push(
            button(text("AI").size(9).font(Font::MONOSPACE))
                .padding([4, 6])
                .style(theme::filter_chip(self.ai_only_filter, theme::ACCENT_PLAY))
                .on_press(Message::ToggleAiFilter),
        );

        let mut cards = column![].spacing(6).padding([6, 10]);
        let mut matched_any = false;
        for pattern in self.project.patterns.iter().filter(|p| {
            let category_matches = self
                .library_filter
                .map(|cat| p.category == cat)
                .unwrap_or(true);
            let ai_matches = !self.ai_only_filter || p.is_ai_generated;
            category_matches && ai_matches
        }) {
            matched_any = true;
            let accent = theme::from_rgb_array(pattern.color);
            let selected = pattern.id == self.selected_pattern_id;
            let dragging = self.dragging_library_pattern == Some(pattern.id);
            let bar_label = if pattern.bars == 1 {
                "1 BAR".to_string()
            } else {
                format!("{} BARS", pattern.bars)
            };

            let mut title_row = row![
                text(pattern.name.clone())
                    .size(12)
                    .color(theme::TEXT)
                    .wrapping(text::Wrapping::None)
                    .width(Length::Fill),
            ]
            .spacing(4)
            .align_y(alignment::Vertical::Center);

            if dragging || pattern.is_ai_generated {
                let mut badges = row![].spacing(4).align_y(alignment::Vertical::Center);
                if dragging {
                    badges = badges.push(
                        container(
                            text("DRAGGING")
                                .size(8)
                                .font(Font::MONOSPACE)
                                .color(theme::CLIP_SELECTED),
                        )
                        .padding([1, 4])
                        .style(move |_| {
                            theme::pill_badge(
                                theme::CLIP_SELECTED,
                                theme::with_alpha(accent, 0.30),
                                theme::CLIP_SELECTED,
                            )
                        }),
                    );
                }
                if pattern.is_ai_generated {
                    badges = badges.push(
                        container(
                            text("AI")
                                .size(8)
                                .font(Font::MONOSPACE)
                                .color(theme::rgb(0xE2, 0xDA, 0xFF)),
                        )
                        .padding([1, 5])
                        .style(|_| theme::ai_badge_style()),
                    );
                }
                title_row = title_row.push(badges);
            }

            let card_body = row![
                container(Space::new())
                    .width(3)
                    .height(38)
                    .style(move |_| theme::flat_bg(accent)),
                column![
                    title_row,
                    row![
                        text(pattern.category.label())
                            .size(9)
                            .font(Font::MONOSPACE)
                            .color(accent),
                        text("·").size(9).color(theme::TEXT_DIM),
                        text(bar_label)
                            .size(9)
                            .font(Font::MONOSPACE)
                            .color(theme::TEXT_MUTED),
                        Space::new().width(Length::Fill),
                        text(format!("{} ST", pattern.notes.len()))
                            .size(9)
                            .font(Font::MONOSPACE)
                            .color(theme::TEXT_DIM),
                    ]
                    .spacing(4)
                    .align_y(alignment::Vertical::Center),
                ]
                .spacing(4)
                .width(Length::Fill),
            ]
            .spacing(8)
            .padding([6, 8])
            .align_y(alignment::Vertical::Center);

            let previewing = self.previewing_pattern_id == Some(pattern.id);
            let preview_label = if previewing { "■" } else { "▶" };
            let preview_btn = button(text(preview_label).size(10).font(Font::MONOSPACE))
                .padding([6, 8])
                .style(theme::transport_button(previewing, theme::ACCENT_PLAY))
                .on_press(Message::TogglePreviewPattern(pattern.id));

            let draggable_body = mouse_area(card_body)
                .on_press(Message::StartLibraryDrag(pattern.id))
                .interaction(if dragging {
                    mouse::Interaction::Grabbing
                } else {
                    mouse::Interaction::Grab
                });

            let card_row = row![draggable_body, container(preview_btn).padding([0, 6])]
                .align_y(alignment::Vertical::Center);

            let card = container(card_row)
                .width(Length::Fill)
                .style(move |_| theme::loop_card_container(selected, dragging, accent));

            cards = cards.push(card);
        }

        if !matched_any && self.ai_only_filter {
            cards = cards.push(
                container(
                    text("No AI loops yet. Generate one in AI CHAT.")
                        .size(10)
                        .color(theme::TEXT_MUTED),
                )
                .padding([12, 8])
                .width(Length::Fill),
            );
        }

        let content = column![
            header,
            container(filters).padding([0, 10]),
            Space::new().height(8),
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::divider()),
            scrollable(cards)
                .height(Length::Fill)
                .width(Length::Fill)
                .style(theme::dark_scrollable),
        ]
        .height(Length::Fill);

        container(content)
            .width(self.library_width)
            .height(Length::Fill)
            .style(|_| theme::flat_bg(theme::BG_PANEL))
            .into()
    }

    fn view_timeline_area(&self) -> Element<'_, Message> {
        let vis_on = self.visualizer_enabled;
        let header_bg = if vis_on {
            theme::with_alpha(theme::BG_PANEL, 0.84)
        } else {
            theme::BG_PANEL
        };
        let canvas_wrapper_bg = if vis_on {
            Color::TRANSPARENT
        } else {
            theme::BG_DEEP
        };

        let ruler_spacer = container(
            text("TRACKS")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_DIM),
        )
        .width(TRACK_HEADER_WIDTH)
        .height(RULER_HEIGHT - 1.0)
        .padding([0, 12])
        .align_y(alignment::Vertical::Center);

        let mut track_headers = column![
            ruler_spacer,
            container(Space::new())
                .width(TRACK_HEADER_WIDTH)
                .height(1)
                .style(|_| theme::flat_bg(theme::BORDER_STRONG)),
        ];

        for track in &self.project.tracks {
            track_headers = track_headers.push(self.view_track_header(track));
            track_headers = track_headers.push(
                container(Space::new())
                    .width(TRACK_HEADER_WIDTH)
                    .height(1)
                    .style(|_| theme::divider()),
            );
        }

        track_headers = track_headers.push(self.view_add_track_bar());

        let header_col = container(track_headers)
            .width(TRACK_HEADER_WIDTH)
            .height(Length::Shrink)
            .style(move |_| theme::flat_bg(header_bg));

        let tl = TimelineCanvas {
            project: &self.project,
            selected_pattern_id: self.selected_pattern_id,
            selected_clip_id: self.selected_clip_id,
            dragging_library_pattern: self.dragging_library_pattern,
            transparent_bg: vis_on,
            cache: &self.timeline_cache,
        };
        let canvas_w = tl.canvas_width();
        let canvas_h = tl.canvas_height();

        let timeline_canvas = canvas(tl).width(canvas_w).height(canvas_h);

        let timeline_scroll = scrollable(timeline_canvas)
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::new().width(6).scroller_width(6),
            ))
            .width(Length::Fill)
            .height(canvas_h + 10.0)
            .style(theme::dark_scrollable);

        let tracks_body = row![
            header_col,
            container(Space::new())
                .width(1)
                .height(Length::Fill)
                .style(|_| theme::divider()),
            container(timeline_scroll)
                .width(Length::Fill)
                .height(Length::Shrink)
                .style(move |_| theme::flat_bg(canvas_wrapper_bg)),
        ]
        .width(Length::Fill)
        .height(Length::Shrink);

        let timeline_foreground: Element<'_, Message> = scrollable(tracks_body)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::dark_scrollable)
            .into();

        if vis_on {
            let shader_bg = shader(BeatVisualizer {
                beat: self.project.playhead_beats,
                is_playing: self.project.is_playing,
                energy: compute_beat_energy(&self.project),
            })
            .width(Length::Fill)
            .height(Length::Fill);

            container(stack![shader_bg, timeline_foreground])
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| theme::flat_bg(theme::BG_DEEP))
                .into()
        } else {
            container(timeline_foreground)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| theme::flat_bg(theme::BG_DEEP))
                .into()
        }
    }

    fn view_add_track_bar(&self) -> Element<'_, Message> {
        let add_btn = |cat: Category, label: &'static str| {
            let accent = theme::from_rgb_array(cat.accent_rgb());
            button(
                container(text(label).size(9).font(Font::MONOSPACE).color(accent))
                    .width(Length::Fill)
                    .align_x(alignment::Horizontal::Center),
            )
            .width(Length::Fill)
            .padding([4, 6])
            .style(theme::filter_chip(false, accent))
            .on_press(Message::AddTrack(cat))
        };

        let controls = column![
            text("+ ADD TRACK")
                .size(9)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_DIM),
            row![
                add_btn(Category::Drums, "+ DRM"),
                add_btn(Category::Bass, "+ BAS"),
            ]
            .spacing(4),
            row![
                add_btn(Category::Chords, "+ CHD"),
                add_btn(Category::Lead, "+ LED"),
            ]
            .spacing(4),
        ]
        .spacing(5)
        .padding([8, 10]);

        container(controls).width(TRACK_HEADER_WIDTH).into()
    }

    fn view_track_header(&self, track: &Track) -> Element<'_, Message> {
        let accent = theme::from_rgb_array(track.category.accent_rgb());
        let tid = track.id.0;
        let muted = track.muted;
        let solo = track.solo;
        let audible = self.project.is_track_audible(track.id);
        let pct = (track.volume * 100.0).round() as u8;

        let mute_btn = button(text("M").size(10).font(Font::MONOSPACE))
            .padding([3, 7])
            .style(theme::transport_button(muted, theme::ACCENT_MUTE))
            .on_press(Message::ToggleMute(tid));

        let solo_btn = button(text("S").size(10).font(Font::MONOSPACE))
            .padding([3, 7])
            .style(theme::transport_button(solo, theme::ACCENT_SOLO))
            .on_press(Message::ToggleSolo(tid));

        let vol_slider = slider(0.0..=1.0, track.volume, move |v| {
            Message::SetTrackVolume(tid, v)
        })
        .on_release(Message::CommitTrackVolume)
        .step(0.01_f32)
        .width(Length::Fill)
        .style(theme::track_slider(if audible {
            accent
        } else {
            theme::TEXT_DIM
        }));

        let inner = column![
            row![
                text(track.name.clone())
                    .size(11)
                    .font(Font::MONOSPACE)
                    .color(if audible {
                        theme::TEXT
                    } else {
                        theme::TEXT_DIM
                    }),
                Space::new().width(Length::Fill),
                mute_btn,
                solo_btn,
            ]
            .spacing(4)
            .align_y(alignment::Vertical::Center),
            text(track.instrument_name.clone())
                .size(10)
                .color(theme::TEXT_MUTED),
            row![
                vol_slider,
                text(format!("{pct:>3}%"))
                    .size(9)
                    .font(Font::MONOSPACE)
                    .color(theme::TEXT_MUTED),
            ]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
        ]
        .spacing(7)
        .padding([10, 10]);

        let row_widget = row![
            container(Space::new())
                .width(4)
                .height(TRACK_HEIGHT - 1.0)
                .style(move |_| theme::flat_bg(if audible {
                    accent
                } else {
                    theme::with_alpha(accent, 0.35)
                })),
            container(inner)
                .width(Length::Fill)
                .height(TRACK_HEIGHT - 1.0)
                .align_y(alignment::Vertical::Center),
        ];

        container(row_widget)
            .width(TRACK_HEADER_WIDTH)
            .height(TRACK_HEIGHT - 1.0)
            .into()
    }

    fn view_step_inspector(&self) -> Element<'_, Message> {
        let selected = self.project.pattern(self.selected_pattern_id);

        let (title, category_label, bars_label, accent, steps_count) = match selected {
            Some(p) => (
                p.name.clone(),
                p.category.label().to_string(),
                if p.bars == 1 {
                    "1 BAR".to_string()
                } else {
                    format!("{} BARS", p.bars)
                },
                theme::from_rgb_array(p.color),
                p.steps_per_bar.min(DEFAULT_STEPS_PER_BAR),
            ),
            None => (
                "No Pattern".to_string(),
                "-".to_string(),
                "-".to_string(),
                theme::TEXT_MUTED,
                DEFAULT_STEPS_PER_BAR,
            ),
        };

        let active_playhead_step = if self.project.is_playing {
            let beat_in_bar = self.project.playhead_beats.rem_euclid(4.0);
            Some((beat_in_bar * 4.0).floor() as u8 % DEFAULT_STEPS_PER_BAR)
        } else {
            None
        };

        let mut header = row![
            container(Space::new())
                .width(3)
                .height(14)
                .style(move |_| theme::flat_bg(accent)),
            text(title).size(12).color(theme::TEXT),
            container(
                text(category_label)
                    .size(9)
                    .font(Font::MONOSPACE)
                    .color(accent)
            )
            .padding([2, 6])
            .style(move |_| theme::pill_badge(
                theme::with_alpha(accent, 0.5),
                theme::with_alpha(accent, 0.12),
                accent
            )),
            text(bars_label)
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_MUTED),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center);

        if self
            .selected_clip_id
            .is_some_and(|id| self.project.clip(id).is_some())
        {
            header = header.push(
                button(text("DEL CLIP").size(9).font(Font::MONOSPACE))
                    .padding([3, 8])
                    .style(theme::transport_button(false, theme::DANGER))
                    .on_press(Message::DeleteSelectedClip),
            );
        }

        header = header.push(Space::new().width(Length::Fill));
        if let Some(path) = &self.project_path {
            let file_label = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("project.json");
            let (badge_label, badge_color) = if self.sync_active {
                (format!("SYNC: {file_label}"), theme::ACCENT_LOOP)
            } else {
                (format!("SYNC OFF: {file_label}"), theme::TEXT_DIM)
            };
            header = header.push(
                container(
                    text(badge_label)
                        .size(9)
                        .font(Font::MONOSPACE)
                        .color(badge_color),
                )
                .padding([2, 6])
                .style(move |_| {
                    theme::pill_badge(
                        theme::with_alpha(badge_color, 0.5),
                        theme::with_alpha(badge_color, 0.12),
                        badge_color,
                    )
                }),
            );
        }
        header = header.push(if let Some(err) = &self.status_error {
            text(format!("ERR: {err}"))
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::DANGER)
        } else if let Some(engine) = &self.audio_engine {
            let sr = engine.sample_rate();
            let rate_label = if sr.is_multiple_of(1000) {
                format!("{}kHz", sr / 1000)
            } else {
                format!("{:.1}kHz", sr as f32 / 1000.0)
            };
            text(format!(
                "AUDIO: {} · {rate_label}",
                self.project.soundfont_name.to_uppercase()
            ))
            .size(10)
            .font(Font::MONOSPACE)
            .color(theme::ACCENT_PLAY)
        } else if let Some(err) = &self.audio_init_error {
            text(format!("AUDIO UNAVAILABLE: {err}"))
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::DANGER)
        } else {
            text("AUDIO: OFFLINE")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::ACCENT_SOLO)
        });

        let mut step_row = row![].spacing(4).align_y(alignment::Vertical::Center);
        for step in 0..steps_count {
            if step > 0 && step % 4 == 0 {
                step_row = step_row.push(Space::new().width(8));
            }
            let active = selected.map(|p| p.has_step(step)).unwrap_or(false);
            let is_beat_start = step % 4 == 0;
            let is_playhead_step = active_playhead_step == Some(step);

            let pad = button(
                container(
                    text(format!("{:02}", step + 1))
                        .size(9)
                        .font(Font::MONOSPACE),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(alignment::Horizontal::Center)
                .align_y(alignment::Vertical::Center),
            )
            .width(Length::Fill)
            .height(48)
            .padding(0)
            .style(theme::step_pad_button(
                active,
                is_beat_start,
                is_playhead_step,
                accent,
            ))
            .on_press(Message::ToggleStep(step));

            step_row = step_row.push(pad);
        }

        let hint = row![
            text("Space: Play/Pause  ·  Drag from Library / Click empty: Place  ·  Click/Drag clip: Select/Move  ·  Backspace: Delete  ·  Ruler: Scrub")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_DIM),
            Space::new().width(Length::Fill),
            text("STEP INSPECTOR (16TH)")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_DIM),
        ]
        .align_y(alignment::Vertical::Center);

        let inspector = column![header, step_row, hint]
            .spacing(10)
            .padding([12, 16])
            .width(Length::Fill);

        container(inspector)
            .width(Length::Fill)
            .height(INSPECTOR_HEIGHT)
            .style(|_| theme::flat_bg(theme::BG_PANEL))
            .into()
    }
}
