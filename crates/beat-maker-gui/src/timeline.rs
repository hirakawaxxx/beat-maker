use beat_maker_core::{BEATS_PER_BAR, ClipId, PatternId, PlacedClip, ProjectState, TrackId};
use iced::alignment;
use iced::mouse;
use iced::widget::canvas::{Action, Cache, Event, Frame, Geometry, Path, Program, Stroke, Text};
use iced::{Color, Font, Point, Rectangle, Renderer, Size, Theme};

use crate::theme;

pub const RULER_HEIGHT: f32 = 30.0;
pub const TRACK_HEIGHT: f32 = 88.0;
pub const BAR_WIDTH: f32 = 58.0;

#[derive(Debug, Clone)]
pub enum TimelineEvent {
    SeekBeat(f32),
    SelectClip(ClipId),
    PlaceClip {
        track_id: TrackId,
        pattern_id: PatternId,
        start_bar: u32,
    },
    DropLibraryPattern {
        pattern_id: PatternId,
        track_id: TrackId,
        start_bar: u32,
    },
    MoveClip {
        clip_id: ClipId,
        target_track_id: TrackId,
        target_start_bar: u32,
    },
    RemoveClip(ClipId),
    CancelLibraryDrag,
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    clip_id: ClipId,
    pattern_id: PatternId,
    origin_track_id: TrackId,
    origin_start_bar: u32,
    length_bars: u32,
    grab_offset_bars: u32,
    target_track_id: TrackId,
    target_start_bar: u32,
}

#[derive(Debug, Default, Clone, Copy)]
enum InteractionMode {
    #[default]
    Idle,
    DraggingClip(DragState),
    ScrubbingPlayhead,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TimelineState {
    track_index: Option<usize>,
    bar: Option<u32>,
    in_ruler: bool,
    mode: InteractionMode,
}

pub struct TimelineCanvas<'a> {
    pub project: &'a ProjectState,
    pub selected_pattern_id: PatternId,
    pub selected_clip_id: Option<ClipId>,
    pub dragging_library_pattern: Option<PatternId>,
    pub transparent_bg: bool,
    pub cache: &'a Cache,
}

impl<'a> TimelineCanvas<'a> {
    pub fn canvas_width(&self) -> f32 {
        self.project.total_bars as f32 * BAR_WIDTH
    }

    pub fn canvas_height(&self) -> f32 {
        RULER_HEIGHT + self.project.tracks.len() as f32 * TRACK_HEIGHT
    }

    fn hit_bar(&self, x: f32) -> Option<u32> {
        if x < 0.0 || self.project.total_bars == 0 {
            return None;
        }
        let bar = (x / BAR_WIDTH).floor() as u32;
        if bar < self.project.total_bars {
            Some(bar)
        } else {
            None
        }
    }

    fn hit_track_index(&self, y: f32) -> Option<usize> {
        if y < RULER_HEIGHT {
            return None;
        }
        let idx = ((y - RULER_HEIGHT) / TRACK_HEIGHT).floor() as usize;
        if idx < self.project.tracks.len() {
            Some(idx)
        } else {
            None
        }
    }

    fn find_clip_at(&self, track_id: TrackId, bar: u32) -> Option<&PlacedClip> {
        self.project.clips.iter().rev().find(|c| {
            c.track_id == track_id
                && bar >= c.start_bar
                && bar < c.start_bar.saturating_add(c.length_bars)
        })
    }

    fn continuous_beat_at_x(&self, local_x: f32) -> f32 {
        let beats = (local_x / BAR_WIDTH) * BEATS_PER_BAR as f32;
        beats.clamp(0.0, self.project.total_beats())
    }

    fn is_category_compatible(&self, track_id: TrackId, pattern_id: PatternId) -> bool {
        match (
            self.project.track(track_id),
            self.project.pattern(pattern_id),
        ) {
            (Some(track), Some(pattern)) => track.category == pattern.category,
            _ => false,
        }
    }

    fn hovering_clip(&self, state: &TimelineState) -> bool {
        if state.in_ruler {
            return false;
        }
        if let (Some(ti), Some(bar)) = (state.track_index, state.bar)
            && let Some(track) = self.project.tracks.get(ti)
        {
            return self.find_clip_at(track.id, bar).is_some();
        }
        false
    }

    fn draw_disallowed_ghost(
        &self,
        frame: &mut Frame,
        track_idx: usize,
        start_bar: u32,
        length_bars: u32,
    ) {
        let pad_x = 1.5;
        let pad_y = 5.0;
        let x = start_bar as f32 * BAR_WIDTH + pad_x;
        let y = RULER_HEIGHT + track_idx as f32 * TRACK_HEIGHT + pad_y;
        let w = (length_bars as f32 * BAR_WIDTH - pad_x * 2.0).max(4.0);
        let h = TRACK_HEIGHT - pad_y * 2.0;

        let ghost = Path::rounded_rectangle(Point::new(x, y), Size::new(w, h), 2.0.into());
        frame.fill(&ghost, theme::with_alpha(theme::PLAYHEAD, 0.16));
        frame.stroke(
            &ghost,
            Stroke::default()
                .with_color(theme::PLAYHEAD)
                .with_width(1.75),
        );

        let label = if w >= 112.0 {
            "× COLOR MISMATCH"
        } else if w >= 72.0 {
            "× MISMATCH"
        } else {
            "×"
        };
        let font_size = if w >= 72.0 { 9.5 } else { 15.0 };

        frame.fill_text(Text {
            content: label.to_string(),
            position: Point::new(x + w * 0.5, y + h * 0.5),
            color: theme::PLAYHEAD,
            size: font_size.into(),
            font: Font::MONOSPACE,
            align_x: alignment::Horizontal::Center.into(),
            align_y: alignment::Vertical::Center,
            ..Text::default()
        });
    }

    fn draw_clip_ghost(
        &self,
        frame: &mut Frame,
        track_idx: usize,
        start_bar: u32,
        length_bars: u32,
        pattern_name: &str,
        accent: Color,
    ) {
        let pad_x = 1.5;
        let pad_y = 5.0;
        let x = start_bar as f32 * BAR_WIDTH + pad_x;
        let y = RULER_HEIGHT + track_idx as f32 * TRACK_HEIGHT + pad_y;
        let w = (length_bars as f32 * BAR_WIDTH - pad_x * 2.0).max(4.0);
        let h = TRACK_HEIGHT - pad_y * 2.0;

        let ghost = Path::rounded_rectangle(Point::new(x, y), Size::new(w, h), 2.0.into());
        frame.fill(&ghost, theme::with_alpha(accent, 0.28));
        frame.fill_rectangle(
            Point::new(x, y + 1.0),
            Size::new(3.0, (h - 2.0).max(1.0)),
            accent,
        );
        frame.fill_rectangle(
            Point::new(x + 3.0, y + 1.0),
            Size::new((w - 4.0).max(0.0), 19.0),
            theme::with_alpha(accent, 0.30),
        );

        let max_chars = ((w - 12.0) / 6.2).floor().max(0.0) as usize;
        let label = truncate_label(pattern_name, max_chars);
        if !label.is_empty() {
            frame.fill_text(Text {
                content: label,
                position: Point::new(x + 7.0, y + 10.5),
                color: theme::TEXT,
                size: 10.5.into(),
                font: Font::MONOSPACE,
                align_x: alignment::Horizontal::Left.into(),
                align_y: alignment::Vertical::Center,
                ..Text::default()
            });
        }

        frame.stroke(
            &ghost,
            Stroke::default()
                .with_color(theme::CLIP_SELECTED)
                .with_width(1.75),
        );
    }
}

impl<Message> Program<Message> for TimelineCanvas<'_>
where
    Message: From<TimelineEvent>,
{
    type State = TimelineState;

    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Message>> {
        // Always complete a drag or scrub on left button release, even if the cursor left the canvas.
        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
        ) {
            match std::mem::take(&mut state.mode) {
                InteractionMode::DraggingClip(drag) => {
                    if self.project.clip(drag.clip_id).is_some()
                        && (drag.target_track_id != drag.origin_track_id
                            || drag.target_start_bar != drag.origin_start_bar)
                        && self.is_category_compatible(drag.target_track_id, drag.pattern_id)
                    {
                        return Some(
                            Action::publish(Message::from(TimelineEvent::MoveClip {
                                clip_id: drag.clip_id,
                                target_track_id: drag.target_track_id,
                                target_start_bar: drag.target_start_bar,
                            }))
                            .and_capture(),
                        );
                    }
                    return Some(Action::request_redraw().and_capture());
                }
                InteractionMode::ScrubbingPlayhead => {
                    return Some(Action::request_redraw().and_capture());
                }
                InteractionMode::Idle => {
                    if let Some(pattern_id) = self.dragging_library_pattern
                        && let Some(pos) = cursor.position_in(bounds)
                        && let (Some(ti), Some(bar)) =
                            (self.hit_track_index(pos.y), self.hit_bar(pos.x))
                        && let Some(track) = self.project.tracks.get(ti)
                        && let Some(pattern) = self.project.pattern(pattern_id)
                    {
                        if track.category != pattern.category {
                            return Some(
                                Action::publish(Message::from(TimelineEvent::CancelLibraryDrag))
                                    .and_capture(),
                            );
                        }
                        let start_bar =
                            bar.min(self.project.total_bars.saturating_sub(pattern.bars));
                        return Some(
                            Action::publish(Message::from(TimelineEvent::DropLibraryPattern {
                                pattern_id,
                                track_id: track.id,
                                start_bar,
                            }))
                            .and_capture(),
                        );
                    }
                }
            }
        }

        // Handle clip dragging even if the pointer leaves the canvas bounds (clamped to bounds).
        if matches!(state.mode, InteractionMode::DraggingClip(_)) {
            match event {
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    let mut changed = false;
                    if let Some(pos) = cursor.position() {
                        let clamped_x =
                            (pos.x - bounds.x).clamp(0.0, (bounds.width - 1.0).max(0.0));
                        let clamped_y = (pos.y - bounds.y)
                            .clamp(RULER_HEIGHT, (bounds.height - 1.0).max(RULER_HEIGHT));
                        let track_index = self.hit_track_index(clamped_y);
                        let bar = self.hit_bar(clamped_x);
                        let in_ruler = false;

                        changed = state.in_ruler != in_ruler
                            || state.bar != bar
                            || state.track_index != track_index;
                        state.in_ruler = in_ruler;
                        state.bar = bar;
                        state.track_index = track_index;

                        if let InteractionMode::DraggingClip(drag) = &mut state.mode {
                            let prev_track = drag.target_track_id;
                            let prev_bar = drag.target_start_bar;

                            if let Some(ti) = track_index
                                && let Some(track) = self.project.tracks.get(ti)
                            {
                                drag.target_track_id = track.id;
                            }
                            if let Some(hover_bar) = bar {
                                let max_start =
                                    self.project.total_bars.saturating_sub(drag.length_bars);
                                drag.target_start_bar = hover_bar
                                    .saturating_sub(drag.grab_offset_bars)
                                    .min(max_start);
                            }

                            if drag.target_track_id != prev_track
                                || drag.target_start_bar != prev_bar
                            {
                                changed = true;
                            }
                        }
                    }
                    return if changed {
                        Some(Action::request_redraw().and_capture())
                    } else {
                        Some(Action::capture())
                    };
                }
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                    state.mode = InteractionMode::Idle;
                    return Some(Action::request_redraw().and_capture());
                }
                _ => return None,
            }
        }

        // Continue scrubbing smoothly even if the pointer leaves the ruler or canvas vertically/horizontally.
        if matches!(state.mode, InteractionMode::ScrubbingPlayhead) {
            match event {
                Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                    if let Some(local) = cursor.position_in(bounds) {
                        state.in_ruler = local.y >= 0.0 && local.y < RULER_HEIGHT;
                        state.bar = self.hit_bar(local.x);
                        state.track_index = self.hit_track_index(local.y);
                    } else {
                        state.in_ruler = false;
                        state.bar = None;
                        state.track_index = None;
                    }
                    if let Some(pos) = cursor.position() {
                        let beat = self.continuous_beat_at_x(pos.x - bounds.x);
                        return Some(
                            Action::publish(Message::from(TimelineEvent::SeekBeat(beat)))
                                .and_capture(),
                        );
                    }
                    return Some(Action::capture());
                }
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                    state.mode = InteractionMode::Idle;
                    return Some(Action::request_redraw().and_capture());
                }
                _ => return None,
            }
        }

        let Some(pos) = cursor.position_in(bounds) else {
            if matches!(state.mode, InteractionMode::Idle)
                && (state.track_index.is_some() || state.bar.is_some() || state.in_ruler)
            {
                state.track_index = None;
                state.bar = None;
                state.in_ruler = false;
                return Some(Action::request_redraw());
            }
            return None;
        };

        let in_ruler = pos.y >= 0.0 && pos.y < RULER_HEIGHT;
        let bar = self.hit_bar(pos.x);
        let track_index = self.hit_track_index(pos.y);

        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let mut changed = state.in_ruler != in_ruler
                    || state.bar != bar
                    || state.track_index != track_index;
                state.in_ruler = in_ruler;
                state.bar = bar;
                state.track_index = track_index;

                if let InteractionMode::DraggingClip(drag) = &mut state.mode {
                    let prev_track = drag.target_track_id;
                    let prev_bar = drag.target_start_bar;

                    if let Some(ti) = track_index
                        && let Some(track) = self.project.tracks.get(ti)
                    {
                        drag.target_track_id = track.id;
                    }
                    if let Some(hover_bar) = bar {
                        let max_start = self.project.total_bars.saturating_sub(drag.length_bars);
                        drag.target_start_bar = hover_bar
                            .saturating_sub(drag.grab_offset_bars)
                            .min(max_start);
                    }

                    if drag.target_track_id != prev_track || drag.target_start_bar != prev_bar {
                        changed = true;
                    }
                    return if changed {
                        Some(Action::request_redraw().and_capture())
                    } else {
                        Some(Action::capture())
                    };
                }

                if changed {
                    Some(Action::request_redraw())
                } else {
                    None
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if in_ruler {
                    state.mode = InteractionMode::ScrubbingPlayhead;
                    let beat = self.continuous_beat_at_x(pos.x);
                    return Some(
                        Action::publish(Message::from(TimelineEvent::SeekBeat(beat))).and_capture(),
                    );
                }
                if let (Some(ti), Some(bar)) = (track_index, bar)
                    && let Some(track) = self.project.tracks.get(ti)
                {
                    if let Some(clip) = self.find_clip_at(track.id, bar) {
                        state.mode = InteractionMode::DraggingClip(DragState {
                            clip_id: clip.id,
                            pattern_id: clip.pattern_id,
                            origin_track_id: clip.track_id,
                            origin_start_bar: clip.start_bar,
                            length_bars: clip.length_bars,
                            grab_offset_bars: bar.saturating_sub(clip.start_bar),
                            target_track_id: clip.track_id,
                            target_start_bar: clip.start_bar,
                        });
                        return Some(
                            Action::publish(Message::from(TimelineEvent::SelectClip(clip.id)))
                                .and_capture(),
                        );
                    }
                    if !self.is_category_compatible(track.id, self.selected_pattern_id) {
                        return None;
                    }
                    return Some(Action::publish(Message::from(TimelineEvent::PlaceClip {
                        track_id: track.id,
                        pattern_id: self.selected_pattern_id,
                        start_bar: bar,
                    })));
                }
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if !matches!(state.mode, InteractionMode::Idle) {
                    state.mode = InteractionMode::Idle;
                    return Some(Action::request_redraw().and_capture());
                }
                if let (Some(ti), Some(bar)) = (track_index, bar)
                    && let Some(track) = self.project.tracks.get(ti)
                    && let Some(clip) = self.find_clip_at(track.id, bar)
                {
                    return Some(Action::publish(Message::from(TimelineEvent::RemoveClip(
                        clip.id,
                    ))));
                }
                None
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let draw_static = |frame: &mut Frame, dragging_clip_id: Option<ClipId>| {
            let width = bounds.width;
            let height = bounds.height;
            let total_bars = self.project.total_bars;
            let grid_width = (total_bars as f32 * BAR_WIDTH).min(width);

            // Background (skip when the 3D shader backdrop renders underneath)
            if !self.transparent_bg {
                frame.fill_rectangle(Point::ORIGIN, bounds.size(), theme::BG_DEEP);
            }

            // Ruler background
            let ruler_bg = if self.transparent_bg {
                theme::with_alpha(theme::BG_PANEL, 0.72)
            } else {
                theme::BG_PANEL
            };
            frame.fill_rectangle(Point::ORIGIN, Size::new(width, RULER_HEIGHT), ruler_bg);

            // Alternating subtle track lane shading (muted lanes dimmed)
            for (idx, track) in self.project.tracks.iter().enumerate() {
                let y = RULER_HEIGHT + idx as f32 * TRACK_HEIGHT;
                let audible = self.project.is_track_audible(track.id);
                let lane_bg = if self.transparent_bg {
                    if !audible {
                        theme::with_alpha(theme::rgb(0x0A, 0x0B, 0x0D), 0.50)
                    } else if idx % 2 == 1 {
                        theme::with_alpha(theme::rgb(0x13, 0x15, 0x19), 0.38)
                    } else {
                        theme::with_alpha(theme::BG_DEEP, 0.30)
                    }
                } else if !audible {
                    theme::rgb(0x0D, 0x0E, 0x10)
                } else if idx % 2 == 1 {
                    theme::rgb(0x13, 0x15, 0x19)
                } else {
                    theme::BG_DEEP
                };
                frame.fill_rectangle(Point::new(0.0, y), Size::new(width, TRACK_HEIGHT), lane_bg);
            }

            // Subtle 4-bar section highlight tint in ruler
            for bar in 0..total_bars {
                if (bar / 4) % 2 == 0 {
                    let x = bar as f32 * BAR_WIDTH;
                    frame.fill_rectangle(
                        Point::new(x, 0.0),
                        Size::new(BAR_WIDTH, RULER_HEIGHT),
                        theme::with_alpha(theme::TEXT, 0.025),
                    );
                }
            }

            // Vertical bar grid lines & ruler labels
            for bar in 0..=total_bars {
                let x = bar as f32 * BAR_WIDTH;
                let is_phrase = bar % 4 == 0;

                let line_color = if is_phrase {
                    theme::BORDER_STRONG
                } else {
                    theme::with_alpha(theme::BORDER, 0.65)
                };
                let line = Path::line(Point::new(x, 0.0), Point::new(x, height));
                frame.stroke(
                    &line,
                    Stroke::default().with_color(line_color).with_width(1.0),
                );

                if bar < total_bars {
                    // Minor beat ticks inside ruler
                    for beat in 1..BEATS_PER_BAR {
                        let tx = x + (beat as f32 / BEATS_PER_BAR as f32) * BAR_WIDTH;
                        let tick = Path::line(
                            Point::new(tx, RULER_HEIGHT - 6.0),
                            Point::new(tx, RULER_HEIGHT),
                        );
                        frame.stroke(
                            &tick,
                            Stroke::default().with_color(theme::BORDER).with_width(1.0),
                        );
                    }

                    frame.fill_text(Text {
                        content: format!("{}", bar + 1),
                        position: Point::new(x + 6.0, RULER_HEIGHT * 0.5),
                        color: if is_phrase {
                            theme::TEXT
                        } else {
                            theme::TEXT_MUTED
                        },
                        size: 11.0.into(),
                        font: Font::MONOSPACE,
                        align_x: alignment::Horizontal::Left.into(),
                        align_y: alignment::Vertical::Center,
                        ..Text::default()
                    });
                }
            }

            // Horizontal ruler separator & track dividers
            let ruler_sep = Path::line(
                Point::new(0.0, RULER_HEIGHT),
                Point::new(grid_width.max(width), RULER_HEIGHT),
            );
            frame.stroke(
                &ruler_sep,
                Stroke::default()
                    .with_color(theme::BORDER_STRONG)
                    .with_width(1.0),
            );

            for idx in 1..=self.project.tracks.len() {
                let y = RULER_HEIGHT + idx as f32 * TRACK_HEIGHT;
                let sep = Path::line(Point::new(0.0, y), Point::new(width, y));
                frame.stroke(
                    &sep,
                    Stroke::default().with_color(theme::BORDER).with_width(1.0),
                );
            }

            // Placed clips
            for clip in &self.project.clips {
                let Some(track_idx) = self
                    .project
                    .tracks
                    .iter()
                    .position(|t| t.id == clip.track_id)
                else {
                    continue;
                };
                let Some(pattern) = self.project.pattern(clip.pattern_id) else {
                    continue;
                };

                let audible = self.project.is_track_audible(clip.track_id);
                let is_selected = self.selected_clip_id == Some(clip.id);
                let is_dragging = dragging_clip_id == Some(clip.id);
                let accent = theme::from_rgb_array(pattern.color);
                let base_opacity = if audible { 1.0 } else { 0.36 };
                let opacity = if is_dragging {
                    base_opacity * 0.28
                } else {
                    base_opacity
                };

                let pad_x = 1.5;
                let pad_y = 5.0;
                let x = clip.start_bar as f32 * BAR_WIDTH + pad_x;
                let y = RULER_HEIGHT + track_idx as f32 * TRACK_HEIGHT + pad_y;
                let w = (clip.length_bars as f32 * BAR_WIDTH - pad_x * 2.0).max(4.0);
                let h = TRACK_HEIGHT - pad_y * 2.0;

                // Clip body (add dark backing over 3D shader so labels and steps stay legible)
                let rect = Path::rounded_rectangle(Point::new(x, y), Size::new(w, h), 2.0.into());
                if self.transparent_bg {
                    frame.fill(&rect, theme::with_alpha(theme::BG_DEEP, 0.65 * opacity));
                }
                frame.fill(&rect, theme::with_alpha(accent, 0.16 * opacity));

                // Solid left accent bar
                frame.fill_rectangle(
                    Point::new(x, y + 1.0),
                    Size::new(3.0, (h - 2.0).max(1.0)),
                    theme::with_alpha(accent, 0.95 * opacity),
                );

                // Pattern name header strip
                frame.fill_rectangle(
                    Point::new(x + 3.0, y + 1.0),
                    Size::new((w - 4.0).max(0.0), 19.0),
                    theme::with_alpha(accent, 0.22 * opacity),
                );

                let max_chars = ((w - 12.0) / 6.2).floor().max(0.0) as usize;
                let label = truncate_label(&pattern.name, max_chars);
                if !label.is_empty() {
                    frame.fill_text(Text {
                        content: label,
                        position: Point::new(x + 7.0, y + 10.5),
                        color: theme::with_alpha(theme::TEXT, opacity),
                        size: 10.5.into(),
                        font: Font::MONOSPACE,
                        align_x: alignment::Horizontal::Left.into(),
                        align_y: alignment::Vertical::Center,
                        ..Text::default()
                    });
                }

                // Inner miniature step-note visualization across the full clip length
                let inner_x = x + 6.0;
                let inner_y = y + 25.0;
                let inner_w = (w - 11.0).max(2.0);
                let inner_h = (h - 31.0).max(6.0);
                let steps_per_bar = usize::from(pattern.steps_per_bar.max(1));
                let draw_steps = (clip.length_bars.max(1) as usize).saturating_mul(steps_per_bar);
                let pattern_steps = usize::from(pattern.total_steps().max(1));
                let step_slot = inner_w / draw_steps as f32;
                let bar_w = (step_slot - 1.5).max(1.5);

                // Subtle baseline for steps
                let baseline = Path::line(
                    Point::new(inner_x, inner_y + inner_h),
                    Point::new(inner_x + inner_w, inner_y + inner_h),
                );
                frame.stroke(
                    &baseline,
                    Stroke::default()
                        .with_color(theme::with_alpha(accent, 0.22 * opacity))
                        .with_width(1.0),
                );

                for step in 0..draw_steps {
                    let pat_step = step % pattern_steps;
                    if let Ok(step_u8) = u8::try_from(pat_step)
                        && let Some(vel) = pattern.step_velocity(step_u8)
                        && vel > 0
                    {
                        let norm = (vel as f32 / 127.0).clamp(0.25, 1.0);
                        let bh = (inner_h * norm).max(3.0);
                        let bx = inner_x + step as f32 * step_slot;
                        let by = inner_y + (inner_h - bh);
                        frame.fill_rectangle(
                            Point::new(bx, by),
                            Size::new(bar_w, bh),
                            theme::with_alpha(accent, 0.88 * opacity),
                        );
                    }
                }

                // Clip border (bright highlight when selected)
                let (border_color, border_width) = if is_selected && !is_dragging {
                    (theme::CLIP_SELECTED, 1.75)
                } else {
                    (theme::with_alpha(accent, 0.72 * opacity), 1.0)
                };
                frame.stroke(
                    &rect,
                    Stroke::default()
                        .with_color(border_color)
                        .with_width(border_width),
                );
            }
        };

        let dragging_clip_id = match state.mode {
            InteractionMode::DraggingClip(d) => Some(d.clip_id),
            _ => None,
        };
        let static_geo = if dragging_clip_id.is_some() {
            let mut frame = Frame::new(renderer, bounds.size());
            draw_static(&mut frame, dragging_clip_id);
            frame.into_geometry()
        } else {
            self.cache.draw(renderer, bounds.size(), |frame| {
                draw_static(frame, None);
            })
        };

        let mut overlay = Frame::new(renderer, bounds.size());
        let width = bounds.width;
        let height = bounds.height;
        let total_bars = self.project.total_bars;

        // Drag ghost preview
        if let InteractionMode::DraggingClip(drag) = state.mode
            && let Some(track_idx) = self
                .project
                .tracks
                .iter()
                .position(|t| t.id == drag.target_track_id)
            && let Some(track) = self.project.tracks.get(track_idx)
            && let Some(pattern) = self.project.pattern(drag.pattern_id)
        {
            if track.category == pattern.category {
                self.draw_clip_ghost(
                    &mut overlay,
                    track_idx,
                    drag.target_start_bar,
                    drag.length_bars,
                    &pattern.name,
                    theme::from_rgb_array(pattern.color),
                );
            } else {
                self.draw_disallowed_ghost(
                    &mut overlay,
                    track_idx,
                    drag.target_start_bar,
                    drag.length_bars,
                );
            }
        } else if let Some(pattern_id) = self.dragging_library_pattern
            && !state.in_ruler
            && let (Some(ti), Some(bar)) = (state.track_index, state.bar)
            && let Some(track) = self.project.tracks.get(ti)
            && let Some(pattern) = self.project.pattern(pattern_id)
        {
            let start_bar = bar.min(total_bars.saturating_sub(pattern.bars));
            let length_bars = pattern.bars.min(total_bars).max(1);
            if track.category == pattern.category {
                self.draw_clip_ghost(
                    &mut overlay,
                    ti,
                    start_bar,
                    length_bars,
                    &pattern.name,
                    theme::from_rgb_array(pattern.color),
                );
            } else {
                self.draw_disallowed_ghost(&mut overlay, ti, start_bar, length_bars);
            }
        } else if !state.in_ruler
            && !self.hovering_clip(state)
            && let (Some(ti), Some(bar)) = (state.track_index, state.bar)
            && let Some(track) = self.project.tracks.get(ti)
            && let Some(selected) = self.project.pattern(self.selected_pattern_id)
        {
            // Hover placement preview outline on empty cells only
            let span = selected.bars.min(total_bars.saturating_sub(bar)).max(1);
            if track.category == selected.category {
                let accent = theme::from_rgb_array(selected.color);
                let x = bar as f32 * BAR_WIDTH + 1.5;
                let y = RULER_HEIGHT + ti as f32 * TRACK_HEIGHT + 5.0;
                let w = span as f32 * BAR_WIDTH - 3.0;
                let h = TRACK_HEIGHT - 10.0;

                let preview =
                    Path::rounded_rectangle(Point::new(x, y), Size::new(w, h), 2.0.into());
                overlay.fill(&preview, theme::with_alpha(accent, 0.08));
                overlay.stroke(
                    &preview,
                    Stroke::default()
                        .with_color(theme::with_alpha(accent, 0.85))
                        .with_width(1.25),
                );
            } else {
                self.draw_disallowed_ghost(&mut overlay, ti, bar, span);
            }
        }

        // Playhead line + triangular ruler cap
        let playhead_x = (self.project.playhead_beats / BEATS_PER_BAR as f32) * BAR_WIDTH;
        let clamped_x = playhead_x.clamp(0.0, width);

        let playhead_line = Path::line(Point::new(clamped_x, 0.0), Point::new(clamped_x, height));
        overlay.stroke(
            &playhead_line,
            Stroke::default()
                .with_color(theme::PLAYHEAD)
                .with_width(1.75),
        );

        let cap = Path::new(|b| {
            b.move_to(Point::new(clamped_x - 6.0, 0.0));
            b.line_to(Point::new(clamped_x + 6.0, 0.0));
            b.line_to(Point::new(clamped_x, 9.0));
            b.close();
        });
        overlay.fill(&cap, theme::PLAYHEAD);

        // Subtle ruler highlight when hovering ruler
        if state.in_ruler
            && matches!(state.mode, InteractionMode::Idle)
            && let Some(bar) = state.bar
        {
            let x = bar as f32 * BAR_WIDTH;
            overlay.fill_rectangle(
                Point::new(x, 0.0),
                Size::new(BAR_WIDTH, RULER_HEIGHT),
                Color {
                    a: 0.06,
                    ..theme::PLAYHEAD
                },
            );
        }

        vec![static_geo, overlay.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        match state.mode {
            InteractionMode::DraggingClip(drag) => {
                return if self.is_category_compatible(drag.target_track_id, drag.pattern_id) {
                    mouse::Interaction::Grabbing
                } else {
                    mouse::Interaction::NotAllowed
                };
            }
            InteractionMode::ScrubbingPlayhead => {
                return mouse::Interaction::Grabbing;
            }
            InteractionMode::Idle => {}
        }

        if let Some(pattern_id) = self.dragging_library_pattern {
            if let Some(pos) = cursor.position_in(bounds)
                && pos.y >= RULER_HEIGHT
                && let Some(ti) = self.hit_track_index(pos.y)
                && let Some(track) = self.project.tracks.get(ti)
                && !self.is_category_compatible(track.id, pattern_id)
            {
                return mouse::Interaction::NotAllowed;
            }
            return mouse::Interaction::Grabbing;
        }

        if let Some(pos) = cursor.position_in(bounds) {
            if pos.y >= 0.0 && pos.y < RULER_HEIGHT {
                mouse::Interaction::ResizingHorizontally
            } else if let (Some(ti), Some(bar)) = (self.hit_track_index(pos.y), self.hit_bar(pos.x))
                && let Some(track) = self.project.tracks.get(ti)
            {
                if self.find_clip_at(track.id, bar).is_some() {
                    mouse::Interaction::Grab
                } else if self.is_category_compatible(track.id, self.selected_pattern_id) {
                    mouse::Interaction::Crosshair
                } else {
                    mouse::Interaction::NotAllowed
                }
            } else {
                mouse::Interaction::default()
            }
        } else {
            mouse::Interaction::default()
        }
    }
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 2 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_label_handles_bounds_and_utf8() {
        assert_eq!(truncate_label("Kick Loop", 0), "");
        assert_eq!(truncate_label("Kick", 4), "Kick");
        assert_eq!(truncate_label("Kick", 2), "Ki");
        assert_eq!(truncate_label("Kick Loop", 6), "Kick …");
        assert_eq!(truncate_label("ドラムパターン", 4), "ドラム…");
    }

    #[test]
    fn hit_testing_maps_coordinates_to_bars_and_tracks() {
        let project = ProjectState::demo_preset();
        let cache = Cache::default();
        let canvas = TimelineCanvas {
            project: &project,
            selected_pattern_id: PatternId(1),
            selected_clip_id: None,
            dragging_library_pattern: None,
            transparent_bg: false,
            cache: &cache,
        };

        assert_eq!(canvas.hit_bar(-1.0), None);
        assert_eq!(canvas.hit_bar(0.0), Some(0));
        assert_eq!(canvas.hit_bar(BAR_WIDTH * 2.5), Some(2));
        assert_eq!(canvas.hit_bar(BAR_WIDTH * project.total_bars as f32), None);

        assert_eq!(canvas.hit_track_index(0.0), None);
        assert_eq!(canvas.hit_track_index(RULER_HEIGHT - 0.1), None);
        assert_eq!(canvas.hit_track_index(RULER_HEIGHT), Some(0));
        assert_eq!(
            canvas.hit_track_index(RULER_HEIGHT + TRACK_HEIGHT + 1.0),
            Some(1)
        );
        assert_eq!(
            canvas.hit_track_index(RULER_HEIGHT + TRACK_HEIGHT * project.tracks.len() as f32),
            None
        );
    }
}
