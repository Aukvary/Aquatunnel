use std::fmt;

use aquatunnel_protocol::{
    Command, DeviceKey, Direction, Edit, Mic, Output, Resolution, RouteStatus, SLOTS, Strip,
};
use iced::{
    Alignment, Color, Element, Fill, Font, Theme, border,
    font::Weight,
    widget::{
        Row, Space, button, checkbox, column, container, pick_list, progress_bar, row,
        scrollable::{self, Scrollbar},
        slider, text,
    },
};

use crate::{
    UiMessage,
    model::Model,
    palette::{Palette, Rgb},
};

const WIDTH: f32 = 244.0;
const GAP: f32 = 12.0;
const INPUT_HEIGHT: f32 = 327.0;
const OUTPUT_HEIGHT: f32 = 229.0;

type View<'a> = Element<'a, UiMessage>;

pub fn theme(palette: Palette) -> Theme {
    Theme::custom(
        "Aquatunnel",
        iced::theme::Palette {
            background: color(palette.background),
            text: color(palette.text),
            primary: color(palette.accent),
            success: color(palette.accent),
            warning: color(palette.warning),
            danger: color(palette.danger),
        },
    )
}

fn color(Rgb(r, g, b): Rgb) -> Color {
    Color::from_rgb8(r, g, b)
}

fn heading(label: impl Into<String>, size: u32) -> text::Text<'static> {
    text(label.into()).size(size).font(Font {
        weight: Weight::Semibold,
        ..Font::DEFAULT
    })
}

pub fn mixer(model: &Model) -> View<'_> {
    let desired = model.desired();
    let palette = model.palette;
    let enabled = model.session.is_some();
    let mut inputs = Row::new().spacing(GAP);
    let mut outputs = Row::new().spacing(GAP);

    for slot in 0..SLOTS {
        inputs = inputs.push(microphone(
            format!("in{}", slot + 1),
            Strip::Microphone { slot },
            desired.parameters.microphones[slot],
            device_selector(
                model,
                Direction::Capture,
                slot,
                desired.microphones[slot].as_ref(),
            ),
            palette,
            enabled,
        ));
        outputs = outputs.push(output(
            format!("out{}", slot + 1),
            Strip::Output { slot },
            desired.parameters.outputs[slot],
            device_selector(
                model,
                Direction::Playback,
                slot,
                desired.outputs[slot].as_ref(),
            ),
            palette,
            enabled,
        ));
    }
    inputs = inputs.push(microphone(
        "virtual in".into(),
        Strip::VirtualMic,
        desired.parameters.virtual_mic,
        endpoint("Aquatunnel Microphone", model, palette),
        palette,
        enabled,
    ));
    outputs = outputs.push(output(
        "virtual out".into(),
        Strip::Playback,
        desired.parameters.playback,
        endpoint("Aquatunnel Playback", model, palette),
        palette,
        enabled,
    ));

    let connected = model
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.graph.online);
    let (connection, tint) = match (enabled, connected) {
        (false, _) => ("Reconnecting to daemon", palette.warning),
        (true, false) => ("Waiting for PipeWire", palette.warning),
        (true, true) => ("Connected", palette.accent),
    };
    let header = row![
        heading("Aquatunnel", 27),
        Space::new().width(Fill),
        text(connection).size(13).color(color(tint)),
    ]
    .align_y(Alignment::Center)
    .spacing(10);

    // Both rows are fixed-width children of the same scrollable. Their
    // columns stay aligned as the compositor changes the viewport.
    let width = WIDTH * (SLOTS + 1) as f32 + GAP * SLOTS as f32;
    let strips = column![inputs, outputs].spacing(GAP).width(width);
    let scrollbar = Scrollbar::new().width(9).scroller_width(7).spacing(7);
    let viewport = scrollable::Scrollable::with_direction(
        strips,
        scrollable::Direction::Both {
            horizontal: scrollbar,
            vertical: scrollbar,
        },
    )
    .width(Fill)
    .height(Fill);

    let mut layout = column![header, viewport].spacing(15).padding(18);
    if let Some(error) = &model.palette_error {
        layout = layout.push(text(error).size(13).color(color(palette.warning)));
    }
    if let Some(error) = &model.command_error {
        layout = layout.push(text(error).size(13).color(color(palette.danger)));
    }
    layout.into()
}

fn card<'a>(
    content: impl Into<View<'a>>,
    height: f32,
    virtual_strip: bool,
    palette: Palette,
) -> View<'a> {
    container(content)
        .width(WIDTH)
        .height(height)
        .padding(15)
        .style(move |_| container::Style {
            background: Some(
                color(if virtual_strip {
                    palette.virtual_panel
                } else {
                    palette.panel
                })
                .into(),
            ),
            border: border::rounded(10).width(1).color(color(palette.outline)),
            ..Default::default()
        })
        .into()
}

fn microphone<'a>(
    label: String,
    target: Strip,
    mic: Mic,
    endpoint: View<'a>,
    palette: Palette,
    enabled: bool,
) -> View<'a> {
    let mut sends = Row::new().spacing(6);
    for (slot, &active) in mic.sends.iter().enumerate() {
        let command = change(
            target,
            Edit::Send {
                output: slot,
                enabled: !active,
            },
        );
        let control = button(text(format!("out{}", slot + 1)).size(12))
            .padding([5, 8])
            .style(if active {
                button::primary
            } else {
                button::secondary
            })
            .on_press_maybe(enabled.then_some(command));
        sends = sends.push(control);
    }
    let body = column![
        heading(label, 19),
        endpoint,
        parameter_slider("Volume", mic.gain, 2.0, enabled, palette, move |value| {
            change(target, Edit::Gain { value })
        }),
        gate_slider(target, mic.gate_threshold, enabled, palette),
        parameter_slider(
            "Compression",
            f32::from(mic.compression) / 100.0,
            1.0,
            enabled,
            palette,
            move |value| change(
                target,
                Edit::Compression {
                    percent: (value * 100.0).round() as u8
                }
            )
        ),
        toggle("Mute", mic.mute, enabled, move |value| change(
            target,
            Edit::Mute { value }
        )),
        column![
            text("Monitor sends").size(12).color(color(palette.muted)),
            sends
        ]
        .spacing(5),
    ]
    .spacing(10);
    card(body, INPUT_HEIGHT, target == Strip::VirtualMic, palette)
}

fn output<'a>(
    label: String,
    target: Strip,
    out: Output,
    endpoint: View<'a>,
    palette: Palette,
    enabled: bool,
) -> View<'a> {
    let body = column![
        heading(label, 19),
        endpoint,
        parameter_slider("Volume", out.gain, 2.0, enabled, palette, move |value| {
            change(target, Edit::Gain { value })
        }),
        toggle("Mono", out.mono, enabled, move |value| change(
            target,
            Edit::Mono { value }
        )),
        toggle("Mute", out.mute, enabled, move |value| change(
            target,
            Edit::Mute { value }
        )),
    ]
    .spacing(10);
    card(body, OUTPUT_HEIGHT, target == Strip::Playback, palette)
}

fn change(target: Strip, edit: Edit) -> UiMessage {
    UiMessage::Set(Command::Edit { target, edit })
}

fn gate_slider<'a>(target: Strip, threshold: f32, enabled: bool, palette: Palette) -> View<'a> {
    let (position, display) = if threshold == 0.0 {
        (0.0, "Off".to_owned())
    } else {
        let db = 20.0 * threshold.log10();
        (
            0.01 + 0.99 * (1.0 + db / 60.0).clamp(0.0, 1.0),
            format!("{db:.0} dBFS"),
        )
    };
    slider_with_readout(
        "Gate threshold",
        position,
        1.0,
        enabled,
        palette,
        display,
        move |position| {
            let threshold = if position == 0.0 {
                0.0
            } else {
                10.0_f32.powf((60.0 * (position - 1.0) / 0.99) / 20.0)
            };
            change(target, Edit::Gate { threshold })
        },
    )
}

fn parameter_slider<'a>(
    label: &'static str,
    value: f32,
    limit: f32,
    enabled: bool,
    palette: Palette,
    message: impl Fn(f32) -> UiMessage + 'a,
) -> View<'a> {
    slider_with_readout(
        label,
        value,
        limit,
        enabled,
        palette,
        format!("{:.0}%", value * 100.0),
        message,
    )
}

fn slider_with_readout<'a>(
    label: &'static str,
    value: f32,
    limit: f32,
    enabled: bool,
    palette: Palette,
    display: String,
    message: impl Fn(f32) -> UiMessage + 'a,
) -> View<'a> {
    let control: View<'a> =
        if enabled {
            slider(0.0..=limit, value, message)
                .step(0.01_f32)
                .height(16)
                .into()
        } else {
            container(progress_bar(0.0..=limit, value).girth(3).style(move |_| {
                progress_bar::Style {
                    background: color(palette.outline).into(),
                    bar: color(palette.muted).into(),
                    border: border::rounded(2),
                }
            }))
            .height(16)
            .align_y(Alignment::Center)
            .into()
        };
    column![
        row![
            text(label).size(12),
            Space::new().width(Fill),
            text(display).size(12).color(color(palette.muted))
        ],
        control,
    ]
    .spacing(2)
    .into()
}

fn toggle<'a>(
    label: &'static str,
    checked: bool,
    enabled: bool,
    message: impl Fn(bool) -> UiMessage + 'a,
) -> View<'a> {
    checkbox(checked)
        .label(label)
        .size(15)
        .text_size(13)
        .on_toggle_maybe(enabled.then_some(message))
        .into()
}

#[derive(Clone, PartialEq, Eq)]
struct Choice {
    label: String,
    key: Option<DeviceKey>,
}

impl fmt::Display for Choice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.label)
    }
}

fn compact_label(label: &str) -> String {
    let mut chars = label.chars();
    let mut short: String = chars.by_ref().take(24).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

fn device_selector<'a>(
    model: &Model,
    direction: Direction,
    slot: usize,
    desired: Option<&DeviceKey>,
) -> View<'a> {
    let palette = model.palette;
    let mut choices = vec![Choice {
        label: "Unassigned".into(),
        key: None,
    }];
    if let Some(snapshot) = &model.snapshot {
        for device in snapshot
            .devices
            .iter()
            .filter(|device| device.direction == direction)
        {
            if !choices
                .iter()
                .any(|choice| choice.key.as_ref() == Some(&device.key))
            {
                choices.push(Choice {
                    label: compact_label(&device.label),
                    key: Some(device.key.clone()),
                });
            }
        }
    }
    let selected = choices
        .iter()
        .find(|choice| choice.key.as_ref() == desired)
        .cloned();
    let fallback = desired
        .map(|key| compact_label(&key.node_name))
        .unwrap_or_else(|| "Unassigned".into());
    let selector: View<'a> = if model.session.is_some() {
        pick_list(choices, selected, move |choice: Choice| {
            UiMessage::Set(Command::Assign {
                direction,
                slot,
                device: choice.key,
            })
        })
        .placeholder(fallback)
        .width(Fill)
        .padding([6, 8])
        .text_size(13)
        .menu_height(190)
        .into()
    } else {
        container(
            text(selected.map_or(fallback, |choice| choice.label))
                .size(13)
                .color(color(palette.muted)),
        )
        .width(Fill)
        .padding([6, 8])
        .style(move |_| container::Style {
            border: border::rounded(5).width(1).color(color(palette.outline)),
            ..Default::default()
        })
        .into()
    };
    let (status, tint) = device_status(model, direction, slot, desired);
    column![selector, text(status).size(11).color(color(tint))]
        .spacing(4)
        .into()
}

fn device_status(
    model: &Model,
    direction: Direction,
    slot: usize,
    desired: Option<&DeviceKey>,
) -> (&'static str, Rgb) {
    let palette = model.palette;
    let snapshot = match model.snapshot.as_ref() {
        Some(snapshot) if model.session.is_some() => snapshot,
        _ => return ("", palette.muted),
    };
    let (assignment, resolution, route) = match direction {
        Direction::Capture => (
            &snapshot.desired.microphones[slot],
            snapshot.microphones[slot],
            snapshot.graph.microphones[slot],
        ),
        Direction::Playback => (
            &snapshot.desired.outputs[slot],
            snapshot.outputs[slot],
            snapshot.graph.outputs[slot],
        ),
    };
    if assignment.as_ref() != desired {
        return ("Updating assignment", palette.muted);
    }
    match (resolution, route) {
        (Resolution::Unassigned, _) => ("No device assigned", palette.muted),
        (Resolution::Unavailable, _) => ("Device unavailable", palette.warning),
        (Resolution::Ambiguous, _) => ("Ambiguous device", palette.warning),
        (_, RouteStatus::Error) => ("Route error", palette.danger),
        (_, RouteStatus::Linked) => ("Linked", palette.accent),
        (_, RouteStatus::Unlinked) => ("Waiting for route", palette.muted),
    }
}

fn endpoint<'a>(label: &'static str, model: &Model, palette: Palette) -> View<'a> {
    let state = model.snapshot.as_ref().filter(|_| model.session.is_some());
    let (status, tint) = match state.map(|state| state.graph.virtual_endpoints) {
        Some(RouteStatus::Linked) => ("Linked", palette.accent),
        Some(RouteStatus::Error) => ("Route error", palette.danger),
        Some(RouteStatus::Unlinked) => ("Waiting for route", palette.muted),
        None => ("", palette.muted),
    };
    column![
        container(text(label).size(13))
            .height(29)
            .align_y(Alignment::Center),
        text(status).size(11).color(color(tint)),
    ]
    .spacing(4)
    .into()
}
