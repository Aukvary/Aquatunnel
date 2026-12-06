use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use aquatunnel_protocol::{Device, DeviceKey, Direction, Resolution, SLOTS, Snapshot};
use pipewire::{
    core::Core,
    link::{Link, LinkListener, LinkState},
    properties::properties,
    proxy::{ProxyListener, ProxyT},
    registry::GlobalObject,
    spa::utils::dict::DictRef,
    types::ObjectType,
};

use super::filter;

pub(super) const SINK: &str = "aquatunnel-playback";
pub(super) const SOURCE: &str = "aquatunnel-microphone";

#[derive(Default)]
pub(super) struct Inventory {
    nodes: BTreeMap<u32, Endpoint>,
    ports: BTreeMap<u32, Port>,
    serials: BTreeMap<u32, String>,
}

struct Endpoint {
    name: String,
    label: String,
    direction: Direction,
    device: Option<u32>,
    serial: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Address {
    node: u32,
    port: u32,
}

struct Port {
    address: Address,
    name: String,
    channel: String,
    output: bool,
    monitor: bool,
}

impl Inventory {
    pub(super) fn insert(&mut self, global: &GlobalObject<&DictRef>) {
        let Some(properties) = global.props else {
            return;
        };
        if global.type_ == ObjectType::Port {
            let Some(node) = properties.get("node.id").and_then(|id| id.parse().ok()) else {
                return;
            };
            let Some(name) = properties.get("port.name") else {
                return;
            };
            let Some(direction @ ("in" | "out")) = properties.get("port.direction") else {
                return;
            };
            self.ports.insert(
                global.id,
                Port {
                    address: Address {
                        node,
                        port: global.id,
                    },
                    name: name.into(),
                    channel: properties.get("audio.channel").unwrap_or("").into(),
                    output: direction == "out",
                    monitor: properties.get("port.monitor") == Some("true")
                        || name.starts_with("monitor_"),
                },
            );
        }
    }

    pub(super) fn update_node(&mut self, id: u32, properties: &DictRef) {
        let (Some(name), Some(class)) =
            (properties.get("node.name"), properties.get("media.class"))
        else {
            return;
        };
        self.nodes.remove(&id);
        if [SINK, SOURCE, filter::NAME].contains(&name)
            || properties.get("node.virtual") == Some("true")
        {
            return;
        }
        let direction = match class {
            "Audio/Source" => Direction::Capture,
            "Audio/Source/Virtual" if properties.get("node.virtual") == Some("false") => {
                Direction::Capture
            }
            "Audio/Sink" => Direction::Playback,
            _ => return,
        };
        self.nodes.insert(
            id,
            Endpoint {
                name: name.into(),
                label: properties.get("node.description").unwrap_or(name).into(),
                direction,
                device: properties.get("device.id").and_then(|id| id.parse().ok()),
                serial: properties.get("device.serial").map(str::to_owned),
            },
        );
    }

    pub(super) fn update_device(&mut self, id: u32, properties: &DictRef) {
        if let Some(serial) = properties.get("device.serial") {
            self.serials.insert(id, serial.into());
        } else {
            self.serials.remove(&id);
        }
    }

    pub(super) fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.ports.remove(&id);
        self.serials.remove(&id);
    }

    pub(super) fn devices(&self) -> Vec<Device> {
        self.nodes
            .iter()
            .filter_map(|(&id, node)| {
                let key = DeviceKey {
                    node_name: node.name.clone(),
                    serial: node
                        .serial
                        .clone()
                        .or_else(|| node.device.and_then(|id| self.serials.get(&id)).cloned()),
                };
                key.valid().then(|| Device {
                    id,
                    key,
                    direction: node.direction,
                    label: node.label.chars().take(128).collect(),
                })
            })
            .collect()
    }

    fn named(&self, node: Option<u32>, name: &str, output: bool) -> Option<Address> {
        self.ports
            .values()
            .find(|port| {
                Some(port.address.node) == node && port.name == name && port.output == output
            })
            .map(|port| port.address)
    }

    fn audio_ports(&self, id: u32, output: bool) -> impl Iterator<Item = &Port> + Clone {
        self.ports
            .values()
            .filter(move |port| port.address.node == id && port.output == output)
    }

    fn capture(&self, id: u32) -> Option<Address> {
        let outputs = self.audio_ports(id, true);
        // Adapter-backed sources can expose their capture output as a monitor.
        // Prefer normal ports when the source provides both kinds.
        let has_capture = outputs.clone().any(|port| !port.monitor);
        let ports = outputs.filter(|port| !has_capture || !port.monitor);
        ports
            .clone()
            .find(|port| port.channel == "MONO")
            .or_else(|| ports.clone().find(|port| port.channel == "FL"))
            .or_else(|| ports.clone().next())
            .map(|port| port.address)
    }

    fn playback(&self, id: u32) -> [Option<Address>; 2] {
        let mut ports = self.audio_ports(id, false);
        let Some(first) = ports.next() else {
            return [None; 2];
        };
        let Some(second) = ports.next() else {
            return [Some(first.address); 2];
        };
        let left = self
            .audio_ports(id, false)
            .find(|port| port.channel == "FL")
            .unwrap_or(first);
        let right = self
            .audio_ports(id, false)
            .find(|port| port.channel == "FR" && port.address != left.address)
            .or_else(|| {
                [first, second]
                    .into_iter()
                    .find(|port| port.address != left.address)
            })
            .unwrap_or(second);
        [Some(left.address), Some(right.address)]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Route {
    source: Address,
    destination: Address,
}

#[derive(Default)]
pub(super) struct Plan {
    fixed: Vec<Route>,
    capture: [Vec<Route>; SLOTS],
    playback: [Vec<Route>; SLOTS],
    pub(super) mono_sinks: [bool; SLOTS],
}

impl Plan {
    pub(super) fn new(
        graph: &Inventory,
        snapshot: &Snapshot,
        mixer: Option<u32>,
        sink: Option<u32>,
        source: Option<u32>,
    ) -> Self {
        let route = |source, destination| {
            Some(Route {
                source: source?,
                destination: destination?,
            })
        };
        let mut plan = Self::default();
        for (src, dst) in ["monitor_FL", "monitor_FR"]
            .into_iter()
            .zip(filter::PLAYBACK)
        {
            plan.fixed.extend(route(
                graph.named(sink, src, true),
                graph.named(mixer, dst, false),
            ));
        }
        plan.fixed.extend(route(
            graph.named(mixer, filter::RECORDING, true),
            graph.named(source, "input_MONO", false),
        ));
        for (slot, &port) in filter::CAPTURE.iter().enumerate() {
            if let Resolution::Resolved { id } = snapshot.microphones[slot] {
                plan.capture[slot]
                    .extend(route(graph.capture(id), graph.named(mixer, port, false)));
            }
        }
        for (slot, names) in filter::OUTPUTS.iter().enumerate() {
            if let Resolution::Resolved { id } = snapshot.outputs[slot] {
                let destinations = graph.playback(id);
                plan.mono_sinks[slot] =
                    destinations[0].is_some() && destinations[0] == destinations[1];
                let channels = if plan.mono_sinks[slot] { 1 } else { 2 };
                for (port, destination) in names.iter().zip(destinations).take(channels) {
                    plan.playback[slot].extend(route(graph.named(mixer, port, true), destination));
                }
            }
        }
        plan
    }

    fn routes(&self) -> impl Iterator<Item = Route> + '_ {
        self.fixed
            .iter()
            .chain(self.capture.iter().flatten())
            .chain(self.playback.iter().flatten())
            .copied()
    }
}

#[derive(Default)]
pub(super) struct Links {
    owned: BTreeMap<Route, OwnedLink>,
    failed: BTreeSet<Route>,
}

struct OwnedLink {
    _info: LinkListener,
    _events: ProxyListener,
    _link: Link,
    state: Rc<Cell<LinkStatus>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkStatus {
    Pending,
    Connected,
    Removed,
    Error,
}

impl Links {
    pub(super) fn reconcile(&mut self, core: &Core, plan: &Plan) {
        let wanted: BTreeSet<_> = plan.routes().collect();
        self.owned.retain(|route, link| {
            wanted.contains(route) && link.state.get() != LinkStatus::Removed
        });
        self.failed.retain(|route| wanted.contains(route));
        for route in wanted {
            if self.failed.contains(&route) || self.owned.contains_key(&route) {
                continue;
            }
            match OwnedLink::create(core, route) {
                Ok(link) => {
                    self.owned.insert(route, link);
                }
                Err(err) => {
                    self.failed.insert(route);
                    eprintln!(
                        "cannot create PipeWire link {} → {}: {err}",
                        route.source.port, route.destination.port
                    );
                }
            }
        }
    }

    pub(super) fn status(&self, plan: &Plan) -> aquatunnel_protocol::GraphStatus {
        use aquatunnel_protocol::{GraphStatus, RouteStatus};
        let status = |routes: &[Route], expected| {
            if routes.iter().any(|route| {
                self.failed.contains(route)
                    || self
                        .owned
                        .get(route)
                        .is_some_and(|link| link.state.get() == LinkStatus::Error)
            }) {
                RouteStatus::Error
            } else if routes.len() == expected
                && routes.iter().all(|route| {
                    self.owned
                        .get(route)
                        .is_some_and(|link| link.state.get() == LinkStatus::Connected)
                })
            {
                RouteStatus::Linked
            } else {
                RouteStatus::Unlinked
            }
        };
        GraphStatus {
            online: true,
            virtual_endpoints: status(&plan.fixed, 3),
            microphones: std::array::from_fn(|slot| status(&plan.capture[slot], 1)),
            outputs: std::array::from_fn(|slot| {
                status(
                    &plan.playback[slot],
                    if plan.mono_sinks[slot] { 1 } else { 2 },
                )
            }),
        }
    }
}

impl OwnedLink {
    fn create(core: &Core, route: Route) -> Result<Self, pipewire::Error> {
        let link = core.create_object::<Link>(
            "link-factory",
            &properties! {
                "link.output.node" => route.source.node.to_string(),
                "link.output.port" => route.source.port.to_string(),
                "link.input.node" => route.destination.node.to_string(),
                "link.input.port" => route.destination.port.to_string(),
                "object.linger" => "false",
            },
        )?;
        let state = Rc::new(Cell::new(LinkStatus::Pending));
        let removed = Rc::clone(&state);
        let error = Rc::clone(&state);
        let events = link
            .upcast_ref()
            .add_listener_local()
            .removed(move || removed.set(LinkStatus::Removed))
            .error(move |_, _, message| {
                error.set(LinkStatus::Error);
                eprintln!("PipeWire rejected link: {message}");
            })
            .register();
        let info_state = Rc::clone(&state);
        let info = link
            .add_listener_local()
            .info(move |info| {
                if matches!(info_state.get(), LinkStatus::Removed | LinkStatus::Error) {
                    return;
                }
                info_state.set(match info.state() {
                    LinkState::Paused | LinkState::Active => LinkStatus::Connected,
                    LinkState::Error(message) => {
                        eprintln!("PipeWire link negotiation failed: {message}");
                        LinkStatus::Error
                    }
                    LinkState::Unlinked => LinkStatus::Removed,
                    _ => LinkStatus::Pending,
                });
            })
            .register();
        Ok(Self {
            _info: info,
            _events: events,
            _link: link,
            state,
        })
    }
}

#[cfg(test)]
mod tests {
    use aquatunnel_protocol::{DesiredState, GraphStatus};

    use super::*;

    fn port(graph: &mut Inventory, id: u32, node: u32, name: &str, channel: &str, output: bool) {
        graph.ports.insert(
            id,
            Port {
                address: Address { node, port: id },
                name: name.into(),
                channel: channel.into(),
                output,
                monitor: name.starts_with("monitor"),
            },
        );
    }

    #[test]
    fn full_properties_determine_eligibility_and_device_identity() {
        let mut graph = Inventory::default();
        let mut node = properties! {
            "node.name" => "adapter-capture",
            "media.class" => "Audio/Source/Virtual",
            "device.id" => "5",
        };
        graph.update_node(10, node.dict());
        assert!(graph.devices().is_empty());

        node.insert("node.virtual", "false");
        graph.update_node(10, node.dict());
        let device = properties! { "device.serial" => "capture-serial" };
        graph.update_device(5, device.dict());
        let devices = graph.devices();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].key.serial.as_deref(), Some("capture-serial"));
        let empty = pipewire::properties::PropertiesBox::new();
        graph.update_node(10, empty.dict());
        assert_eq!(graph.devices(), devices);

        node.insert("node.virtual", "true");
        graph.update_node(10, node.dict());
        assert!(graph.devices().is_empty());
    }

    #[test]
    fn capture_accepts_adapter_monitor_and_prefers_regular_ports() {
        let mut graph = Inventory::default();
        port(&mut graph, 100, 1, "monitor_MONO", "MONO", true);
        assert_eq!(graph.capture(1).map(|address| address.port), Some(100));
        port(&mut graph, 101, 1, "capture_FL", "FL", true);
        assert_eq!(graph.capture(1).map(|address| address.port), Some(101));
    }

    #[test]
    fn route_plan_uses_port_identity_and_channel_order() {
        let mut graph = Inventory::default();
        for (i, name) in filter::PLAYBACK.into_iter().enumerate() {
            port(&mut graph, 100 + i as u32, 1, name, "", false);
        }
        port(&mut graph, 102, 1, filter::RECORDING, "", true);
        port(&mut graph, 103, 1, filter::CAPTURE[0], "", false);
        port(&mut graph, 104, 1, filter::OUTPUTS[0][0], "", true);
        port(&mut graph, 105, 1, filter::OUTPUTS[0][1], "", true);
        port(&mut graph, 106, 1, filter::OUTPUTS[1][0], "", true);

        port(&mut graph, 200, 2, "monitor_FL", "FL", true);
        port(&mut graph, 201, 2, "monitor_FR", "FR", true);
        port(&mut graph, 300, 3, "input_MONO", "MONO", false);
        port(&mut graph, 400, 4, "capture_FR", "FR", true);
        port(&mut graph, 401, 4, "capture_FL", "FL", true);
        port(&mut graph, 500, 5, "playback_FR", "FR", false);
        port(&mut graph, 501, 5, "playback_FL", "FL", false);
        port(&mut graph, 600, 6, "playback_MONO", "MONO", false);
        let mut snapshot = Snapshot {
            revision: 0,
            desired: DesiredState::default(),
            devices: Vec::new(),
            graph: GraphStatus::default(),
            microphones: [
                Resolution::Resolved { id: 4 },
                Resolution::Unavailable,
                Resolution::Unassigned,
            ],
            outputs: [
                Resolution::Resolved { id: 5 },
                Resolution::Resolved { id: 6 },
                Resolution::Ambiguous,
            ],
        };
        let build = |g: &Inventory, s: &Snapshot| Plan::new(g, s, Some(1), Some(2), Some(3));
        let plan = build(&graph, &snapshot);
        let pairs = |plan: &Plan| {
            plan.routes()
                .map(|route| (route.source.port, route.destination.port))
                .collect::<Vec<_>>()
        };
        let fixed = [(200, 100), (201, 101), (102, 300), (401, 103)];
        assert_eq!(
            pairs(&plan),
            [fixed.as_slice(), &[(104, 501), (105, 500), (106, 600)]].concat()
        );
        assert_eq!(plan.mono_sinks, [false, true, false]);

        graph.remove(501);
        graph.remove(500);
        snapshot.outputs[0] = Resolution::Unavailable;
        assert_eq!(
            pairs(&build(&graph, &snapshot)),
            [fixed.as_slice(), &[(106, 600)]].concat()
        );
        port(&mut graph, 700, 7, "playback_FL", "FL", false);
        port(&mut graph, 701, 7, "playback_FR", "FR", false);
        snapshot.outputs[0] = Resolution::Resolved { id: 7 };
        assert_eq!(
            pairs(&build(&graph, &snapshot)),
            [fixed.as_slice(), &[(104, 700), (105, 701), (106, 600)]].concat()
        );
    }
}
