use std::{
    collections::VecDeque,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    rc::Rc,
};

use aquatunnel_protocol::{Command, Decoder, Message, encode};

use super::Control;

const MAX_CLIENTS: usize = 8;
const MAX_PENDING: usize = 4;
type Frame = Rc<[u8]>;

/// Single-threaded endpoint for the private mixer protocol.
pub struct IpcServer {
    listener: UnixListener,
    path: PathBuf,
    _lock: File,
    clients: Vec<Client<UnixStream>>,
}

impl IpcServer {
    /// Bind `aquatunnel/control.sock` inside the supplied user runtime directory.
    pub fn bind(runtime_dir: &Path) -> io::Result<Self> {
        let directory = runtime_dir.join("aquatunnel");
        match DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        let metadata = directory.symlink_metadata()?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "IPC directory must be private",
            ));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(directory.join("control.lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        let path = directory.join("control.sock");
        match path.symlink_metadata() {
            Ok(metadata) if metadata.file_type().is_socket() => fs::remove_file(&path)?,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "IPC path is not a socket",
                ));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        let listener = UnixListener::bind(&path)?;
        let server = Self {
            listener,
            path,
            _lock: lock,
            clients: Vec::new(),
        };
        server.listener.set_nonblocking(true)?;
        Ok(server)
    }

    /// Accept pending clients, process at most one command per client, and
    /// send the latest snapshot to clients whose view has changed.
    pub fn poll(&mut self, control: &mut Control<'_>) -> io::Result<()> {
        for _ in 0..MAX_CLIENTS {
            let stream = match self.listener.accept() {
                Ok((stream, _)) => stream,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if self.clients.len() < MAX_CLIENTS {
                stream.set_nonblocking(true)?;
                let mut client = Client::new(stream);
                client.snapshot(
                    control.snapshot().revision,
                    encode(&control.snapshot_message())?.into(),
                )?;
                self.clients.push(client);
            }
        }

        self.clients
            .retain_mut(|client| client.command(control).unwrap_or(false));
        let revision = control.snapshot().revision;
        let snapshot: Option<Frame> = if self
            .clients
            .iter()
            .any(|client| client.revision != revision)
        {
            Some(encode(&control.snapshot_message())?.into())
        } else {
            None
        };
        self.clients.retain_mut(|client| {
            if let Some(frame) = &snapshot
                && client.revision != revision
                && client.snapshot(revision, Rc::clone(frame)).is_err()
            {
                return false;
            }
            client.flush().is_ok()
        });
        Ok(())
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_file(&self.path)
            && err.kind() != io::ErrorKind::NotFound
        {
            eprintln!("cannot remove IPC socket: {err}");
        }
    }
}

struct Client<Stream> {
    stream: Stream,
    decoder: Decoder,
    pending: VecDeque<Frame>,
    written: usize,
    revision: u64,
}

impl<Stream: Read + Write> Client<Stream> {
    fn new(stream: Stream) -> Self {
        Self {
            stream,
            decoder: Decoder::default(),
            pending: VecDeque::new(),
            written: 0,
            revision: 0,
        }
    }

    fn enqueue(&mut self, frame: Frame) -> io::Result<()> {
        if self.pending.len() == MAX_PENDING {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "IPC client is too slow",
            ));
        }
        self.pending.push_back(frame);
        Ok(())
    }

    fn snapshot(&mut self, revision: u64, frame: Frame) -> io::Result<()> {
        self.enqueue(frame)?;
        self.revision = revision;
        Ok(())
    }

    fn command(&mut self, control: &mut Control<'_>) -> io::Result<bool> {
        self.flush()?;
        let command = match self.decoder.read::<Command>(&mut self.stream) {
            Ok(Some(command)) => command,
            Ok(None) => return Ok(false),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(true),
            Err(err) => return Err(err),
        };
        let response = control.command(command);
        let frame = encode(&response)?.into();
        if let Message::Snapshot { state } = response {
            self.snapshot(state.revision, frame)?;
        } else {
            self.enqueue(frame)?;
        }
        Ok(true)
    }

    fn flush(&mut self) -> io::Result<()> {
        while let Some(frame) = self.pending.front() {
            match self.stream.write(&frame[self.written..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(size) => self.written += size,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(err) => return Err(err),
            }
            if self.written == frame.len() {
                self.pending.pop_front();
                self.written = 0;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use aquatunnel_protocol::{CommandError, Direction};
    use std::io::Cursor;

    use super::*;
    use crate::{control::StateFile, dsp::ParameterMailbox};

    #[derive(Default)]
    struct MemoryStream {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
        closed: bool,
    }

    impl Read for MemoryStream {
        fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
            match self.input.read(data)? {
                0 if !self.closed => Err(io::ErrorKind::WouldBlock.into()),
                read => Ok(read),
            }
        }
    }

    impl Write for MemoryStream {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            // Exercise the same partial-write path as a nonblocking socket.
            self.output.write(&data[..data.len().min(3)])
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn client_handles_fragmented_commands_and_eof() {
        let directory = tempfile::tempdir().unwrap();
        let file = StateFile::new(directory.path().join("mixer.json"));
        let desired = file.load().unwrap();
        let mut mailbox = ParameterMailbox::new(desired.parameters).unwrap();
        let (writer, _) = mailbox.split();
        let mut control = Control::new(file, desired, writer).unwrap();
        let mut client = Client::new(MemoryStream::default());
        let mut decoder = Decoder::default();

        let invalid = encode(&Command::Assign {
            direction: Direction::Capture,
            slot: 10,
            device: None,
        })
        .unwrap();
        client
            .stream
            .input
            .get_mut()
            .extend_from_slice(&invalid[..2]);
        assert!(client.command(&mut control).unwrap());
        assert!(client.pending.is_empty());

        client
            .stream
            .input
            .get_mut()
            .extend_from_slice(&invalid[2..]);
        assert!(client.command(&mut control).unwrap());
        client.flush().unwrap();
        assert_eq!(
            decoder
                .read::<Message>(&mut std::mem::take(&mut client.stream.output).as_slice())
                .unwrap(),
            Some(Message::Error {
                error: CommandError::InvalidSlot
            })
        );

        client
            .stream
            .input
            .get_mut()
            .extend(encode(&Command::Snapshot {}).unwrap());
        assert!(client.command(&mut control).unwrap());
        client.flush().unwrap();
        assert_eq!(
            decoder
                .read::<Message>(&mut std::mem::take(&mut client.stream.output).as_slice())
                .unwrap(),
            Some(control.snapshot_message())
        );
        client.stream.closed = true;
        assert!(!client.command(&mut control).unwrap());
    }
}
