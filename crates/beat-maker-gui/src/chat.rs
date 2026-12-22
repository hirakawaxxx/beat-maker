use iced::alignment;
use iced::widget::{
    Space, button, column, container, pick_list, row, scrollable, text, text_input,
};
use iced::{Element, Font, Length};

use crate::settings::{self, KeySource};
use crate::theme;

pub const MAX_CHAT_MESSAGES: usize = 100;
pub const QUICK_PROMPTS: [&str; 3] = ["Lo-Fi Drums", "Acid Bass", "Chill Pad"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    User,
    Assistant,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub text: String,
    pub actions: Vec<String>,
    pub status: Option<String>,
}

impl ChatMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            text: text.into(),
            actions: Vec::new(),
            status: None,
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            text: text.into(),
            actions: Vec::new(),
            status: None,
        }
    }

    pub fn assistant_streaming(status: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            text: String::new(),
            actions: Vec::new(),
            status: Some(status.into()),
        }
    }
}

/// Appends a chat message while capping history at `MAX_CHAT_MESSAGES` and
/// adjusting `streaming_idx` if an older message is dropped.
pub fn push_message(
    messages: &mut Vec<ChatMessage>,
    streaming_idx: &mut Option<usize>,
    msg: ChatMessage,
) {
    messages.push(msg);
    if messages.len() > MAX_CHAT_MESSAGES {
        let excess = messages.len() - MAX_CHAT_MESSAGES;
        messages.drain(0..excess);
        *streaming_idx = streaming_idx.and_then(|idx| idx.checked_sub(excess));
    }
}

pub struct ChatPanelProps<'a> {
    pub width: f32,
    pub messages: &'a [ChatMessage],
    pub input: &'a str,
    pub ai_busy: bool,
    pub key_source: Option<KeySource>,
    pub settings_open: bool,
    pub key_input: &'a str,
    pub model_input: &'a str,
    pub settings_status: Option<&'a str>,
    pub settings_is_error: bool,
    pub available_models: &'a [String],
    pub fetching_models: bool,
}

pub struct ChatCallbacks<Message> {
    pub on_input: fn(String) -> Message,
    pub on_send: Message,
    pub on_quick_prompt: fn(&'static str) -> Message,
    pub on_toggle_settings: Message,
    pub on_key_input: fn(String) -> Message,
    pub on_model_input: fn(String) -> Message,
    pub on_select_model: fn(String) -> Message,
    pub on_refresh_models: Message,
    pub on_save_settings: Message,
    pub on_clear_settings: Message,
}

pub fn view_panel<'a, Message: Clone + 'a>(
    props: ChatPanelProps<'a>,
    cb: ChatCallbacks<Message>,
) -> Element<'a, Message> {
    let is_gemini = props.key_source.is_some();
    let (mode_label, mode_color) = if is_gemini {
        ("GEMINI", theme::ACCENT_PLAY)
    } else {
        ("MOCK", theme::TEXT_MUTED)
    };

    let key_btn = button(text("[ KEY ]").size(9).font(Font::MONOSPACE))
        .padding([3, 6])
        .style(theme::filter_chip(
            props.settings_open,
            if is_gemini {
                theme::ACCENT_PLAY
            } else {
                theme::ACCENT_AI
            },
        ))
        .on_press(cb.on_toggle_settings);

    let header = row![
        text("AI CHAT")
            .size(10)
            .font(Font::MONOSPACE)
            .color(theme::TEXT_MUTED),
        container(
            text(mode_label)
                .size(9)
                .font(Font::MONOSPACE)
                .color(mode_color)
        )
        .padding([2, 6])
        .style(move |_| theme::pill_badge(
            theme::with_alpha(mode_color, 0.5),
            theme::with_alpha(mode_color, 0.12),
            mode_color,
        )),
        Space::new().width(Length::Fill),
        key_btn,
        text(format!("{}", props.messages.len()))
            .size(10)
            .font(Font::MONOSPACE)
            .color(theme::TEXT_DIM),
    ]
    .spacing(6)
    .padding([10, 12])
    .align_y(alignment::Vertical::Center);

    let mut history = column![].spacing(8).padding([10, 12]).width(Length::Fill);
    for msg in props.messages {
        let is_user = msg.role == ChatRole::User;
        let (role_label, role_color) = if is_user {
            ("YOU", theme::ACCENT_AI)
        } else {
            ("ASSISTANT", theme::TEXT_MUTED)
        };

        let mut body_col = column![
            text(role_label)
                .size(9)
                .font(Font::MONOSPACE)
                .color(role_color),
        ]
        .spacing(4)
        .width(Length::Fill);

        if !msg.actions.is_empty() {
            let mut actions_col = column![].spacing(2).width(Length::Fill);
            for action in &msg.actions {
                actions_col = actions_col.push(
                    text(format!("▸ {action}"))
                        .size(9)
                        .font(Font::MONOSPACE)
                        .color(theme::ACCENT_PLAY),
                );
            }
            body_col = body_col.push(actions_col);
        }

        if !msg.text.is_empty() {
            body_col = body_col.push(text(msg.text.clone()).size(11).color(theme::TEXT));
        }

        if let Some(status) = &msg.status {
            body_col = body_col.push(
                text(status.clone())
                    .size(10)
                    .font(Font::MONOSPACE)
                    .color(theme::TEXT_MUTED),
            );
        }

        let bubble = container(body_col)
            .padding([8, 10])
            .width(Length::Fill)
            .style(move |_| theme::chat_bubble(is_user));

        history = history.push(bubble);
    }

    let mut chips = row![].spacing(4).align_y(alignment::Vertical::Center);
    for prompt in QUICK_PROMPTS {
        let mut chip = button(text(prompt).size(9).font(Font::MONOSPACE))
            .padding([4, 7])
            .style(theme::filter_chip(false, theme::ACCENT_AI));
        if !props.ai_busy {
            chip = chip.on_press((cb.on_quick_prompt)(prompt));
        }
        chips = chips.push(chip);
    }

    let mut input = text_input(
        if props.ai_busy {
            "Waiting for Gemini..."
        } else {
            "Describe a loop..."
        },
        props.input,
    )
    .on_input(cb.on_input)
    .size(11)
    .padding([7, 9])
    .style(theme::dark_text_input)
    .width(Length::Fill);
    if !props.ai_busy {
        input = input.on_submit(cb.on_send.clone());
    }

    let send_label = if props.ai_busy { "..." } else { "SEND" };
    let mut send_btn = button(text(send_label).size(10).font(Font::MONOSPACE))
        .padding([7, 11])
        .style(theme::transport_button(!props.ai_busy, theme::ACCENT_AI));
    if !props.ai_busy {
        send_btn = send_btn.on_press(cb.on_send);
    }

    let composer = column![
        chips,
        row![input, send_btn]
            .spacing(6)
            .align_y(alignment::Vertical::Center),
    ]
    .spacing(8)
    .padding([10, 12]);

    let mut content = column![
        header,
        container(Space::new())
            .width(Length::Fill)
            .height(1)
            .style(|_| theme::divider()),
    ]
    .height(Length::Fill);

    if props.settings_open {
        let key_placeholder = match props.key_source {
            Some(KeySource::EnvVar) => "Using GEMINI_API_KEY env var",
            _ => "AIza...",
        };
        let key_input = text_input(key_placeholder, props.key_input)
            .secure(true)
            .on_input(cb.on_key_input)
            .size(10)
            .padding([5, 8])
            .style(theme::dark_text_input)
            .width(Length::Fill);

        let model_input = text_input(settings::DEFAULT_MODEL, props.model_input)
            .on_input(cb.on_model_input)
            .size(10)
            .padding([5, 8])
            .style(theme::dark_text_input)
            .width(Length::Fill);

        let mut model_options = props.available_models.to_vec();
        let current_model = props.model_input.trim();
        if !current_model.is_empty() && !model_options.iter().any(|m| m == current_model) {
            model_options.push(current_model.to_string());
        }
        let selected_model = if current_model.is_empty() {
            None
        } else {
            Some(current_model.to_string())
        };
        let model_picker = pick_list(model_options, selected_model, cb.on_select_model)
            .placeholder(settings::DEFAULT_MODEL)
            .text_size(10)
            .padding([4, 8])
            .width(Length::Fill)
            .style(theme::dark_pick_list)
            .menu_style(theme::dark_pick_list_menu);

        let refresh_label = if props.fetching_models { "..." } else { "↻" };
        let mut refresh_btn = button(text(refresh_label).size(10).font(Font::MONOSPACE))
            .padding([4, 8])
            .style(theme::transport_button(false, theme::ACCENT_LOOP));
        if !props.fetching_models {
            refresh_btn = refresh_btn.on_press(cb.on_refresh_models);
        }

        let model_picker_row = row![model_picker, refresh_btn]
            .spacing(6)
            .align_y(alignment::Vertical::Center);

        let save_btn = button(text("[ SAVE ]").size(9).font(Font::MONOSPACE))
            .padding([4, 8])
            .style(theme::transport_button(true, theme::ACCENT_PLAY))
            .on_press(cb.on_save_settings);

        let clear_btn = button(text("[ CLEAR ]").size(9).font(Font::MONOSPACE))
            .padding([4, 8])
            .style(theme::transport_button(false, theme::DANGER))
            .on_press(cb.on_clear_settings);

        let (status_text, status_color) = if let Some(msg) = props.settings_status {
            (
                msg.to_string(),
                if props.settings_is_error {
                    theme::DANGER
                } else {
                    theme::ACCENT_PLAY
                },
            )
        } else {
            match props.key_source {
                Some(KeySource::Saved) => {
                    let msg = if cfg!(unix) {
                        "Saved key active (OS config, 0600)"
                    } else {
                        "Saved key active (OS config)"
                    };
                    (msg.to_string(), theme::ACCENT_PLAY)
                }
                Some(KeySource::EnvVar) => (
                    "Using GEMINI_API_KEY env var".to_string(),
                    theme::ACCENT_LOOP,
                ),
                None => ("No API key (MOCK mode)".to_string(), theme::TEXT_DIM),
            }
        };

        let settings_box = container(
            column![
                text("API KEY (GOOGLE AI STUDIO)")
                    .size(8)
                    .font(Font::MONOSPACE)
                    .color(theme::TEXT_DIM),
                key_input,
                text("MODEL")
                    .size(8)
                    .font(Font::MONOSPACE)
                    .color(theme::TEXT_DIM),
                model_picker_row,
                model_input,
                row![save_btn, clear_btn, Space::new().width(Length::Fill)]
                    .spacing(6)
                    .align_y(alignment::Vertical::Center),
                text(status_text)
                    .size(9)
                    .font(Font::MONOSPACE)
                    .color(status_color),
            ]
            .spacing(6)
            .width(Length::Fill),
        )
        .padding([10, 12])
        .width(Length::Fill)
        .style(|_| theme::flat_bg(theme::BG_SURFACE_ALT));

        content = content.push(settings_box).push(
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::divider()),
        );
    }

    content = content
        .push(
            scrollable(history)
                .height(Length::Fill)
                .width(Length::Fill)
                .style(theme::dark_scrollable),
        )
        .push(
            container(Space::new())
                .width(Length::Fill)
                .height(1)
                .style(|_| theme::divider()),
        )
        .push(
            container(composer)
                .width(Length::Fill)
                .style(|_| theme::flat_bg(theme::BG_SURFACE_ALT)),
        );

    container(content)
        .width(props.width)
        .height(Length::Fill)
        .style(|_| theme::flat_bg(theme::BG_PANEL))
        .into()
}
