#![forbid(unsafe_code)]

mod client;
mod model;
mod palette;
mod view;

use std::{
    sync::mpsc::{SyncSender, sync_channel},
    thread,
};

use aquatunnel_protocol::Command;
use iced::{
    Size, Task, Theme,
    futures::{SinkExt, channel::mpsc, executor::block_on},
    window,
};

use client::{COMMAND_LIMIT, Event, Request};
use model::Model;

struct App {
    model: Model,
    commands: Option<SyncSender<Request>>,
}

#[derive(Clone, Debug)]
enum UiMessage {
    Worker(Event),
    Set(Command),
}

impl App {
    fn boot() -> (Self, Task<UiMessage>) {
        let (commands, requests) = sync_channel(COMMAND_LIMIT);
        let (mut output, input) = mpsc::channel(COMMAND_LIMIT);
        let mut model = Model::default();
        let worker = thread::Builder::new()
            .name("aquatunnel-ui-io".into())
            .spawn(move || {
                client::serve(requests, |event| block_on(output.send(event)).is_ok());
            });
        let commands = match worker {
            Ok(_) => Some(commands),
            Err(err) => {
                model.command_error = Some(format!("Cannot start the connection worker · {err}"));
                None
            }
        };
        (
            Self { model, commands },
            Task::run(input, UiMessage::Worker),
        )
    }

    fn update(&mut self, message: UiMessage) {
        match message {
            UiMessage::Worker(event) => self.model.event(event),
            UiMessage::Set(command) => {
                let (Some(session), Some(sender)) = (self.model.session, &self.commands) else {
                    return;
                };
                if self.model.pending_len() == COMMAND_LIMIT {
                    self.model.command_error =
                        Some("The daemon is busy. Try again shortly.".into());
                    return;
                }
                match sender.try_send(Request {
                    session,
                    command: command.clone(),
                }) {
                    Ok(()) => self.model.queue(command),
                    Err(std::sync::mpsc::TrySendError::Full(_)) => {
                        self.model.command_error =
                            Some("The daemon is busy. Try again shortly.".into());
                    }
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                        self.model.event(Event::Disconnected { session });
                        self.model.command_error = Some("The connection worker stopped".into());
                    }
                }
            }
        }
    }

    fn theme(&self) -> Theme {
        view::theme(self.model.palette)
    }

    fn view(&self) -> iced::Element<'_, UiMessage> {
        view::mixer(&self.model)
    }
}

fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .title("Aquatunnel")
        .theme(App::theme)
        .window(window::Settings {
            size: Size::new(1090.0, 710.0),
            min_size: Some(Size::new(280.0, 260.0)),
            platform_specific: window::settings::PlatformSpecific {
                application_id: "aquatunnel".into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .run()
}
