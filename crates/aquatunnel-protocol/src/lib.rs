//! Internal mixer settings and local IPC messages.

mod edit;
mod framing;
mod parameters;

pub use edit::{Edit, Strip};
pub use framing::{Decoder, MAX_PAYLOAD, encode};
pub use parameters::{Mic, Output, Parameters};
use serde::{Deserialize, Serialize};

/// Number of microphone and output slots.
pub const SLOTS: usize = 3;

/// Version of the persisted state schema.
pub const STATE_VERSION: u32 = 1;

/// Stable endpoint properties. Graph object IDs are session-local.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceKey {
    /// Stable PipeWire node name.
    pub node_name: String,
    /// Device serial when available from the graph.
    pub serial: Option<String>,
}

impl DeviceKey {
    /// Check that identity fields fit the IPC and state limits.
    pub fn valid(&self) -> bool {
        fn valid_field(value: &str) -> bool {
            !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
        }
        valid_field(&self.node_name) && self.serial.as_deref().is_none_or(valid_field)
    }
}

/// Persisted settings and assignments, independent of graph state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredState {
    /// Audio processing and send settings.
    pub parameters: Parameters,
    /// Assigned physical capture devices.
    pub microphones: [Option<DeviceKey>; SLOTS],
    /// Assigned physical playback devices.
    pub outputs: [Option<DeviceKey>; SLOTS],
}

impl DesiredState {
    /// Check all assignments and mixer parameters.
    pub fn valid(&self) -> bool {
        self.parameters.valid()
            && self
                .microphones
                .iter()
                .chain(&self.outputs)
                .flatten()
                .all(DeviceKey::valid)
    }
}

/// The direction of a physical endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Capture,
    Playback,
}

/// An eligible endpoint in the current graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id: u32,
    pub key: DeviceKey,
    pub direction: Direction,
    pub label: String,
}

/// Resolution of a desired slot against the current graph inventory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Resolution {
    #[default]
    Unassigned,
    Unavailable,
    Ambiguous,
    Resolved {
        id: u32,
    },
}

/// Effective status of a set of PipeWire links.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteStatus {
    #[default]
    Unlinked,
    Linked,
    Error,
}

/// Effective state of the most recently observed PipeWire session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphStatus {
    pub online: bool,
    pub virtual_endpoints: RouteStatus,
    pub microphones: [RouteStatus; SLOTS],
    pub outputs: [RouteStatus; SLOTS],
}

/// Current view of settings and the graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub revision: u64,
    pub desired: DesiredState,
    pub devices: Vec<Device>,
    pub graph: GraphStatus,
    pub microphones: [Resolution; SLOTS],
    pub outputs: [Resolution; SLOTS],
}

/// Commands sent on the private Unix socket.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Snapshot {},
    Edit {
        target: Strip,
        edit: Edit,
    },
    SetParameters {
        parameters: Parameters,
    },
    Assign {
        direction: Direction,
        slot: usize,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        device: Option<DeviceKey>,
    },
}

/// A rejected IPC command leaves desired state unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandError {
    InvalidSlot,
    InvalidDevice,
    InvalidParameters,
    Persistence,
}

/// Response to a command or unsolicited state update.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "message", rename_all = "snake_case", deny_unknown_fields)]
pub enum Message {
    Snapshot { state: Box<Snapshot> },
    Applied { revision: u64 },
    Error { error: CommandError },
}
