use std::{
    fs,
    io::{self, Write},
    os::unix::net::UnixStream,
};

use aquatunnel_daemon::{
    control::{Control, IpcServer, StateFile},
    dsp::{Block, Mixer, ParameterMailbox},
};
use aquatunnel_protocol::{
    Command, CommandError, Decoder, DesiredState, Device, DeviceKey, Direction, Message,
    Resolution, encode,
};

fn capture(id: u32) -> Device {
    Device {
        id,
        key: DeviceKey {
            node_name: "test.capture".into(),
            serial: Some("serial".into()),
        },
        direction: Direction::Capture,
        label: "Test capture".into(),
    }
}

#[test]
fn assignment_survives_replacement_ambiguity_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixer.json");
    let file = StateFile::new(path.clone());
    let desired = file.load().unwrap();
    let mut mailbox = ParameterMailbox::new(desired.parameters).unwrap();
    let (writer, _) = mailbox.split();
    let mut control = Control::new(file, desired, writer).unwrap();
    let original = capture(14);
    control.observe(vec![original.clone()]).unwrap();
    assert_eq!(
        control.command(Command::Assign {
            direction: Direction::Capture,
            slot: 1,
            device: Some(original.key.clone()),
        }),
        Message::Applied { revision: 2 }
    );
    assert_eq!(
        control.snapshot().microphones[1],
        Resolution::Resolved { id: 14 }
    );

    for i in 0..40 {
        control.observe(vec![]).unwrap();
        assert_eq!(control.snapshot().microphones[1], Resolution::Unavailable);
        let id = 100 + i;
        control
            .observe(vec![capture(id), capture(id + 100)])
            .unwrap();
        assert_eq!(control.snapshot().microphones[1], Resolution::Ambiguous);
        let mut unrelated = capture(id + 100);
        unrelated.key.serial = Some("different".into());
        control.observe(vec![unrelated, capture(id)]).unwrap();
        assert_eq!(
            control.snapshot().microphones[1],
            Resolution::Resolved { id }
        );
    }

    let mut parameters = control.snapshot().desired.parameters;
    parameters.virtual_mic.mute = true;
    parameters.microphones[1].sends[0] = true;
    assert!(matches!(
        control.command(Command::SetParameters { parameters }),
        Message::Applied { .. }
    ));
    let expected = control.snapshot().desired.clone();
    drop(control);
    let file = StateFile::new(path);
    let restored = file.load().unwrap();
    assert_eq!(restored, expected);
    let (writer, reader) = mailbox.split();
    let mut restarted = Control::new(file, restored, writer).unwrap();
    assert_eq!(restarted.snapshot().microphones[1], Resolution::Unavailable);
    restarted.observe(vec![capture(300)]).unwrap();
    assert_eq!(
        restarted.snapshot().microphones[1],
        Resolution::Resolved { id: 300 }
    );

    let mut mixer = Mixer::new(reader);
    let mut recording = [1.0];
    mixer
        .process(Block {
            frames: 1,
            rate: 48_000.try_into().unwrap(),
            microphones: [None, Some(&[0.5]), None],
            playback: [None; 2],
            virtual_mic: Some(&mut recording),
            outputs: [[None, None], [None, None], [None, None]],
        })
        .unwrap();
    assert_eq!(recording, [0.0]);
}

#[test]
fn invalid_commands_and_failed_save_preserve_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixer.json");
    fs::create_dir(&path).unwrap();
    let desired = DesiredState::default();
    let mut mailbox = ParameterMailbox::new(desired.parameters).unwrap();
    let (writer, _) = mailbox.split();
    let mut control = Control::new(StateFile::new(path), desired.clone(), writer).unwrap();

    let mut parameters = desired.parameters;
    parameters.playback.gain = 3.0;
    for (command, error) in [
        (
            Command::SetParameters { parameters },
            CommandError::InvalidParameters,
        ),
        (
            Command::Assign {
                direction: Direction::Capture,
                slot: 3,
                device: None,
            },
            CommandError::InvalidSlot,
        ),
        (
            Command::Assign {
                direction: Direction::Capture,
                slot: 0,
                device: Some(DeviceKey {
                    node_name: String::new(),
                    serial: None,
                }),
            },
            CommandError::InvalidDevice,
        ),
        (
            Command::Assign {
                direction: Direction::Capture,
                slot: 0,
                device: Some(capture(99).key),
            },
            CommandError::Persistence,
        ),
    ] {
        assert_eq!(control.command(command), Message::Error { error });
        assert_eq!(control.snapshot().revision, 0);
        assert_eq!(control.snapshot().desired, desired);
    }
}

#[test]
fn corrupt_and_unknown_state_are_reported_and_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixer.json");
    let state = StateFile::new(path.clone());
    let future =
        serde_json::json!({"version": 999, "desired": DesiredState::default()}).to_string();
    for contents in ["{ invalid", &future] {
        fs::write(&path, contents).unwrap();
        assert_eq!(state.load().unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
    }
}

#[test]
fn unix_listener_reconnects_and_rejects_duplicate_bind() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = match IpcServer::bind(dir.path()) {
        Ok(server) => server,
        Err(err)
            if err.kind() == io::ErrorKind::PermissionDenied
                && std::env::var_os("AQUATUNNEL_REQUIRE_SOCKET_TEST").is_none() =>
        {
            eprintln!("skipped pathname Unix listener: {err}");
            return;
        }
        Err(err) => panic!("bind: {err}"),
    };
    assert!(IpcServer::bind(dir.path()).is_err());
    let file = StateFile::new(dir.path().join("mixer.json"));
    let desired = file.load().unwrap();
    let mut mailbox = ParameterMailbox::new(desired.parameters).unwrap();
    let (writer, _) = mailbox.split();
    let mut control = Control::new(file, desired, writer).unwrap();

    let path = dir.path().join("aquatunnel/control.sock");
    for i in 0..16 {
        let mut client = UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut decoder = Decoder::default();
        server.poll(&mut control).unwrap();
        assert!(
            matches!(decoder.read::<Message>(&mut client).unwrap(), Some(Message::Snapshot { state }) if state.revision == i)
        );
        let command = Command::Assign {
            direction: Direction::Capture,
            slot: 0,
            device: Some(DeviceKey {
                node_name: format!("test.{i}"),
                serial: None,
            }),
        };
        client.write_all(&encode(&command).unwrap()).unwrap();
        server.poll(&mut control).unwrap();
        assert_eq!(
            decoder.read::<Message>(&mut client).unwrap(),
            Some(Message::Applied { revision: i + 1 })
        );
        assert!(
            matches!(decoder.read::<Message>(&mut client).unwrap(), Some(Message::Snapshot { state }) if state.revision == i + 1)
        );
        drop(client);
        server.poll(&mut control).unwrap();
    }
    drop(server);
    assert!(!path.exists());
    IpcServer::bind(dir.path()).unwrap();
}

#[test]
fn single_control_edits_preserve_unrelated_state_and_reject_invalid_targets() {
    use aquatunnel_protocol::{Edit, Strip};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixer.json");
    let file = StateFile::new(path.clone());
    let desired = file.load().unwrap();
    let mut mailbox = ParameterMailbox::new(desired.parameters).unwrap();
    let (writer, _) = mailbox.split();
    let mut control = Control::new(file, desired, writer).unwrap();
    let edits = [
        (Strip::VirtualMic, Edit::Mute { value: true }),
        (Strip::Output { slot: 1 }, Edit::Gain { value: 1.25 }),
        (
            Strip::VirtualMic,
            Edit::Send {
                output: 2,
                enabled: true,
            },
        ),
    ];
    for (target, edit) in edits {
        assert!(matches!(
            control.command(Command::Edit { target, edit }),
            Message::Applied { .. }
        ));
    }
    let settings = control.snapshot().desired.parameters;
    assert!(settings.virtual_mic.mute);
    assert_eq!(settings.virtual_mic.sends, [false, false, true]);
    assert_eq!(settings.outputs[1].gain, 1.25);
    for (target, edit, error) in [
        (
            Strip::Microphone { slot: 0 },
            Edit::Mono { value: true },
            CommandError::InvalidParameters,
        ),
        (
            Strip::VirtualMic,
            Edit::Send {
                output: 3,
                enabled: true,
            },
            CommandError::InvalidSlot,
        ),
        (
            Strip::Playback,
            Edit::Gain { value: f32::NAN },
            CommandError::InvalidParameters,
        ),
    ] {
        assert_eq!(
            control.command(Command::Edit { target, edit }),
            Message::Error { error }
        );
    }
    assert_eq!(control.snapshot().desired.parameters, settings);
    assert_eq!(StateFile::new(path).load().unwrap().parameters, settings);
}
