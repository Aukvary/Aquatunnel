"""Exercise the daemon with test-only endpoints in a private PipeWire session."""

from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import time

# Load the Stage 1 signal generator without shadowing the Python signal module.
spec = spec_from_file_location("aquatunnel_signals", Path(__file__).resolve().parents[1] / "pipewire/signal.py")
signals = module_from_spec(spec)
spec.loader.exec_module(signals)

WORK = Path(sys.argv[1])
RATE = int(sys.argv[2])
DAEMON = sys.argv[3]
SUSTAINED = int(os.environ.get("AQUATUNNEL_SUSTAINED_SECONDS", "15"))
if not 5 <= SUSTAINED <= 60:
    raise SystemExit("AQUATUNNEL_SUSTAINED_SECONDS must be between 5 and 60")
RUNTIME = WORK / "runtime"
MICROPHONE = "aquatunnel-microphone"
PLAYBACK = "aquatunnel-playback"
FILTER = "aquatunnel-mixer"
SOURCES = ("test-mic-a", "test-mic-b", "test-mic-c")
OUTPUTS = ("test-out-a", "test-out-b", "test-out-c")
CHILDREN = []


def cmd(*args):
    return subprocess.check_output(args, text=True, timeout=7).strip()


def start(name, *args, capture=None):
    with open(capture or WORK / f"{name}.log", "wb") as output:
        with open(WORK / f"{name}.err", "wb") as errors:
            child = subprocess.Popen(args, stdout=output, stderr=errors)
    CHILDREN.append(child)
    return child


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(3)


def until(label, probe, seconds=12):
    deadline = time.monotonic() + seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            value = probe()
            if value:
                return value
        except (OSError, EOFError, subprocess.CalledProcessError) as error:
            last_error = error
        time.sleep(0.1)
    try:
        graph_dump("timeout-graph")
    except (OSError, EOFError, subprocess.SubprocessError):
        pass
    try:
        (WORK / "timeout-ipc.json").write_text(json.dumps(snapshot(), indent=2))
    except (OSError, EOFError):
        pass
    raise RuntimeError(f"timeout waiting for {label}, last error: {last_error}")


def read_exact(connection, size):
    data = bytearray()
    while len(data) < size:
        fragment = connection.recv(size - len(data))
        if not fragment:
            raise EOFError("daemon closed IPC")
        data.extend(fragment)
    return data


def receive(connection):
    size, = struct.unpack(">I", read_exact(connection, 4))
    if not 0 < size <= 65536:
        raise RuntimeError(f"invalid IPC frame size {size}")
    return json.loads(read_exact(connection, size))


def connect():
    connection = socket.socket(socket.AF_UNIX)
    connection.settimeout(2)
    try:
        connection.connect(str(RUNTIME / "aquatunnel/control.sock"))
        return connection
    except BaseException:
        connection.close()
        raise


def snapshot():
    with connect() as connection:
        reply = receive(connection)
        assert reply["message"] == "snapshot", reply
        return reply["state"]


def send(connection, command):
    data = json.dumps(command).encode()
    connection.sendall(struct.pack(">I", len(data)) + data)
    while True:
        reply = receive(connection)
        if reply["message"] != "snapshot":
            return reply


def assign(direction, slot, key):
    with connect() as connection:
        receive(connection)
        reply = send(connection, {
            "command": "assign", "direction": direction, "slot": slot, "device": key,
        })
        assert reply["message"] == "applied", reply


def ready(outputs=3):
    state = snapshot()
    graph = state["graph"]
    return state if (
        graph["virtual_endpoints"] == "linked"
        and graph["microphones"] == ["linked"] * 3
        and graph["outputs"].count("linked") == outputs
    ) else None


def pulse_sink(name, channels=2):
    mapping = "mono" if channels == 1 else "front-left,front-right"
    return cmd("pactl", "load-module", "module-null-sink", f"sink_name={name}",
               f"channels={channels}", f"channel_map={mapping}", f"rate={RATE}",
               "sink_properties=node.virtual=false")


def start_server(suffix):
    pipewire = start(f"pipewire-{suffix}", "pipewire")
    until("PipeWire socket", lambda: (RUNTIME / "pipewire-0").is_socket())
    wireplumber = start(f"wireplumber-{suffix}", "wireplumber", "--profile=policy")
    pulse = start(f"pulse-{suffix}", "pipewire-pulse")
    until("PulseAudio socket", lambda: (RUNTIME / "pulse/native").is_socket())
    until("PulseAudio server", lambda: cmd("pactl", "info"))
    return pipewire, wireplumber, pulse


def graph_dump(label):
    output = cmd("pw-dump")
    (WORK / f"{label}.json").write_text(output)
    return json.loads(output)


def serials(graph):
    return {
        props["node.name"]: props["object.serial"]
        for obj in graph if obj["type"] == "PipeWire:Interface:Node"
        for props in [obj["info"]["props"]]
        if "node.name" in props and "object.serial" in props
    }


def filter_links(graph):
    mixer_id = next(obj["id"] for obj in graph if obj["type"] == "PipeWire:Interface:Node"
                    and obj["info"]["props"]["node.name"] == FILTER)
    related = [obj["info"] for obj in graph if obj["type"] == "PipeWire:Interface:Link"
               and mixer_id in (obj["info"]["input-node-id"], obj["info"]["output-node-id"])]
    ports = {(link["output-port-id"], link["input-port-id"]) for link in related}
    assert len(ports) == len(related), f"duplicate links at mixer: {related}"
    return len(related)


def setup_audio():
    pulse_sink("test-feeder", 1)
    modules = [pulse_sink(name) for name in OUTPUTS]

    def feed_ports():
        graph = graph_dump("feed-ports")
        names = {
            obj["id"]: obj["info"]["props"].get("node.name")
            for obj in graph if obj["type"] == "PipeWire:Interface:Node"
        }
        ports = [
            (obj["id"], names.get(obj["info"]["props"].get("node.id")), obj["info"]["direction"])
            for obj in graph if obj["type"] == "PipeWire:Interface:Port"
        ]

        def only_port(name, direction):
            matches = [pid for pid, node, side in ports if node == name and side == direction]
            return matches[0] if len(matches) == 1 else None

        feeder = only_port("test-feeder", "output")
        microphones = [only_port(name, "input") for name in SOURCES]
        if feeder is not None and all(port is not None for port in microphones):
            return feeder, microphones[0]
        return None

    feeder, microphone = until("mono capture feed ports (see feed-ports.json)", feed_ports)
    cmd("pw-link", "-w", str(feeder), str(microphone))
    return modules


def available():
    state = snapshot()
    names = {device["key"]["node_name"]: device["key"] for device in state["devices"]}
    return names if all(name in names for name in (*SOURCES, *OUTPUTS)) else None


def observe_round(label, daemon, phase):
    prefix = WORK / f"{label}-{phase}"
    graph_dump(f"{label}-{phase}-streams")
    prefix.with_suffix(".status").write_text(Path(f"/proc/{daemon.pid}/status").read_text())
    prefix.with_suffix(".top").write_text(cmd("pw-top", "-b", "-n", "2"))


def audio_round(label, seconds, daemon, change_parameters=False):
    recorders = []
    for device, channels, name in [(MICROPHONE, 1, "source"), *(
        (f"{device}.monitor", 2, f"out-{slot}") for slot, device in enumerate(OUTPUTS)
    )]:
        path = WORK / f"{label}-{name}.raw"
        recorders.append(start(f"{label}-{name}", "parec", "--raw",
                               f"--device={device}", f"--rate={RATE}", "--format=s16le",
                               f"--channels={channels}", "--latency-msec=50", capture=path))
    players = [
        start(f"{label}-mic", "paplay", "--device=test-feeder", WORK / "mic.wav"),
        start(f"{label}-playback", "paplay", f"--device={PLAYBACK}", WORK / "playback.wav"),
    ]
    stop_at = time.monotonic() + seconds
    time.sleep(0.8)
    observe_round(label, daemon, "before")
    until(f"{label} routes after audio client attachment", ready)
    # Drop and reconnect control clients while the audio clients keep their streams.
    revision = snapshot()["revision"]
    for _ in range(12):
        state = snapshot()
        assert state["revision"] >= revision, state
        revision = state["revision"]
    until(f"{label} routes after IPC reconnects", ready)
    if change_parameters:
        original = snapshot()["desired"]["parameters"]
        parameters = json.loads(json.dumps(original))
        for change in range(16):
            with connect() as connection:
                receive(connection)
                parameters["microphones"][2]["gate_threshold"] = (change + 1) / 32
                reply = send(connection, {"command": "set_parameters", "parameters": parameters})
                assert reply["message"] == "applied", reply
        with connect() as connection:
            receive(connection)
            reply = send(connection, {"command": "set_parameters", "parameters": original})
            assert reply["message"] == "applied", reply
    time.sleep(max(0, stop_at - time.monotonic() - 2))
    observe_round(label, daemon, "after")
    for recorder in recorders:
        stop(recorder)
    for player in players:
        stop(player)
    signals.check_capture(WORK, f"{label}-source", ((500,),), RATE)
    for slot in range(3):
        signals.check_capture(WORK, f"{label}-out-{slot}", ((500, 700), (500, 900)), RATE)


def main():
    config = WORK / "config/pipewire/pipewire.conf.d"
    config.mkdir(parents=True)
    capture_nodes = "\n".join(f"""
        {{ factory = adapter
           args = {{
               factory.name = support.null-audio-sink
               node.name = {name}
               media.class = Audio/Source/Virtual
               node.virtual = false
               item.features.no-format = true
               priority.session = 0
               audio.position = [ MONO ]
               monitor.passthrough = true
               adapter.auto-port-config = {{ mode = dsp monitor = true position = preserve }}
           }}
        }}""" for name in SOURCES)
    (config / "90-aquatunnel-test.conf").write_text(f"""
    context.properties = {{
        default.clock.rate = {RATE}
        default.clock.allowed-rates = [ {RATE} ]
        default.clock.quantum = 256
        module.rt = false
        module.jackdbus-detect = false
    }}
    context.objects = [ {capture_nodes} ]
    """)
    signals.generate(WORK, RATE, seconds=SUSTAINED + 8)
    server = start_server("initial")
    modules = setup_audio()
    daemon = start("daemon", DAEMON)
    until("virtual sink", lambda: PLAYBACK in cmd("pactl", "list", "short", "sinks"))
    until("virtual source", lambda: MICROPHONE in cmd("pactl", "list", "short", "sources"))
    devices = until("physical test devices", available)
    for direction, names in [("capture", SOURCES), ("playback", OUTPUTS)]:
        for slot, name in enumerate(names):
            assign(direction, slot, devices[name])
    with connect() as client:
        state = receive(client)["state"]
        parameters = state["desired"]["parameters"]
        parameters["virtual_mic"]["sends"] = [True] * 3
        assert send(client, {"command": "set_parameters", "parameters": parameters})["message"] == "applied"
        rejected = send(client, {
            "command": "assign", "direction": "playback", "slot": 3, "device": None,
        })
        assert rejected == {"message": "error", "error": "invalid_slot"}, rejected
    initial = until("all audio links", ready)
    desired = initial["desired"]
    expected_links = 12
    before = graph_dump("initial")
    before_serials = serials(before)
    assert filter_links(before) == expected_links
    audio_round("initial", SUSTAINED, daemon, change_parameters=True)

    for i in range(4):
        cmd("pactl", "unload-module", modules[1])
        until("removed physical output", lambda: ready(outputs=2))
        detached = graph_dump(f"detached-{i}")
        assert filter_links(detached) == expected_links - 2
        assert OUTPUTS[1] not in serials(detached)
        modules[1] = pulse_sink(OUTPUTS[1])
        until("restored output links", ready)
        restored = graph_dump(f"restored-{i}")
        assert filter_links(restored) == expected_links
        restored_serials = serials(restored)
        assert restored_serials[OUTPUTS[1]] != before_serials[OUTPUTS[1]]
        assert all(restored_serials[name] == before_serials[name] for name in (MICROPHONE, PLAYBACK, FILTER))
        before_serials = restored_serials

    audio_round("restored", 5, daemon)
    stop(daemon)
    until("daemon removed its audio objects", lambda: all(
        name not in serials(graph_dump("stopped")) for name in (MICROPHONE, PLAYBACK, FILTER)))
    daemon = start("daemon-restarted", DAEMON)
    state = until("daemon restored persisted routes", ready)
    assert state["desired"] == desired
    assert filter_links(graph_dump("daemon-restarted")) == expected_links

    for child in reversed(server):
        stop(child)
    until("daemon detected PipeWire disconnect", lambda: not snapshot()["graph"]["online"])
    start_server("restarted")
    setup_audio()
    state = until("same daemon recovered after PipeWire restart", ready)
    assert daemon.poll() is None
    assert state["desired"] == desired
    assert filter_links(graph_dump("pipewire-restarted")) == expected_links
    audio_round("pipewire-restarted", 5, daemon)
    print(f"Stage 3 graph, audio, IPC and restart checks passed at {RATE} Hz", flush=True)


def terminated(_number, _frame):
    raise SystemExit(1)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminated)
    try:
        main()
    finally:
        for process in reversed(CHILDREN):
            stop(process)
