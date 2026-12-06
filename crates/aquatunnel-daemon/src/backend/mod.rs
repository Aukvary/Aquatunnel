//! PipeWire session management and service entry point.

mod filter;
mod graph;

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    env, io,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};

use aquatunnel_protocol::GraphStatus;
use pipewire::{
    context::ContextRc,
    core::Core,
    device::{Device, DeviceChangeMask, DeviceListener},
    loop_::{Signal, Timeout},
    main_loop::MainLoopRc,
    node::{Node, NodeChangeMask, NodeListener},
    properties::properties,
    proxy::{ProxyListener, ProxyT},
    types::ObjectType,
};

use crate::{
    control::{Control, IpcServer, StateFile},
    dsp::{Mixer, ParameterMailbox},
};
use graph::{Inventory, Links, Plan};

const TICK: Duration = Duration::from_millis(20);
const RETRY: Duration = Duration::from_secs(1);

/// Run the per-user daemon using the user's XDG directories.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = env_path("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR must be an absolute path")?;
    let state = env_path("XDG_STATE_HOME")
        .or_else(|| env_path("HOME").map(|home| home.join(".local/state")))
        .ok_or("cannot locate the user state directory")?;
    let mut ipc = IpcServer::bind(&runtime)?;
    let file = StateFile::new(state.join("aquatunnel/mixer.json"));
    let desired = file.load()?;
    let mut mailbox =
        ParameterMailbox::new(desired.parameters).map_err(|_| "invalid mixer settings")?;
    let (writer, reader) = mailbox.split();
    let mut control = Control::new(file, desired, writer).map_err(|_| "invalid mixer state")?;
    let mut mixer = Mixer::new(reader);

    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let stop = Rc::new(Cell::new(false));
    let interrupted = Rc::clone(&stop);
    let terminated = Rc::clone(&stop);
    let _int = main_loop
        .loop_()
        .add_signal_local(Signal::INT, move || interrupted.set(true));
    let _term = main_loop
        .loop_()
        .add_signal_local(Signal::TERM, move || terminated.set(true));

    while !stop.get() {
        let session = run_session(&main_loop, &stop, &mut ipc, &mut control, &mut mixer);
        control.observe(Vec::new())?;
        control.update_graph(GraphStatus::default(), [false; aquatunnel_protocol::SLOTS]);
        if let Err(err) = session {
            eprintln!("PipeWire session ended: {err}");
        }
        let until = Instant::now() + RETRY;
        while !stop.get() && Instant::now() < until {
            main_loop.loop_().iterate(Timeout::Finite(TICK));
            ipc.poll(&mut control)?;
        }
    }
    Ok(())
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn run_session(
    main_loop: &MainLoopRc,
    stop: &Cell<bool>,
    ipc: &mut IpcServer,
    control: &mut Control<'_>,
    mixer: &mut Mixer<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    let context = ContextRc::new(main_loop, None)?;
    let core = context.connect_rc(None)?;
    let disconnected = Rc::new(Cell::new(false));
    let core_failure = Rc::clone(&disconnected);
    let _core_events = core
        .add_listener_local()
        .error(move |id, _, code, message| {
            if id == pipewire::core::PW_ID_CORE {
                eprintln!("PipeWire core error {code}: {message}");
                core_failure.set(true);
            }
        })
        .register();

    let registry = core.get_registry_rc()?;
    let registry_weak = registry.downgrade();
    let watchers = Rc::new(RefCell::new(BTreeMap::new()));
    let removed_watchers = Rc::clone(&watchers);
    let dirty = Rc::new(Cell::new(true));
    let inventory = Rc::new(RefCell::new(Inventory::default()));
    let added = Rc::clone(&inventory);
    let removed = Rc::clone(&inventory);
    let added_dirty = Rc::clone(&dirty);
    let removed_dirty = Rc::clone(&dirty);
    let _registry_events = registry
        .add_listener_local()
        .global(move |global| {
            let Some(registry) = registry_weak.upgrade() else {
                return;
            };
            let id = global.id;
            let info_inventory = Rc::clone(&added);
            let info_dirty = Rc::clone(&added_dirty);
            let watch = match global.type_ {
                ObjectType::Node
                    if global.props.is_some_and(|properties| {
                        matches!(
                            properties.get("media.class"),
                            Some("Audio/Sink" | "Audio/Source" | "Audio/Source/Virtual")
                        ) && !matches!(
                            properties.get("node.name"),
                            Some(graph::SOURCE | graph::SINK)
                        )
                    }) =>
                {
                    registry.bind::<Node, _>(global).map(|node| {
                        let info = node
                            .add_listener_local()
                            .info(move |info| {
                                if info.change_mask().contains(NodeChangeMask::PROPS)
                                    && let Some(properties) = info.props()
                                {
                                    info_inventory.borrow_mut().update_node(id, properties);
                                    info_dirty.set(true);
                                }
                            })
                            .register();
                        GraphWatch::Node {
                            _listener: info,
                            _node: node,
                        }
                    })
                }
                ObjectType::Device => registry.bind::<Device, _>(global).map(|device| {
                    let info = device
                        .add_listener_local()
                        .info(move |info| {
                            if info.change_mask().contains(DeviceChangeMask::PROPS)
                                && let Some(properties) = info.props()
                            {
                                info_inventory.borrow_mut().update_device(id, properties);
                                info_dirty.set(true);
                            }
                        })
                        .register();
                    GraphWatch::Device {
                        _listener: info,
                        _device: device,
                    }
                }),
                ObjectType::Port => {
                    added.borrow_mut().insert(global);
                    added_dirty.set(true);
                    return;
                }
                _ => return,
            };
            match watch {
                Ok(watch) => {
                    watchers.borrow_mut().insert(id, watch);
                }
                Err(err) => eprintln!("cannot observe PipeWire object {id}: {err}"),
            }
        })
        .global_remove(move |id| {
            removed_watchers.borrow_mut().remove(&id);
            removed.borrow_mut().remove(id);
            removed_dirty.set(true);
        })
        .register();

    let sink = VirtualNode::create(&core, false, &disconnected)?;
    let source = VirtualNode::create(&core, true, &disconnected)?;
    let missed = AtomicU64::new(0);
    let filter = filter::Filter::connect(&core, mixer, &missed)?;
    let mut diagnostic_deadline = Instant::now() + RETRY;
    let mut reconcile_deadline = Instant::now();
    let mut links = Links::default();
    let mut plan = Plan::default();
    let mut seen_revision = None;
    while !stop.get() && !disconnected.get() {
        main_loop.loop_().iterate(Timeout::Finite(TICK));
        if stop.get() || disconnected.get() {
            break;
        }
        if let Some(err) = filter.error() {
            return Err(io::Error::other(err).into());
        }
        let changed = dirty.replace(false);
        if changed && let Err(err) = control.observe(inventory.borrow().devices()) {
            eprintln!("cannot publish PipeWire inventory: {err}");
        }
        let now = Instant::now();
        if changed
            || seen_revision != Some(control.snapshot().revision)
            || now >= reconcile_deadline
        {
            plan = Plan::new(
                &inventory.borrow(),
                control.snapshot(),
                filter.id(),
                sink.id.get(),
                source.id.get(),
            );
            links.reconcile(&core, &plan);
            reconcile_deadline = now + Duration::from_millis(250);
        }
        control.update_graph(links.status(&plan), plan.mono_sinks);
        seen_revision = Some(control.snapshot().revision);
        ipc.poll(control)?;
        if now >= diagnostic_deadline {
            let count = missed.swap(0, Relaxed);
            if count > 0 {
                eprintln!("PipeWire filter skipped {count} invalid cycles or overlapping buffers");
            }
            diagnostic_deadline = now + RETRY;
        }
    }
    Ok(())
}

// Keep each full-info listener alive until removal of its registry global.
// Drop the listener before its proxy.
enum GraphWatch {
    Node {
        _listener: NodeListener,
        _node: Node,
    },
    Device {
        _listener: DeviceListener,
        _device: Device,
    },
}

struct VirtualNode {
    id: Rc<Cell<Option<u32>>>,
    _events: ProxyListener,
    _node: Node,
}

impl VirtualNode {
    fn create(
        core: &Core,
        source: bool,
        disconnected: &Rc<Cell<bool>>,
    ) -> Result<Self, pipewire::Error> {
        let (name, description, class, position) = if source {
            (
                graph::SOURCE,
                "Aquatunnel Microphone",
                "Audio/Source/Virtual",
                "[ MONO ]",
            )
        } else {
            (
                graph::SINK,
                "Aquatunnel Playback",
                "Audio/Sink",
                "[ FL FR ]",
            )
        };
        let node = core.create_object::<Node>(
            "adapter",
            &properties! {
                "factory.name" => "support.null-audio-sink",
                "node.name" => name,
                "node.description" => description,
                "media.class" => class,
                "audio.position" => position,
                "audio.channels" => if source { "1" } else { "2" },
                "node.virtual" => "true",
                "node.autoconnect" => "false",
                "priority.session" => "0",
                "monitor.passthrough" => "true",
                // WirePlumber configures the advertised endpoint. Reconciliation
                // waits for its DSP ports to appear in the registry.
                "object.linger" => "false",
            },
        )?;
        let id = Rc::new(Cell::new(None));
        let bound = Rc::clone(&id);
        let removed = Rc::clone(disconnected);
        let rejected = Rc::clone(disconnected);
        let events = node
            .upcast_ref()
            .add_listener_local()
            .bound(move |global| bound.set(Some(global)))
            .removed(move || removed.set(true))
            .error(move |_, _, message| {
                eprintln!("PipeWire rejected {name}: {message}");
                rejected.set(true);
            })
            .register();
        Ok(Self {
            id,
            _events: events,
            _node: node,
        })
    }
}
