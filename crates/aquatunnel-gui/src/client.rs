use std::{
    env,
    io::{self, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use aquatunnel_protocol::{Command, Decoder, Message, encode};

use crate::palette::{self, Palette, Watcher};

pub const COMMAND_LIMIT: usize = 32;
const UPDATE_INTERVAL: Duration = Duration::from_millis(12);
const RECONNECT_INTERVAL: Duration = Duration::from_millis(350);
const PALETTE_INTERVAL: Duration = Duration::from_millis(250);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Request {
    pub session: u64,
    pub command: Command,
}

#[derive(Clone, Debug)]
pub enum Event {
    Response { session: u64, message: Message },
    Disconnected { session: u64 },
    Palette(Result<Palette, String>),
}

struct Session {
    stream: UnixStream,
    decoder: Decoder,
    started: Instant,
    ready: bool,
    outgoing: Option<(Vec<u8>, usize)>,
}

impl Session {
    fn connect(path: &PathBuf) -> io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            decoder: Decoder::default(),
            started: Instant::now(),
            ready: false,
            outgoing: None,
        })
    }

    fn send(&mut self, message: &Command) -> io::Result<()> {
        self.outgoing = Some((encode(message)?, 0));
        self.flush()
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some((frame, offset)) = &mut self.outgoing {
            while *offset < frame.len() {
                match self.stream.write(&frame[*offset..]) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(count) => *offset += count,
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => return Err(err),
                }
            }
            self.outgoing = None;
        }
        Ok(())
    }

    fn receive(&mut self) -> io::Result<Option<Message>> {
        match self.decoder.read::<Message>(&mut self.stream) {
            Ok(Some(message)) => {
                if !self.ready {
                    if !matches!(&message, Message::Snapshot { .. }) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "expected initial snapshot",
                        ));
                    }
                    self.ready = true;
                }
                Ok(Some(message))
            }
            Ok(None) => Err(io::ErrorKind::UnexpectedEof.into()),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if !self.ready && self.started.elapsed() >= HANDSHAKE_TIMEOUT {
                    Err(io::ErrorKind::TimedOut.into())
                } else {
                    Ok(None)
                }
            }
            Err(err) => Err(err),
        }
    }
}

pub fn serve(commands: Receiver<Request>, mut emit: impl FnMut(Event) -> bool) {
    let path = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("aquatunnel/control.sock"));
    let mut palette = palette::path().map(Watcher::new);
    if palette.is_none()
        && !emit(Event::Palette(Err(
            "Cannot locate the user configuration directory".into(),
        )))
    {
        return;
    }
    let mut palette_deadline = Instant::now();
    let mut reconnect_deadline = Instant::now();
    let mut generation = 0u64;
    let mut session = None;

    loop {
        let now = Instant::now();
        if now >= palette_deadline {
            palette_deadline = now + PALETTE_INTERVAL;
            if let Some(event) = palette.as_mut().and_then(Watcher::poll)
                && !emit(Event::Palette(event))
            {
                return;
            }
        }
        if session.is_none() && now >= reconnect_deadline {
            reconnect_deadline = now + RECONNECT_INTERVAL;
            if let Some(path) = &path
                && let Ok(connection) = Session::connect(path)
            {
                generation = generation.wrapping_add(1);
                session = Some(connection);
            }
        }

        let mut disconnected = false;
        if let Some(connection) = &mut session {
            for _ in 0..COMMAND_LIMIT {
                match connection.receive() {
                    Ok(Some(message)) => {
                        if !emit(Event::Response {
                            session: generation,
                            message,
                        }) {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if !disconnected {
                disconnected = connection.flush().is_err();
            }
        }

        if !disconnected
            && session
                .as_ref()
                .is_none_or(|connection| connection.outgoing.is_none())
        {
            match commands.try_recv() {
                Ok(request) => {
                    if let Some(connection) = &mut session
                        && connection.ready
                        && request.session == generation
                    {
                        disconnected = connection.send(&request.command).is_err();
                    }
                }
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => {}
            }
        }

        if disconnected {
            session = None;
            if !emit(Event::Disconnected {
                session: generation,
            }) {
                return;
            }
        }
        thread::sleep(UPDATE_INTERVAL);
    }
}
