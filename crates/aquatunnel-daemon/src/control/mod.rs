//! Serialized settings and device inventory outside the audio thread.

mod ipc;
mod store;

use std::io;

use aquatunnel_protocol::{
    Command, CommandError, DesiredState, Device, DeviceKey, Direction, GraphStatus, Message,
    Resolution, RouteStatus, SLOTS, Snapshot, encode,
};

use crate::dsp::{InvalidParameters, ParameterWriter};

pub use ipc::IpcServer;
pub use store::StateFile;

/// Authoritative desired settings and current device inventory.
pub struct Control<'a> {
    file: StateFile,
    writer: ParameterWriter<'a>,
    snapshot: Snapshot,
    mono_sinks: [bool; SLOTS],
}

impl<'a> Control<'a> {
    /// Publish previously restored settings and start with an empty inventory.
    pub fn new(
        file: StateFile,
        desired: DesiredState,
        mut writer: ParameterWriter<'a>,
    ) -> Result<Self, InvalidParameters> {
        if !desired.valid() {
            return Err(InvalidParameters);
        }
        writer.publish(desired.parameters)?;
        let mut snapshot = Snapshot {
            revision: 0,
            desired,
            devices: Vec::new(),
            graph: GraphStatus::default(),
            microphones: Default::default(),
            outputs: Default::default(),
        };
        resolve_slots(&mut snapshot);
        Ok(Self {
            file,
            writer,
            snapshot,
            mono_sinks: [false; SLOTS],
        })
    }

    /// The latest coherent settings and device view.
    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Replace the eligible device inventory after a graph event.
    pub fn observe(&mut self, mut devices: Vec<Device>) -> io::Result<()> {
        devices.sort_unstable_by_key(|device| device.id);
        if devices.iter().any(|device| !device.key.valid())
            || devices.windows(2).any(|pair| pair[0].id == pair[1].id)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid device inventory",
            ));
        }
        if devices != self.snapshot.devices {
            let mut next = self.snapshot.clone();
            next.devices = devices;
            next.revision = next.revision.wrapping_add(1);
            resolve_slots(&mut next);
            // Keep space for the largest valid desired settings even if
            // this inventory was observed before any assignments were made.
            let inventory = encode(&next.devices)?;
            const ASSIGNMENT_SPACE: usize = 8 * 1024;
            if inventory.len() > aquatunnel_protocol::MAX_PAYLOAD - ASSIGNMENT_SPACE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "device inventory exceeds IPC capacity",
                ));
            }
            self.snapshot = next;
        }
        Ok(())
    }

    pub(crate) fn update_graph(&mut self, status: GraphStatus, mono_sinks: [bool; SLOTS]) {
        if self.snapshot.graph != status {
            self.snapshot.graph = status;
            self.snapshot.revision = self.snapshot.revision.wrapping_add(1);
        }
        if self.mono_sinks != mono_sinks {
            self.mono_sinks = mono_sinks;
            self.publish(self.snapshot.desired.parameters);
        }
    }

    fn publish(&mut self, mut parameters: aquatunnel_protocol::Parameters) {
        for (output, mono_sink) in parameters.outputs.iter_mut().zip(self.mono_sinks) {
            output.mono |= mono_sink;
        }
        // Parameters have already been validated. Mono is a boolean.
        debug_assert!(parameters.valid());
        let _ = self.writer.publish(parameters);
    }

    /// Handle a command on the control thread.
    pub fn command(&mut self, command: Command) -> Message {
        match self.apply(command) {
            Ok(message) => message,
            Err(error) => Message::Error { error },
        }
    }

    fn apply(&mut self, command: Command) -> Result<Message, CommandError> {
        let mut desired = self.snapshot.desired.clone();
        match command {
            Command::Snapshot {} => return Ok(self.snapshot_message()),
            Command::Edit { target, edit } => edit.apply(target, &mut desired.parameters)?,
            Command::SetParameters { parameters } => {
                if !parameters.valid() {
                    return Err(CommandError::InvalidParameters);
                }
                desired.parameters = parameters;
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
                let assignment = slots.get_mut(slot).ok_or(CommandError::InvalidSlot)?;
                if device.as_ref().is_some_and(|key| !key.valid()) {
                    return Err(CommandError::InvalidDevice);
                }
                *assignment = device;
            }
        }
        if desired != self.snapshot.desired {
            match self.file.save(&desired) {
                Ok(Some(err)) => eprintln!("mixer state saved, directory sync failed: {err}"),
                Ok(None) => {}
                Err(err) => {
                    eprintln!("cannot save mixer state: {err}");
                    return Err(CommandError::Persistence);
                }
            }
            self.publish(desired.parameters);
            self.snapshot.desired = desired;
            self.snapshot.revision = self.snapshot.revision.wrapping_add(1);
            resolve_slots(&mut self.snapshot);
        }
        Ok(Message::Applied {
            revision: self.snapshot.revision,
        })
    }

    fn snapshot_message(&self) -> Message {
        Message::Snapshot {
            state: Box::new(self.snapshot.clone()),
        }
    }
}

fn resolve_slots(snapshot: &mut Snapshot) {
    for slot in 0..SLOTS {
        let mic = resolve(
            &snapshot.desired.microphones[slot],
            Direction::Capture,
            &snapshot.devices,
        );
        let output = resolve(
            &snapshot.desired.outputs[slot],
            Direction::Playback,
            &snapshot.devices,
        );
        if mic != snapshot.microphones[slot] {
            snapshot.graph.microphones[slot] = RouteStatus::Unlinked;
            snapshot.microphones[slot] = mic;
        }
        if output != snapshot.outputs[slot] {
            snapshot.graph.outputs[slot] = RouteStatus::Unlinked;
            snapshot.outputs[slot] = output;
        }
    }
}

fn resolve(assignment: &Option<DeviceKey>, direction: Direction, devices: &[Device]) -> Resolution {
    let Some(key) = assignment else {
        return Resolution::Unassigned;
    };
    let mut matching = devices.iter().filter(|device| {
        device.direction == direction
            && device.key.node_name == key.node_name
            && key
                .serial
                .as_ref()
                .is_none_or(|serial| device.key.serial.as_ref() == Some(serial))
    });
    match (matching.next(), matching.next()) {
        (None, _) => Resolution::Unavailable,
        (Some(device), None) => Resolution::Resolved { id: device.id },
        (Some(_), Some(_)) => Resolution::Ambiguous,
    }
}
