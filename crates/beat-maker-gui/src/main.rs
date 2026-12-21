mod theme;
mod timeline;
mod visualizer;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use beat_maker_core::{
    AudioEngine, BUILTIN_SYNTH_NAME, Category, ClipId, Command, CommandOutcome,
    DEFAULT_STEPS_PER_BAR, MAX_BPM, MIN_BPM, PatternId, PersistenceError, ProjectState, Track,
    discover_soundfonts, draft_pattern_from_prompt, export_project_json, export_wav,
    load_project_json, save_project_json_atomic,
};
use iced::alignment;
use iced::futures::{SinkExt, StreamExt, channel::mpsc};
use iced::widget::{
    Space, button, canvas, column, container, mouse_area, pick_list, row, scrollable, shader,
    slider, stack, text, text_input,
};
use iced::{Color, Element, Font, Length, Size, Subscription, Task, mouse, window};
use notify::{EventKind, RecursiveMode, Watcher};

use timeline::{RULER_HEIGHT, TRACK_HEIGHT, TimelineCanvas, TimelineEvent};
use visualizer::{BeatVisualizer, compute_beat_energy};

const SOUNDFONTS_DIR: &str = "soundfonts";
const EXPORTS_DIR: &str = "exports";
const DEFAULT_EXPORT_SAMPLE_RATE: u32 = 44_100;
const QUICK_PROMPTS: [&str; 3] = ["Lo-Fi Drums", "Acid Bass", "Chill Pad"];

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
        .title("BEAT-MAKER — UI Mock")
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
enum ChatRole {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
struct ChatMessage {
    role: ChatRole,
    text: String,
}

impl ChatMessage {
    fn user(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            text: text.into(),
        }
    }

    fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizePane {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportFormat {
    Wav,
    Midi,
    Json,
}

impl ExportFormat {
    const ALL: [ExportFormat; 3] = [ExportFormat::Wav, ExportFormat::Midi, ExportFormat::Json];

    fn label(self) -> &'static str {
        match self {
            ExportFormat::Wav => "WAV",
            ExportFormat::Midi => "MIDI",
            ExportFormat::Json => "JSON",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            ExportFormat::Wav => "wav",
            ExportFormat::Midi => "mid",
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
    audio_engine: Option<AudioEngine>,
    audio_init_error: Option<String>,
    soundfont_options: Vec<String>,
    selected_pattern_id: PatternId,
    selected_clip_id: Option<ClipId>,
    dragging_library_pattern: Option<PatternId>,
    library_filter: Option<Category>,
    library_width: f32,
    chat_width: f32,
    resizing_pane: Option<ResizeState>,
    visualizer_enabled: bool,
    ai_chat_open: bool,
    ai_input: String,
    ai_messages: Vec<ChatMessage>,
    export_open: bool,
    export_format: ExportFormat,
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
    ToggleVisualizer,
    ToggleAiChat,
    ToggleExport,
    SetExportFormat(ExportFormat),
    RunExport,
    AiInputChanged(String),
    SendAiChat,
    SendQuickPrompt(&'static str),
    SetLibraryFilter(Option<Category>),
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
    ToggleStep(u8),
    Timeline(TimelineEvent),
    ExternalProjectChanged,
    Tick(Instant),
}

fn parse_project_arg() -> Result<Option<PathBuf>, String> {
    let mut args = std::env::args().skip(1);
    let mut project_path = None;

    while let Some(arg) = args.next() {
        if arg == "--project" {
            let value = args
                .next()
                .ok_or_else(|| "missing path after --project".to_string())?;
            project_path = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--project=") {
            if value.is_empty() {
                return Err("missing path in --project=<path>".to_string());
            }
            project_path = Some(PathBuf::from(value));
        }
    }

    Ok(project_path)
}

fn normalize_project_path(raw: PathBuf) -> PathBuf {
    let abs = if raw.is_absolute() {
        raw
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&raw))
            .unwrap_or(raw)
    };
    if let (Some(parent), Some(file_name)) = (abs.parent(), abs.file_name())
        && let Ok(canon_parent) = std::fs::canonicalize(parent)
    {
        return canon_parent.join(file_name);
    }
    abs
}

#[allow(clippy::ptr_arg)] // iced::Subscription::run_with requires fn(&D) where D: Hash + 'static
fn watch_project_file(path: &PathBuf) -> impl iced::futures::Stream<Item = Message> + use<> {
    let target = path.clone();
    iced::stream::channel(16, move |mut output: mpsc::Sender<Message>| async move {
        let Some(target_name) = target.file_name().map(std::ffi::OsStr::to_os_string) else {
            return;
        };
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        let (raw_tx, mut raw_rx) = mpsc::unbounded();
        let watcher_result =
            notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                let Ok(event) = res else {
                    return;
                };
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                if event
                    .paths
                    .iter()
                    .any(|p| p.file_name() == Some(target_name.as_os_str()))
                {
                    let _ = raw_tx.unbounded_send(());
                }
            });

        let Ok(mut watcher) = watcher_result else {
            return;
        };
        if watcher.watch(&parent, RecursiveMode::NonRecursive).is_err() {
            return;
        }

        while let Some(()) = raw_rx.next().await {
            if output.send(Message::ExternalProjectChanged).await.is_err() {
                break;
            }
        }
        drop(watcher);
    })
}

impl From<TimelineEvent> for Message {
    fn from(event: TimelineEvent) -> Self {
        Message::Timeline(event)
    }
}

impl App {
    fn boot() -> Self {
        let mut status_error = None;
        let mut last_saved_json = None;

        let (project_path, project) = match parse_project_arg() {
            Ok(Some(raw_path)) => {
                let path = normalize_project_path(raw_path);
                match load_project_json(&path) {
                    Ok(loaded) => {
                        last_saved_json = std::fs::read(&path).ok();
                        (Some(path), loaded)
                    }
                    Err(PersistenceError::Io(err)) if err.kind() == ErrorKind::NotFound => {
                        let demo = ProjectState::demo_preset();
                        match save_project_json_atomic(&demo, &path) {
                            Ok(()) => {
                                last_saved_json = serde_json::to_string_pretty(&demo)
                                    .ok()
                                    .map(String::into_bytes);
                            }
                            Err(save_err) => {
                                status_error = Some(save_err.to_string());
                            }
                        }
                        (Some(path), demo)
                    }
                    Err(err) => {
                        status_error = Some(err.to_string());
                        (Some(path), ProjectState::demo_preset())
                    }
                }
            }
            Ok(None) => (None, ProjectState::demo_preset()),
            Err(err) => {
                status_error = Some(err);
                (None, ProjectState::demo_preset())
            }
        };

        let selected_pattern_id = project
            .patterns
            .first()
            .map(|p| p.id)
            .unwrap_or(PatternId(1));

        let mut soundfont_options = vec![BUILTIN_SYNTH_NAME.to_string()];
        for path in discover_soundfonts(PathBuf::from(SOUNDFONTS_DIR).as_path()) {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                soundfont_options.push(name.to_string());
            }
        }

        let (audio_engine, audio_init_error) = match AudioEngine::start(&project) {
            Ok(engine) => (Some(engine), None),
            Err(err) => (None, Some(err.to_string())),
        };

        Self {
            project,
            project_path,
            last_saved_json,
            audio_engine,
            audio_init_error,
            soundfont_options,
            selected_pattern_id,
            selected_clip_id: None,
            dragging_library_pattern: None,
            library_filter: None,
            library_width: DEFAULT_LIBRARY_WIDTH,
            chat_width: DEFAULT_CHAT_WIDTH,
            resizing_pane: None,
            visualizer_enabled: true,
            ai_chat_open: true,
            ai_input: String::new(),
            ai_messages: vec![ChatMessage::assistant(
                "Describe a loop (e.g. 'dense trap drums', 'acid bassline', 'warm pad') to generate a mock pattern into your library. Click any empty timeline cell to place it.",
            )],
            export_open: false,
            export_format: ExportFormat::Wav,
            export_status: None,
            export_is_error: false,
            last_tick: None,
            status_error,
        }
    }

    fn persist_project(&mut self) {
        let Some(path) = self.project_path.clone() else {
            return;
        };
        let bytes = serde_json::to_string_pretty(&self.project)
            .ok()
            .map(String::into_bytes);
        match save_project_json_atomic(&self.project, &path) {
            Ok(()) => {
                self.last_saved_json = bytes;
            }
            Err(err) => {
                self.status_error = Some(err.to_string());
            }
        }
    }

    fn reload_external_project(&mut self) {
        let Some(path) = self.project_path.clone() else {
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(data) => data,
            Err(err) => {
                self.status_error = Some(format!("project reload error: {err}"));
                return;
            }
        };

        // Ignore filesystem notifications caused by our own atomic save.
        if self.last_saved_json.as_deref() == Some(bytes.as_slice()) {
            return;
        }

        let loaded: ProjectState = match serde_json::from_slice(&bytes) {
            Ok(project) => project,
            Err(err) => {
                self.status_error = Some(format!("project JSON error: {err}"));
                return;
            }
        };

        let (live_playing, live_beat) = match &self.audio_engine {
            Some(engine) => {
                let clock = engine.clock();
                (clock.is_playing(), clock.playhead_beats())
            }
            None => (self.project.is_playing, self.project.playhead_beats),
        };

        self.project = loaded;
        self.project.is_playing = live_playing;
        self.project.playhead_beats = live_beat.clamp(0.0, self.project.total_beats());
        self.last_saved_json = Some(bytes);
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
            .dragging_library_pattern
            .is_some_and(|id| self.project.pattern(id).is_none())
        {
            self.dragging_library_pattern = None;
        }

        self.sync_audio();
    }

    fn sync_audio(&mut self) {
        if let Some(engine) = &mut self.audio_engine {
            engine.sync_project(&self.project);
            engine.collect_garbage();
        }
    }

    fn selected_soundfont_path(&self) -> Option<PathBuf> {
        if self.project.soundfont_name == BUILTIN_SYNTH_NAME {
            None
        } else {
            Some(PathBuf::from(SOUNDFONTS_DIR).join(&self.project.soundfont_name))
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
        if self.project.is_playing {
            subs.push(iced::time::every(Duration::from_millis(16)).map(Message::Tick));
        }
        if let Some(path) = &self.project_path {
            subs.push(Subscription::run_with(path.clone(), watch_project_file));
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
        match self.project.apply(command) {
            Ok(outcome) => {
                self.status_error = None;
                if should_persist {
                    self.persist_project();
                }
                Some(outcome)
            }
            Err(err) => {
                self.status_error = Some(err.to_string());
                None
            }
        }
    }

    fn submit_ai_prompt(&mut self, prompt: &str) {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return;
        }
        self.ai_messages.push(ChatMessage::user(trimmed));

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
            let bar_label = if bars == 1 {
                "1 bar".to_string()
            } else {
                format!("{bars} bars")
            };
            self.ai_messages.push(ChatMessage::assistant(format!(
                "Generated \"{summary_name}\" ({}, {bar_label}) and selected it in the library. Click any empty timeline cell to place it.",
                category.label(),
            )));
        } else {
            self.ai_messages.push(ChatMessage::assistant(
                "Could not generate pattern. Check the status message in the inspector.",
            ));
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TogglePlay => {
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
                    self.sync_audio();
                }
            }
            Message::SelectSoundFont(name) => {
                if name == BUILTIN_SYNTH_NAME {
                    if self.run_command(Command::SelectSoundFont(name)).is_some()
                        && let Some(engine) = &mut self.audio_engine
                    {
                        engine.use_fallback_synth();
                        engine.collect_garbage();
                    }
                } else {
                    let path = PathBuf::from(SOUNDFONTS_DIR).join(&name);
                    if let Some(engine) = &mut self.audio_engine {
                        match engine.load_soundfont_file(&path) {
                            Ok(()) => {
                                engine.collect_garbage();
                                self.run_command(Command::SelectSoundFont(name));
                            }
                            Err(err) => {
                                self.status_error = Some(err.to_string());
                            }
                        }
                    } else {
                        self.run_command(Command::SelectSoundFont(name));
                    }
                }
            }
            Message::ToggleVisualizer => {
                self.visualizer_enabled = !self.visualizer_enabled;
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
                let filename = format!(
                    "beat-maker_{}bpm.{}",
                    self.project.bpm,
                    self.export_format.extension()
                );
                let out_path = PathBuf::from(EXPORTS_DIR).join(&filename);
                match self.export_format {
                    ExportFormat::Wav => {
                        let sample_rate = self
                            .audio_engine
                            .as_ref()
                            .map(AudioEngine::sample_rate)
                            .unwrap_or(DEFAULT_EXPORT_SAMPLE_RATE);
                        let sf_path = self.selected_soundfont_path();
                        match export_wav(&self.project, &out_path, sample_rate, sf_path.as_deref())
                        {
                            Ok(report) => {
                                self.export_is_error = false;
                                self.export_status = Some(format!(
                                    "Saved {} ({:.1}s)",
                                    report.path.display(),
                                    report.duration_seconds
                                ));
                            }
                            Err(err) => {
                                self.export_is_error = true;
                                self.export_status = Some(format!("Export failed: {err}"));
                            }
                        }
                    }
                    ExportFormat::Json => match export_project_json(&self.project, &out_path) {
                        Ok(()) => {
                            self.export_is_error = false;
                            self.export_status = Some(format!("Saved {}", out_path.display()));
                        }
                        Err(err) => {
                            self.export_is_error = true;
                            self.export_status = Some(format!("Export failed: {err}"));
                        }
                    },
                    ExportFormat::Midi => {
                        self.export_is_error = false;
                        self.export_status = Some("MIDI export coming in next phase".to_string());
                    }
                }
            }
            Message::AiInputChanged(value) => {
                self.ai_input = value;
            }
            Message::SendAiChat => {
                let prompt = self.ai_input.clone();
                self.submit_ai_prompt(&prompt);
            }
            Message::SendQuickPrompt(prompt) => {
                self.submit_ai_prompt(prompt);
            }
            Message::SetLibraryFilter(filter) => {
                self.library_filter = filter;
            }
            Message::StartLibraryDrag(pattern_id) => {
                self.selected_pattern_id = pattern_id;
                self.dragging_library_pattern = Some(pattern_id);
            }
            Message::CancelLibraryDrag => {
                self.dragging_library_pattern = None;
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
                if self
                    .run_command(Command::SetTrackVolume { track_id, volume })
                    .is_some()
                {
                    self.sync_audio();
                }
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
                }
            },
            Message::ExternalProjectChanged => {
                self.reload_external_project();
            }
            Message::Tick(now) => {
                if let Some(engine) = &mut self.audio_engine {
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
                .style(|_| theme::h_divider()),
        ];

        if self.export_open {
            layout = layout.push(self.view_export_strip()).push(
                container(Space::new())
                    .width(Length::Fill)
                    .height(1)
                    .style(|_| theme::h_divider()),
            );
        }

        let layout = layout.push(body).push(
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::h_divider()),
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

        let brand = row![
            text("BEAT-MAKER")
                .size(14)
                .font(Font::MONOSPACE)
                .color(theme::TEXT),
            container(
                text("UI MOCK")
                    .size(9)
                    .font(Font::MONOSPACE)
                    .color(theme::ACCENT_SOLO)
            )
            .padding([2, 6])
            .style(|_| theme::pill_badge(
                theme::with_alpha(theme::ACCENT_SOLO, 0.5),
                theme::with_alpha(theme::ACCENT_SOLO, 0.12),
                theme::ACCENT_SOLO
            )),
        ]
        .spacing(8)
        .align_y(alignment::Vertical::Center);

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
            text("SF2")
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
                .style(|_| theme::v_divider()),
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
                .style(|_| theme::v_divider()),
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

        let export_now_btn = button(text("[ EXPORT NOW ]").size(10).font(Font::MONOSPACE))
            .padding([4, 10])
            .style(theme::transport_button(true, theme::ACCENT_PLAY))
            .on_press(Message::RunExport);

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
        let header = row![
            text("AI CHAT")
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_MUTED),
            container(
                text("MOCK")
                    .size(9)
                    .font(Font::MONOSPACE)
                    .color(theme::ACCENT_AI),
            )
            .padding([2, 6])
            .style(|_| theme::pill_badge(
                theme::with_alpha(theme::ACCENT_AI, 0.5),
                theme::with_alpha(theme::ACCENT_AI, 0.12),
                theme::ACCENT_AI,
            )),
            Space::new().width(Length::Fill),
            text(format!("{}", self.ai_messages.len()))
                .size(10)
                .font(Font::MONOSPACE)
                .color(theme::TEXT_DIM),
        ]
        .spacing(8)
        .padding([10, 12])
        .align_y(alignment::Vertical::Center);

        let mut history = column![].spacing(8).padding([10, 12]).width(Length::Fill);
        for msg in &self.ai_messages {
            let is_user = msg.role == ChatRole::User;
            let (role_label, role_color) = if is_user {
                ("YOU", theme::ACCENT_AI)
            } else {
                ("ASSISTANT", theme::TEXT_MUTED)
            };

            let bubble = container(
                column![
                    text(role_label)
                        .size(9)
                        .font(Font::MONOSPACE)
                        .color(role_color),
                    text(msg.text.clone()).size(11).color(theme::TEXT),
                ]
                .spacing(4)
                .width(Length::Fill),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .style(move |_| theme::chat_bubble(is_user));

            history = history.push(bubble);
        }

        let mut chips = row![].spacing(4).align_y(alignment::Vertical::Center);
        for prompt in QUICK_PROMPTS {
            chips = chips.push(
                button(text(prompt).size(9).font(Font::MONOSPACE))
                    .padding([4, 7])
                    .style(theme::filter_chip(false, theme::ACCENT_AI))
                    .on_press(Message::SendQuickPrompt(prompt)),
            );
        }

        let input = text_input("Describe a loop...", &self.ai_input)
            .on_input(Message::AiInputChanged)
            .on_submit(Message::SendAiChat)
            .size(11)
            .padding([7, 9])
            .style(theme::dark_text_input)
            .width(Length::Fill);

        let send_btn = button(text("SEND").size(10).font(Font::MONOSPACE))
            .padding([7, 11])
            .style(theme::transport_button(true, theme::ACCENT_AI))
            .on_press(Message::SendAiChat);

        let composer = column![
            chips,
            row![input, send_btn]
                .spacing(6)
                .align_y(alignment::Vertical::Center),
        ]
        .spacing(8)
        .padding([10, 12]);

        let content = column![
            header,
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::h_divider()),
            scrollable(history)
                .height(Length::Fill)
                .width(Length::Fill)
                .style(theme::dark_scrollable),
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::h_divider()),
            container(composer)
                .width(Length::Fill)
                .style(|_| theme::flat_bg(theme::BG_SURFACE_ALT)),
        ]
        .height(Length::Fill);

        container(content)
            .width(self.chat_width)
            .height(Length::Fill)
            .style(|_| theme::flat_bg(theme::BG_PANEL))
            .into()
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

        let mut cards = column![].spacing(6).padding([6, 10]);
        for pattern in self.project.patterns.iter().filter(|p| {
            self.library_filter
                .map(|cat| p.category == cat)
                .unwrap_or(true)
        }) {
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

            let card = container(card_body)
                .width(Length::Fill)
                .style(move |_| theme::loop_card_container(selected, dragging, accent));

            cards = cards.push(
                mouse_area(card)
                    .on_press(Message::StartLibraryDrag(pattern.id))
                    .interaction(if dragging {
                        mouse::Interaction::Grabbing
                    } else {
                        mouse::Interaction::Grab
                    }),
            );
        }

        let content = column![
            header,
            container(filters).padding([0, 10]),
            Space::new().height(8),
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::h_divider()),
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

        // Track header column aligned row-for-row with the timeline canvas.
        // Keep child containers transparent so alpha is applied once on `header_col`.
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
                    .style(|_| theme::h_divider()),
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
                .style(|_| theme::v_divider()),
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
                bpm: self.project.bpm as f32,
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
            header = header.push(
                container(
                    text(format!("SYNC: {file_label}"))
                        .size(9)
                        .font(Font::MONOSPACE)
                        .color(theme::ACCENT_LOOP),
                )
                .padding([2, 6])
                .style(|_| {
                    theme::pill_badge(
                        theme::with_alpha(theme::ACCENT_LOOP, 0.5),
                        theme::with_alpha(theme::ACCENT_LOOP, 0.12),
                        theme::ACCENT_LOOP,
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
