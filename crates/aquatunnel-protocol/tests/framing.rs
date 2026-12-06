use std::io::{self, Read};

use aquatunnel_protocol::{Command, Decoder, MAX_PAYLOAD, encode};

#[test]
fn fragmented_and_consecutive_frames() {
    struct Fragmented<'a> {
        data: &'a [u8],
        blocked: bool,
    }

    impl Read for Fragmented<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.blocked = !self.blocked;
            if self.blocked {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.data.read(&mut buf[..1])
        }
    }

    let frame = encode(&Command::Snapshot {}).unwrap();
    let data = [frame.as_slice(), frame.as_slice()].concat();
    let mut stream = Fragmented {
        data: &data,
        blocked: false,
    };
    let mut decoder = Decoder::default();
    let mut messages = Vec::new();
    loop {
        match decoder.read::<Command>(&mut stream) {
            Ok(Some(command)) => messages.push(command),
            Ok(None) => break,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
            Err(err) => panic!("{err}"),
        }
    }
    assert_eq!(messages, [Command::Snapshot {}, Command::Snapshot {}]);
}

#[test]
fn invalid_lengths_truncation_and_invalid_commands() {
    for size in [0, MAX_PAYLOAD as u32 + 1, u32::MAX] {
        let header = size.to_be_bytes();
        let err = Decoder::default()
            .read::<Command>(&mut &header[..])
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    let frame = encode(&Command::Snapshot {}).unwrap();
    for size in [1, 3, 4, frame.len() - 1] {
        let err = Decoder::default()
            .read::<Command>(&mut &frame[..size])
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    for invalid in [
        serde_json::json!({"command": "invented"}),
        serde_json::json!({"command": "assign", "direction": "capture", "slot": 0}),
        serde_json::json!({"command": "snapshot", "extra": true}),
        serde_json::json!({"command": "assign", "direction": "capture", "slot": -1, "device": null}),
    ] {
        let frame = encode(&invalid).unwrap();
        let err = Decoder::default()
            .read::<Command>(&mut frame.as_slice())
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
    assert!(encode(&"a".repeat(MAX_PAYLOAD)).is_err());
}
