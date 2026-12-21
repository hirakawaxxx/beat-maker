use iced::border;
use iced::widget::{button, container, pick_list, scrollable, slider, text_input};
use iced::{Background, Border, Color, Theme};

pub const BG_DEEP: Color = rgb(0x11, 0x12, 0x14);
pub const BG_PANEL: Color = rgb(0x17, 0x19, 0x1D);
pub const BG_SURFACE: Color = rgb(0x1E, 0x21, 0x27);
pub const BG_SURFACE_ALT: Color = rgb(0x1B, 0x1E, 0x24);
pub const BG_HOVER: Color = rgb(0x26, 0x2B, 0x34);
pub const BG_ACTIVE: Color = rgb(0x2D, 0x33, 0x3F);

pub const BORDER: Color = rgb(0x2A, 0x2E, 0x37);
pub const BORDER_STRONG: Color = rgb(0x3D, 0x44, 0x52);

pub const TEXT: Color = rgb(0xE8, 0xEC, 0xF2);
pub const TEXT_MUTED: Color = rgb(0x7E, 0x86, 0x96);
pub const TEXT_DIM: Color = rgb(0x52, 0x5A, 0x69);

pub const PLAYHEAD: Color = rgb(0xF0, 0x54, 0x54);
pub const ACCENT_PLAY: Color = rgb(0x3D, 0xB8, 0x83);
pub const ACCENT_LOOP: Color = rgb(0x3A, 0xB7, 0xBF);
pub const ACCENT_MUTE: Color = rgb(0xD9, 0x77, 0x42);
pub const ACCENT_SOLO: Color = rgb(0xE0, 0xB8, 0x3E);
pub const ACCENT_AI: Color = rgb(0x8E, 0x7C, 0xC3);
pub const CLIP_SELECTED: Color = rgb(0xEC, 0xEF, 0xF4);
pub const DANGER: Color = rgb(0xE0, 0x5A, 0x5A);

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

pub fn from_rgb_array(c: [u8; 3]) -> Color {
    rgb(c[0], c[1], c[2])
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

pub fn app_theme() -> Theme {
    Theme::custom(
        "BeatMakerDark".to_string(),
        iced::theme::Palette {
            background: BG_DEEP,
            text: TEXT,
            primary: ACCENT_LOOP,
            success: ACCENT_PLAY,
            warning: ACCENT_SOLO,
            danger: DANGER,
        },
    )
}

pub fn flat_bg(bg: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        text_color: Some(TEXT),
        ..Default::default()
    }
}

pub fn pill_badge(border_color: Color, bg: Color, text_color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: border::radius(2),
        },
        text_color: Some(text_color),
        ..Default::default()
    }
}

pub fn h_divider() -> container::Style {
    container::Style {
        background: Some(Background::Color(BORDER)),
        ..Default::default()
    }
}

pub fn chat_bubble(is_user: bool) -> container::Style {
    let (bg, border_color) = if is_user {
        (with_alpha(ACCENT_AI, 0.14), with_alpha(ACCENT_AI, 0.48))
    } else {
        (BG_SURFACE, BORDER)
    };
    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: border::radius(2),
        },
        text_color: Some(TEXT),
        ..Default::default()
    }
}

pub fn ai_badge_style() -> container::Style {
    pill_badge(
        with_alpha(ACCENT_AI, 0.9),
        with_alpha(ACCENT_AI, 0.28),
        rgb(0xE2, 0xDA, 0xFF),
    )
}

pub fn v_divider() -> container::Style {
    container::Style {
        background: Some(Background::Color(BORDER)),
        ..Default::default()
    }
}

pub fn transport_button(
    active: bool,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border_color, text_color) = if active {
            let bg = match status {
                button::Status::Hovered => with_alpha(accent, 0.30),
                button::Status::Pressed => with_alpha(accent, 0.38),
                _ => with_alpha(accent, 0.20),
            };
            (bg, accent, TEXT)
        } else {
            let bg = match status {
                button::Status::Hovered => BG_HOVER,
                button::Status::Pressed => BG_ACTIVE,
                _ => BG_SURFACE,
            };
            let bc = match status {
                button::Status::Hovered => BORDER_STRONG,
                _ => BORDER,
            };
            (bg, bc, TEXT)
        };

        button::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border_color,
                width: 1.0,
                radius: border::radius(2),
            },
            text_color,
            ..Default::default()
        }
    }
}

pub fn filter_chip(
    active: bool,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (bg, border_color, text_color) = if active {
            (with_alpha(accent, 0.22), accent, TEXT)
        } else {
            let bg = match status {
                button::Status::Hovered => BG_HOVER,
                button::Status::Pressed => BG_ACTIVE,
                _ => BG_SURFACE_ALT,
            };
            (bg, BORDER, TEXT_MUTED)
        };

        button::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border_color,
                width: 1.0,
                radius: border::radius(2),
            },
            text_color,
            ..Default::default()
        }
    }
}

pub fn loop_card_container(selected: bool, dragging: bool, accent: Color) -> container::Style {
    let (bg, border_color, border_width) = if dragging {
        (with_alpha(accent, 0.18), CLIP_SELECTED, 1.5)
    } else if selected {
        (BG_ACTIVE, accent, 1.0)
    } else {
        (BG_SURFACE, BORDER, 1.0)
    };

    container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: border_width,
            radius: border::radius(2),
        },
        text_color: Some(TEXT),
        ..Default::default()
    }
}

pub fn step_pad_button(
    active: bool,
    is_beat_start: bool,
    is_playhead_step: bool,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let base_inactive = if is_beat_start {
            rgb(0x23, 0x27, 0x30)
        } else {
            BG_SURFACE
        };

        let bg = if active {
            match status {
                button::Status::Hovered => with_alpha(accent, 0.92),
                button::Status::Pressed => with_alpha(accent, 0.72),
                _ => with_alpha(accent, 0.80),
            }
        } else {
            match status {
                button::Status::Hovered => BG_HOVER,
                button::Status::Pressed => BG_ACTIVE,
                _ => base_inactive,
            }
        };

        let border_color = if is_playhead_step {
            PLAYHEAD
        } else if active {
            accent
        } else if is_beat_start {
            BORDER_STRONG
        } else {
            BORDER
        };

        button::Style {
            background: Some(Background::Color(bg)),
            border: Border {
                color: border_color,
                width: if is_playhead_step { 1.5 } else { 1.0 },
                radius: border::radius(2),
            },
            text_color: if active { BG_DEEP } else { TEXT_DIM },
            ..Default::default()
        }
    }
}

pub fn dark_pick_list(_theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let border_color = match status {
        pick_list::Status::Hovered | pick_list::Status::Opened { .. } => BORDER_STRONG,
        pick_list::Status::Active => BORDER,
    };
    pick_list::Style {
        text_color: TEXT,
        placeholder_color: TEXT_MUTED,
        handle_color: TEXT_MUTED,
        background: Background::Color(BG_SURFACE),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: border::radius(2),
        },
    }
}

pub fn dark_pick_list_menu(_theme: &Theme) -> iced::widget::overlay::menu::Style {
    iced::widget::overlay::menu::Style {
        background: Background::Color(BG_PANEL),
        border: Border {
            color: BORDER_STRONG,
            width: 1.0,
            radius: border::radius(2),
        },
        text_color: TEXT,
        selected_text_color: TEXT,
        selected_background: Background::Color(BG_ACTIVE),
        shadow: Default::default(),
    }
}

pub fn dark_text_input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT_AI,
        text_input::Status::Hovered => BORDER_STRONG,
        _ => BORDER,
    };
    text_input::Style {
        background: Background::Color(BG_DEEP),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: border::radius(2),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_DIM,
        value: TEXT,
        selection: with_alpha(ACCENT_AI, 0.35),
    }
}

pub fn track_slider(accent: Color) -> impl Fn(&Theme, slider::Status) -> slider::Style {
    move |_theme, status| {
        let handle_color = match status {
            slider::Status::Hovered | slider::Status::Dragged => TEXT,
            slider::Status::Active => accent,
        };
        slider::Style {
            rail: slider::Rail {
                backgrounds: (Background::Color(accent), Background::Color(BORDER_STRONG)),
                width: 3.0,
                border: Border {
                    radius: border::radius(1),
                    ..Default::default()
                },
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Rectangle {
                    width: 6,
                    border_radius: border::radius(1),
                },
                background: Background::Color(handle_color),
                border_width: 0.0,
                border_color: Color::TRANSPARENT,
            },
        }
    }
}

pub fn dark_scrollable(_theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let rail_color = match status {
        scrollable::Status::Hovered { .. } | scrollable::Status::Dragged { .. } => {
            with_alpha(BORDER_STRONG, 0.9)
        }
        scrollable::Status::Active { .. } => with_alpha(BORDER, 0.7),
    };
    let rail = scrollable::Rail {
        background: Some(Background::Color(Color::TRANSPARENT)),
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(rail_color),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: border::radius(2),
            },
        },
    };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
        auto_scroll: scrollable::AutoScroll {
            background: Background::Color(BG_PANEL),
            border: Border::default(),
            shadow: Default::default(),
            icon: TEXT_MUTED,
        },
    }
}
