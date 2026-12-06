use std::io;

use serde::{Serialize, de::DeserializeOwned};

/// Maximum JSON payload size, excluding the four-byte big-endian prefix.
pub const MAX_PAYLOAD: usize = 64 * 1024;

/// Encode one length-delimited JSON message.
pub fn encode(message: &impl Serialize) -> io::Result<Vec<u8>> {
    // Limit serialization itself so oversized messages cannot build an
    // unbounded intermediate buffer.
    struct Frame(Vec<u8>);
    impl io::Write for Frame {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > MAX_PAYLOAD + 4 - self.0.len() {
                return Err(invalid_frame());
            }
            self.0.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut frame = Frame(vec![0; 4]);
    serde_json::to_writer(&mut frame, message).map_err(io::Error::other)?;
    let len = (frame.0.len() - 4) as u32;
    frame.0[..4].copy_from_slice(&len.to_be_bytes());
    Ok(frame.0)
}

/// Resumable frame decoder for a blocking or nonblocking stream.
#[derive(Default)]
pub struct Decoder {
    header: [u8; 4],
    header_read: usize,
    payload: Vec<u8>,
    payload_read: usize,
}

impl Decoder {
    /// Read one message. Preserve partial data on WouldBlock.
    ///
    /// A framing or JSON error requires closing this stream. A clean EOF
    /// between frames returns None.
    pub fn read<T: DeserializeOwned>(
        &mut self,
        input: &mut impl io::Read,
    ) -> io::Result<Option<T>> {
        while self.header_read < 4 {
            match input.read(&mut self.header[self.header_read..]) {
                Ok(0) if self.header_read == 0 => return Ok(None),
                Ok(0) => return Err(truncated()),
                Ok(size) => self.header_read += size,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        let len = u32::from_be_bytes(self.header) as usize;
        if !(1..=MAX_PAYLOAD).contains(&len) {
            return Err(invalid_frame());
        }
        self.payload.resize(len, 0);
        while self.payload_read < len {
            match input.read(&mut self.payload[self.payload_read..]) {
                Ok(0) => return Err(truncated()),
                Ok(size) => self.payload_read += size,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
        let message = serde_json::from_slice(&self.payload)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        self.header_read = 0;
        self.payload_read = 0;
        Ok(Some(message))
    }
}

fn invalid_frame() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid IPC frame length")
}

fn truncated() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "truncated IPC frame")
}
