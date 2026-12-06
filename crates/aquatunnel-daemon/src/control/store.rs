use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

use aquatunnel_protocol::{DesiredState, MAX_PAYLOAD, STATE_VERSION};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredState {
    version: u32,
    desired: DesiredState,
}

#[derive(Serialize)]
struct StateRef<'a> {
    version: u32,
    desired: &'a DesiredState,
}

/// Location of the versioned mixer state.
pub struct StateFile {
    path: PathBuf,
}

impl StateFile {
    /// Use the given path for loads and atomic replacements.
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Restore saved settings, or return defaults on first start.
    ///
    /// Corrupt or unsupported state is reported to the caller and preserved.
    pub fn load(&self) -> io::Result<DesiredState> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(DesiredState::default()),
            Err(err) => return Err(err),
        };
        let mut bytes = Vec::new();
        file.take(MAX_PAYLOAD as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_PAYLOAD {
            return Err(invalid("mixer state exceeds size limit"));
        }
        let state: StoredState = serde_json::from_slice(&bytes).map_err(invalid)?;
        if state.version != STATE_VERSION {
            return Err(invalid(format!(
                "unsupported mixer state version {}",
                state.version
            )));
        }
        if !state.desired.valid() {
            return Err(invalid("mixer state has invalid settings"));
        }
        Ok(state.desired)
    }

    pub(super) fn save(&self, desired: &DesiredState) -> io::Result<Option<io::Error>> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent)?;
        let directory = File::open(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(
            temporary.as_file_mut(),
            &StateRef {
                version: STATE_VERSION,
                desired,
            },
        )
        .map_err(io::Error::other)?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.path).map_err(|error| error.error)?;
        // Rename has committed the new state. Report any subsequent durability
        // problem while still applying the committed settings in memory.
        Ok(directory.sync_all().err())
    }
}

fn invalid(message: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
