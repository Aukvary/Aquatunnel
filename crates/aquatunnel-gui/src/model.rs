use std::collections::VecDeque;

use aquatunnel_protocol::{Command, CommandError, DesiredState, Direction, Message, Snapshot};

use crate::{client::Event, palette::Palette};

#[derive(Default)]
pub struct Model {
    pub snapshot: Option<Box<Snapshot>>,
    pub session: Option<u64>,
    pub palette: Palette,
    pub palette_error: Option<String>,
    pub command_error: Option<String>,
    pending: VecDeque<(Command, Option<u64>)>,
}

impl Model {
    pub fn desired(&self) -> DesiredState {
        let mut desired = self
            .snapshot
            .as_ref()
            .map(|state| state.desired.clone())
            .unwrap_or_default();
        for (command, _) in &self.pending {
            match command {
                Command::Edit { target, edit } => {
                    let _ = edit.apply(*target, &mut desired.parameters);
                }
                Command::Assign {
                    direction,
                    slot,
                    device,
                } => {
                    let slots = match direction {
                        Direction::Capture => &mut desired.microphones,
                        Direction::Playback => &mut desired.outputs,
                    };
                    if let Some(assignment) = slots.get_mut(*slot) {
                        *assignment = device.clone();
                    }
                }
                Command::SetParameters { parameters } => desired.parameters = *parameters,
                Command::Snapshot {} => {}
            }
        }
        desired
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn queue(&mut self, command: Command) {
        self.pending.push_back((command, None));
        self.command_error = None;
    }

    pub fn event(&mut self, event: Event) {
        match event {
            Event::Palette(Ok(palette)) => {
                self.palette = palette;
                self.palette_error = None;
            }
            Event::Palette(Err(err)) => self.palette_error = Some(err),
            Event::Disconnected { session } if self.session == Some(session) => {
                self.session = None;
                self.pending.clear();
                self.command_error = None;
            }
            Event::Response { session, message } => match message {
                Message::Snapshot { state } => {
                    if self.session != Some(session) {
                        self.pending.clear();
                        self.command_error = None;
                    }
                    self.session = Some(session);
                    self.snapshot = Some(state);
                    self.retire_acknowledged();
                }
                Message::Applied { revision } if self.session == Some(session) => {
                    if let Some((_, acknowledged)) = self
                        .pending
                        .iter_mut()
                        .find(|(_, revision)| revision.is_none())
                    {
                        *acknowledged = Some(revision);
                    }
                    self.retire_acknowledged();
                }
                Message::Error { error } if self.session == Some(session) => {
                    if let Some(index) = self
                        .pending
                        .iter()
                        .position(|(_, revision)| revision.is_none())
                    {
                        self.pending.remove(index);
                    }
                    self.command_error = Some(error_message(error).into());
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn retire_acknowledged(&mut self) {
        let revision = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.revision);
        while self
            .pending
            .front()
            .is_some_and(|(_, acknowledged)| acknowledged.is_some_and(|ack| ack <= revision))
        {
            self.pending.pop_front();
        }
    }
}

fn error_message(error: CommandError) -> &'static str {
    match error {
        CommandError::InvalidSlot => "The selected mixer slot is unavailable",
        CommandError::InvalidDevice => "The device assignment is invalid",
        CommandError::InvalidParameters => "The mixer rejected this setting",
        CommandError::Persistence => "The daemon could not save the mixer settings",
    }
}

#[cfg(test)]
mod tests {
    use aquatunnel_protocol::{Edit, Strip};

    use super::*;
    use crate::palette::Rgb;

    fn snapshot(revision: u64, gain: f32, session: u64) -> Event {
        let mut desired = DesiredState::default();
        desired.parameters.playback.gain = gain;
        Event::Response {
            session,
            message: Message::Snapshot {
                state: Box::new(Snapshot {
                    revision,
                    desired,
                    devices: vec![],
                    graph: Default::default(),
                    microphones: Default::default(),
                    outputs: Default::default(),
                }),
            },
        }
    }

    #[test]
    fn pending_changes_survive_intermediate_snapshots_until_acknowledged() {
        let mut model = Model::default();
        model.event(snapshot(1, 1.0, 1));
        model.queue(Command::Edit {
            target: Strip::Playback,
            edit: Edit::Gain { value: 1.5 },
        });
        model.event(Event::Response {
            session: 1,
            message: Message::Applied { revision: 3 },
        });
        model.event(snapshot(2, 1.0, 1));
        assert_eq!(model.desired().parameters.playback.gain, 1.5);
        assert_eq!(model.pending_len(), 1);
        model.event(snapshot(3, 1.5, 1));
        assert_eq!(model.pending_len(), 0);
    }

    #[test]
    fn disconnect_discards_commands_and_reconnect_uses_daemon_state() {
        let mut model = Model::default();
        model.event(snapshot(3, 1.5, 1));
        model.queue(Command::Edit {
            target: Strip::Playback,
            edit: Edit::Gain { value: 2.0 },
        });
        model.event(Event::Disconnected { session: 1 });
        assert_eq!(model.session, None);
        assert_eq!(model.pending_len(), 0);
        assert_eq!(model.desired().parameters.playback.gain, 1.5);

        model.event(snapshot(0, 0.5, 2));
        model.event(Event::Disconnected { session: 1 });
        assert_eq!(model.session, Some(2));
        assert_eq!(model.desired().parameters.playback.gain, 0.5);
    }

    #[test]
    fn invalid_palette_retains_the_last_valid_colors() {
        let mut model = Model::default();
        let palette = Palette {
            accent: Rgb(240, 190, 100),
            ..Palette::default()
        };
        model.event(Event::Palette(Ok(palette)));
        model.event(Event::Palette(Err("invalid input".into())));
        assert_eq!(model.palette, palette);
        assert!(model.palette_error.is_some());
        model.event(Event::Palette(Ok(Palette::default())));
        assert_eq!(model.palette_error, None);
        assert_eq!(model.palette, Palette::default());
    }
}
