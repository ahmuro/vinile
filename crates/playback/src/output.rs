//! PipeWire output.
//!
//! One thread runs a PipeWire main loop that owns:
//!
//! * the **playback stream**, opened at the source's own rate, sample format and channel count
//!   (`node.rate` + `node.force-rate` ask the graph to switch rate, so nothing is resampled);
//! * a **monitor** of the sink the stream plays into: its volume, whether that volume is applied
//!   in software (scaling the samples) or by the hardware mixer, its device format, and whether
//!   it is a real device or a filter/virtual sink. That feeds the bit-perfect indicator and the
//!   device-volume slider;
//! * **device volume control**, done the way pipewire-pulse/GNOME do it: through the device's
//!   active Route when the sink belongs to a card, else through the node's Props. That needs
//!   write rights on the card (or node): PipeWire gives them to an app in a Flatpak only when it
//!   says it manages audio (`media.category = Manager`, WirePlumber's `flatpak-manager`), so
//!   Vinile says so there. Where the rights are missing anyway, the bar is told
//!   (`SinkInfo::volume_control`).
//!
//! The stream's samples are never scaled: volume always goes to the device.
//!
//! When the device being played to goes away (unplugged, switched off, its headphones pulled
//! out), the stream is paused right here, before the session manager can move it to another
//! device, so nothing plays out of the speakers by surprise (if asked: `PauseOnLoss`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::types::ObjectType;
use spa::param::ParamType;
use spa::param::audio::{AudioFormat, AudioInfoRaw};
use spa::pod::deserialize::PodDeserializer;
use spa::pod::serialize::PodSerializer;
use spa::pod::{Object, Pod, Property, Value, ValueArray};
use spa::sys as ss;

use crate::decode::{PcmFormat, StreamSpec};
use crate::pcm::Reader;
use crate::unplug::Unplugs;

pub enum OutputCmd {
    /// (Re)create the stream for this format; `reader` supplies its audio.
    Open { spec: StreamSpec, reader: Reader },
    Close,
    SetActive(bool),
    /// Device volume on the perceptual (cubic) scale used by GNOME and pavucontrol, 0..=1.
    SetVolume(f32),
    SetMute(bool),
    /// Play into this sink (by `node.name`) from now on; `None` = the system default.
    SetTarget(Option<String>),
    /// Pause at once when the device being played to goes away.
    PauseOnLoss(bool),
    Quit,
}

/// What went away while playing.
#[derive(Debug, Clone, PartialEq)]
pub enum Loss {
    /// This device (its name), unplugged or switched off.
    Device(String),
    /// This output of a sound card (its name: "Headphones", "Line Out"), unplugged from the
    /// card's jack.
    Unplugged(String),
}

/// A sink the user can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFormat {
    pub rate: u32,
    pub channels: u32,
    /// Integer bits carried by the device's sample format (`None` for float formats).
    pub bits: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SinkInfo {
    pub node_id: u32,
    pub name: String,
    pub description: String,
    /// Perceptual (cubic) volume, 0..=1, highest channel.
    pub volume: f32,
    pub mute: bool,
    /// Part of the volume (or the mute) is applied by scaling samples in software.
    pub software_volume: bool,
    /// A sound card or other real device (not a filter chain or virtual sink).
    pub hardware: bool,
    /// Bluetooth re-encodes audio (SBC/AAC/LDAC…): never bit-perfect.
    pub bluetooth: bool,
    pub format: Option<DeviceFormat>,
    /// Vinile may change this device's volume and mute (PipeWire can refuse an app in a
    /// sandbox).
    pub volume_control: bool,
}

/// Whether Vinile runs in a Flatpak sandbox.
pub fn sandboxed() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// Rights enough to change an object's params (`set_param` needs write and execute).
fn may_set(p: pw::permissions::PermissionFlags) -> bool {
    p.contains(pw::permissions::PermissionFlags::W | pw::permissions::PermissionFlags::X)
}

#[derive(Debug, Clone, PartialEq)]
pub enum OutputEvent {
    /// The sink the stream plays into (or the default sink while not linked) changed.
    Sink(Option<SinkInfo>),
    /// Graph clock rate while the stream runs (0 when it does not).
    GraphRate(u32),
    /// The list of sinks changed.
    Devices(Vec<OutputDevice>),
    /// The stream failed (e.g. the server went away).
    Error(String),
    /// The device being played to went away and the stream was paused (with `PauseOnLoss`).
    Lost(Loss),
}

#[derive(Debug, Clone, Default)]
pub struct OutputConfig {
    /// Play into this node (by name) instead of the default sink; used by tests (null sink).
    pub target: Option<String>,
    /// Node name of the stream (shown in pavucontrol/pw-top).
    pub node_name: Option<String>,
}

pub struct Output {
    tx: pw::channel::Sender<OutputCmd>,
    thread: Option<JoinHandle<()>>,
}

impl Output {
    pub fn start(config: OutputConfig, events: Sender<OutputEvent>) -> anyhow::Result<Output> {
        let (tx, rx) = pw::channel::channel::<OutputCmd>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread = std::thread::Builder::new().name("vinile-pw".into()).spawn(move || {
            if let Err(e) = run(config, rx, events, &ready_tx) {
                let _ = ready_tx.send(Err(e.to_string()));
            }
        })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Output { tx, thread: Some(thread) }),
            Ok(Err(e)) => anyhow::bail!("PipeWire: {e}"),
            Err(_) => anyhow::bail!("PipeWire thread exited"),
        }
    }

    pub fn send(&self, cmd: OutputCmd) {
        let _ = self.tx.send(cmd);
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.tx.send(OutputCmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ------------------------------------------------------------------------------------------------

struct NodeRec {
    name: String,
    description: String,
    device_id: Option<u32>,
    profile_device: Option<i32>,
    bluetooth: bool,
    proxy: pw::node::Node,
    _listener: pw::node::NodeListener,
    channel_volumes: Vec<f32>,
    soft_volumes: Vec<f32>,
    mute: bool,
    soft_mute: bool,
    format: Option<DeviceFormat>,
    /// We may set its params (its volume, when it isn't a card's).
    may_set: bool,
}

#[derive(Debug)]
struct RouteRec {
    index: i32,
    device: i32,
}

struct DeviceRec {
    proxy: pw::device::Device,
    _listener: pw::device::DeviceListener,
    /// Active output routes (the `Route` param holds one per active device of the card).
    routes: Vec<RouteRec>,
    /// The flags last seen for `Route` and `EnumRoute`: a change means the param changed.
    flags: HashMap<u32, u32>,
    /// The read of `Route` whose results are coming in (a new read starts the list afresh).
    route_seq: Option<i32>,
    /// We may set its params (the volume of its active routes).
    may_set: bool,
}

#[derive(Default)]
struct Monitor {
    nodes: HashMap<u32, NodeRec>,
    devices: HashMap<u32, DeviceRec>,
    /// link id → (output node, input node)
    links: HashMap<u32, (u32, u32)>,
    default_sink: Option<String>,
    target: Option<String>,
    our_node: Option<u32>,
    /// The sink our stream was last linked to (its link goes before the sink itself does).
    last_sink: Option<u32>,
    unplugs: Unplugs,
    /// Each card output's name as shown to you, by (card, port).
    port_names: HashMap<(u32, String), String>,
    pause_on_loss: bool,
    metadata: Option<(pw::metadata::Metadata, pw::metadata::MetadataListener)>,
    last_sent: Option<Option<SinkInfo>>,
    last_devices: Option<Vec<OutputDevice>>,
}

impl Monitor {
    /// The node our stream is linked to right now.
    fn linked_sink(&self) -> Option<u32> {
        let our = self.our_node?;
        self.links.values().find(|(o, _)| *o == our).map(|(_, i)| *i)
    }

    fn current_sink_id(&self) -> Option<u32> {
        if let Some(input) = self.linked_sink() {
            return Some(input);
        }
        let want = self.target.as_ref().or(self.default_sink.as_ref())?;
        self.nodes.iter().find(|(_, n)| &n.name == want).map(|(id, _)| *id)
    }

    fn current_sink(&self) -> Option<SinkInfo> {
        let id = self.current_sink_id()?;
        let Some(n) = self.nodes.get(&id) else {
            // Linked to something that is not a sink we know (a filter's input, a monitor…).
            return Some(SinkInfo {
                node_id: id,
                name: String::new(),
                description: "Filter".into(),
                volume: 1.0,
                mute: false,
                software_volume: false,
                hardware: false,
                bluetooth: false,
                format: None,
                volume_control: false,
            });
        };
        let lin = n.channel_volumes.iter().cloned().fold(0.0f32, f32::max);
        Some(SinkInfo {
            node_id: id,
            name: n.name.clone(),
            description: n.description.clone(),
            volume: lin.max(0.0).cbrt(),
            mute: n.mute,
            software_volume: n.soft_mute || n.soft_volumes.iter().any(|v| (v - 1.0).abs() > 1e-6),
            hardware: n.device_id.is_some(),
            bluetooth: n.bluetooth,
            format: n.format,
            volume_control: match self.route_card(n) {
                Some(dev) => dev.may_set,
                None => n.may_set,
            },
        })
    }

    /// The card whose active route carries a sink's volume (`None`: the node's own Props do).
    fn route_card(&self, n: &NodeRec) -> Option<&DeviceRec> {
        let (dev_id, pd) = (n.device_id?, n.profile_device?);
        self.devices.get(&dev_id).filter(|d| d.routes.iter().any(|r| r.device == pd))
    }

    fn publish(&mut self, events: &Sender<OutputEvent>) {
        let mut devices: Vec<OutputDevice> = self
            .nodes
            .values()
            .map(|n| OutputDevice { name: n.name.clone(), description: n.description.clone() })
            .collect();
        devices.sort_by_key(|a| a.description.to_lowercase());
        if self.last_devices.as_ref() != Some(&devices) {
            self.last_devices = Some(devices.clone());
            let _ = events.send(OutputEvent::Devices(devices));
        }
        let now = self.current_sink();
        if self.last_sent.as_ref() != Some(&now) {
            self.last_sent = Some(now.clone());
            let _ = events.send(OutputEvent::Sink(now));
        }
    }

    fn set_volume(&self, cubic: Option<f32>, mute: Option<bool>) {
        let Some(id) = self.current_sink_id() else { return };
        let Some(n) = self.nodes.get(&id) else { return };
        let mut props = Vec::new();
        if let Some(v) = cubic {
            let target = v.clamp(0.0, 1.0).powi(3);
            // Keep the channel balance: scale every channel by the same factor.
            let max = n.channel_volumes.iter().cloned().fold(0.0f32, f32::max);
            let vols: Vec<f32> = if n.channel_volumes.is_empty() {
                vec![target, target]
            } else if max > 0.0 {
                n.channel_volumes.iter().map(|c| c / max * target).collect()
            } else {
                vec![target; n.channel_volumes.len()]
            };
            props.push(Property::new(ss::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(vols))));
        }
        if let Some(m) = mute {
            props.push(Property::new(ss::SPA_PROP_mute, Value::Bool(m)));
        }
        if props.is_empty() {
            return;
        }
        tracing::debug!(
            "set volume on node {id} ({}): device {:?} profile-device {:?}, routes {:?}",
            n.name,
            n.device_id,
            n.profile_device,
            n.device_id.and_then(|d| self.devices.get(&d)).map(|d| d.routes.iter().map(|r| (r.index, r.device)).collect::<Vec<_>>())
        );
        // A card's sink: set the volume on its active route (persists, like GNOME does).
        if let Some(pd) = n.profile_device
            && let Some(dev) = self.route_card(n)
                && let Some(r) = dev.routes.iter().find(|r| r.device == pd) {
                    let route = Value::Object(Object {
                        type_: ss::SPA_TYPE_OBJECT_ParamRoute,
                        id: ss::SPA_PARAM_Route,
                        properties: vec![
                            Property::new(ss::SPA_PARAM_ROUTE_index, Value::Int(r.index)),
                            Property::new(ss::SPA_PARAM_ROUTE_device, Value::Int(r.device)),
                            Property::new(
                                ss::SPA_PARAM_ROUTE_props,
                                Value::Object(Object { type_: ss::SPA_TYPE_OBJECT_Props, id: ss::SPA_PARAM_Route, properties: props }),
                            ),
                            Property::new(ss::SPA_PARAM_ROUTE_save, Value::Bool(true)),
                        ],
                    });
                    if let Some(bytes) = serialize(&route)
                        && let Some(pod) = Pod::from_bytes(&bytes) {
                            dev.proxy.set_param(ParamType::Route, 0, pod);
                        }
                    return;
                }
        let obj = Value::Object(Object { type_: ss::SPA_TYPE_OBJECT_Props, id: ss::SPA_PARAM_Props, properties: props });
        if let Some(bytes) = serialize(&obj)
            && let Some(pod) = Pod::from_bytes(&bytes) {
                n.proxy.set_param(ParamType::Props, 0, pod);
            }
    }
}

fn serialize(v: &Value) -> Option<Vec<u8>> {
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), v).ok().map(|(c, _)| c.into_inner())
}

fn object_props(pod: &Pod) -> Option<Vec<Property>> {
    match PodDeserializer::deserialize_any_from(pod.as_bytes()).ok()?.1 {
        Value::Object(o) => Some(o.properties),
        _ => None,
    }
}

fn floats(v: &Value) -> Option<Vec<f32>> {
    match v {
        Value::ValueArray(ValueArray::Float(f)) => Some(f.clone()),
        _ => None,
    }
}

fn format_bits(f: AudioFormat) -> Option<u32> {
    use AudioFormat as F;
    Some(match f {
        F::S16LE | F::S16BE | F::S16P => 16,
        F::S24LE | F::S24BE | F::S24P | F::S24_32LE | F::S24_32BE | F::S24_32P => 24,
        F::S32LE | F::S32BE | F::S32P => 32,
        F::U8 | F::S8 | F::U8P => 8,
        _ => return None,
    })
}

struct StreamSlot {
    stream: pw::stream::StreamRc,
    _listener: pw::stream::StreamListener<()>,
    active: bool,
}

fn run(
    config: OutputConfig,
    rx: pw::channel::Receiver<OutputCmd>,
    events: Sender<OutputEvent>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
) -> anyhow::Result<()> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    // In a Flatpak, PipeWire lets an app read the sound card but not change its volume, unless
    // it says it manages audio, as mixers do (see the top of this file).
    let sandbox = sandboxed().then(|| properties! { *pw::keys::MEDIA_CATEGORY => "Manager" });
    let core = context.connect_rc(sandbox)?;
    // A request refused for want of rights would otherwise go unnoticed. (An idle sink has no
    // format to read yet, which comes back as an error too: that one is expected.)
    let _core_listener = core
        .add_listener_local()
        .error(|id, _seq, res, message| {
            // -EACCES, -EPERM (Linux's numbers).
            if res == -13 || res == -1 {
                tracing::warn!("PipeWire refused a request on object {id}: {message}");
            } else {
                tracing::debug!("PipeWire error on object {id} ({res}): {message}");
            }
        })
        .register();
    let registry = core.get_registry_rc()?;

    let monitor = Rc::new(RefCell::new(Monitor { target: config.target.clone(), ..Default::default() }));
    let slot: Rc<RefCell<Option<StreamSlot>>> = Rc::new(RefCell::new(None));

    // The device we play to went away: pause the stream now, then tell the engine.
    let cork: Rc<dyn Fn(Loss)> = {
        let slot = slot.clone();
        let events = events.clone();
        Rc::new(move |loss| {
            if let Some(s) = slot.borrow_mut().as_mut()
                && s.active
            {
                let _ = s.stream.set_active(false);
                s.active = false;
                tracing::info!("paused: {loss:?} went away");
                let _ = events.send(OutputEvent::Lost(loss));
            }
        })
    };

    // ---- registry: sinks, cards, links, default sink -------------------------------------
    let reg_weak = registry.downgrade();
    let mon = monitor.clone();
    let ev = events.clone();
    let cork_dev = cork.clone();
    let _reg_listener = registry
        .add_listener_local()
        .global(move |obj| {
            let Some(reg) = reg_weak.upgrade() else { return };
            let Some(props) = obj.props else { return };
            match obj.type_ {
                ObjectType::Node if props.get("media.class") == Some("Audio/Sink") => {
                    let Ok(node) = reg.bind::<pw::node::Node, _>(obj) else { return };
                    let id = obj.id;
                    let m = mon.clone();
                    let e = ev.clone();
                    let mi = mon.clone();
                    let ei = ev.clone();
                    let listener = node
                        .add_listener_local()
                        .info(move |info| {
                            // The full property set (the registry only publishes a subset;
                            // `card.profile.device`, needed for route volume, is not in it).
                            let Some(p) = info.props() else { return };
                            let mut mm = mi.borrow_mut();
                            let Some(n) = mm.nodes.get_mut(&id) else { return };
                            if let Some(d) = p.get("device.id").and_then(|s| s.parse().ok()) {
                                n.device_id = Some(d);
                            }
                            if let Some(d) = p.get("card.profile.device").and_then(|s| s.parse().ok()) {
                                n.profile_device = Some(d);
                            }
                            if p.get("device.api") == Some("bluez5") {
                                n.bluetooth = true;
                            }
                            if let Some(d) = p.get("node.description") {
                                n.description = d.to_string();
                            }
                            mm.publish(&ei);
                        })
                        .param(move |_seq, kind, _index, _next, pod| {
                            let Some(pod) = pod else { return };
                            let mut mm = m.borrow_mut();
                            let Some(n) = mm.nodes.get_mut(&id) else { return };
                            match kind {
                                ParamType::Props => {
                                    for p in object_props(pod).unwrap_or_default() {
                                        match p.key {
                                            ss::SPA_PROP_channelVolumes => {
                                                if let Some(v) = floats(&p.value) {
                                                    n.channel_volumes = v;
                                                }
                                            }
                                            ss::SPA_PROP_softVolumes => {
                                                if let Some(v) = floats(&p.value) {
                                                    n.soft_volumes = v;
                                                }
                                            }
                                            ss::SPA_PROP_mute => {
                                                if let Value::Bool(b) = p.value {
                                                    n.mute = b;
                                                }
                                            }
                                            ss::SPA_PROP_softMute => {
                                                if let Value::Bool(b) = p.value {
                                                    n.soft_mute = b;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                ParamType::Format => {
                                    let mut info = AudioInfoRaw::new();
                                    if info.parse(pod).is_ok() {
                                        n.format = Some(DeviceFormat {
                                            rate: info.rate(),
                                            channels: info.channels(),
                                            bits: format_bits(info.format()),
                                        });
                                    }
                                }
                                _ => {}
                            }
                            mm.publish(&e);
                        })
                        .register();
                    node.subscribe_params(&[ParamType::Props, ParamType::Format]);
                    let rec = NodeRec {
                        name: props.get("node.name").unwrap_or_default().to_string(),
                        description: props
                            .get("node.description")
                            .or(props.get("node.nick"))
                            .or(props.get("node.name"))
                            .unwrap_or_default()
                            .to_string(),
                        device_id: props.get("device.id").and_then(|s| s.parse().ok()),
                        profile_device: props.get("card.profile.device").and_then(|s| s.parse().ok()),
                        bluetooth: props.get("device.api") == Some("bluez5")
                            || props.get("node.name").is_some_and(|n| n.starts_with("bluez_")),
                        proxy: node,
                        _listener: listener,
                        channel_volumes: Vec::new(),
                        soft_volumes: Vec::new(),
                        mute: false,
                        soft_mute: false,
                        format: None,
                        may_set: may_set(obj.permissions),
                    };
                    let mut mm = mon.borrow_mut();
                    mm.nodes.insert(id, rec);
                    mm.publish(&ev);
                }
                ObjectType::Device if props.get("media.class") == Some("Audio/Device") => {
                    let Ok(dev) = reg.bind::<pw::device::Device, _>(obj) else { return };
                    let id = obj.id;
                    let m = mon.clone();
                    let cork = cork_dev.clone();
                    let mi = mon.clone();
                    let listener = dev
                        .add_listener_local()
                        // A card's ports are read again each time its info says they changed:
                        // subscribing to them only gives their first state. (The cards live in
                        // the session manager, and the server doesn't pass on their later
                        // changes; GNOME's volume service reads them this way too.)
                        .info(move |info| {
                            let mut mm = mi.borrow_mut();
                            let Some(d) = mm.devices.get_mut(&id) else { return };
                            for p in info.params() {
                                let pid = p.id();
                                if (pid != ParamType::Route && pid != ParamType::EnumRoute)
                                    || !p.flags().contains(spa::param::ParamInfoFlags::READ)
                                {
                                    continue;
                                }
                                let flags = p.flags().bits();
                                if d.flags.insert(pid.as_raw(), flags) != Some(flags) {
                                    tracing::debug!("card {id}: reading its {pid:?} again");
                                    d.proxy.enum_params(0, Some(pid), 0, u32::MAX);
                                }
                            }
                        })
                        .param(move |seq, kind, _index, _next, pod| {
                            if kind != ParamType::Route && kind != ParamType::EnumRoute {
                                return;
                            }
                            let Some(pod) = pod else { return };
                            let (mut idx, mut dev_no, mut out, mut name, mut available) = (None, None, false, None, None);
                            let mut shown = None;
                            for p in object_props(pod).unwrap_or_default() {
                                match (p.key, p.value) {
                                    (ss::SPA_PARAM_ROUTE_index, Value::Int(i)) => idx = Some(i),
                                    (ss::SPA_PARAM_ROUTE_device, Value::Int(i)) => dev_no = Some(i),
                                    (ss::SPA_PARAM_ROUTE_direction, Value::Id(d)) => {
                                        out = d.0 == ss::SPA_DIRECTION_OUTPUT
                                    }
                                    (ss::SPA_PARAM_ROUTE_name, Value::String(n)) => name = Some(n),
                                    (ss::SPA_PARAM_ROUTE_description, Value::String(d)) => shown = Some(d),
                                    (ss::SPA_PARAM_ROUTE_available, Value::Id(a)) => available = Some(a.0),
                                    _ => {}
                                }
                            }
                            let now = Instant::now();
                            let mut mm = m.borrow_mut();
                            if let (true, Some(n), Some(d)) = (out, &name, shown) {
                                mm.port_names.insert((id, n.clone()), d);
                            }
                            // An output unplugged: its port is reported unavailable (all ports,
                            // `EnumRoute`) and the card's active port switches (`Route`).
                            let unplugged = if kind == ParamType::EnumRoute {
                                match (out, name, available) {
                                    (true, Some(n), Some(a)) if a != ss::SPA_PARAM_AVAILABILITY_unknown => {
                                        mm.unplugs.availability(id, &n, a == ss::SPA_PARAM_AVAILABILITY_yes, now)
                                    }
                                    _ => None,
                                }
                            } else {
                                let Some(d) = mm.devices.get_mut(&id) else { return };
                                // Results don't count from 0: a new read is told by its seq.
                                if d.route_seq != Some(seq) {
                                    d.route_seq = Some(seq);
                                    d.routes.clear();
                                }
                                match (idx, dev_no, out) {
                                    (Some(index), Some(device), true) => {
                                        d.routes.retain(|r| r.device != device);
                                        d.routes.push(RouteRec { index, device });
                                        name.and_then(|n| mm.unplugs.port(id, device, &n, now))
                                    }
                                    _ => None,
                                }
                            };
                            // …from the sink we play to?
                            let Some((no, port)) = unplugged else { return };
                            let ours = mm.pause_on_loss
                                && mm.linked_sink().or(mm.last_sink).and_then(|s| mm.nodes.get(&s)).is_some_and(|n| {
                                    n.device_id == Some(id) && n.profile_device == Some(no)
                                });
                            let shown = mm.port_names.get(&(id, port.clone())).cloned().unwrap_or(port);
                            drop(mm);
                            tracing::info!(
                                "{shown} unplugged (card {id}, device {no}){}",
                                if ours { "" } else { ": not what Vinile plays to" }
                            );
                            if ours {
                                cork(Loss::Unplugged(shown));
                            }
                        })
                        .register();
                    let may = may_set(obj.permissions);
                    mon.borrow_mut().devices.insert(
                        id,
                        DeviceRec { proxy: dev, _listener: listener, routes: Vec::new(), flags: HashMap::new(), route_seq: None, may_set: may },
                    );
                }
                ObjectType::Link => {
                    let o = props.get("link.output.node").and_then(|s| s.parse().ok());
                    let i = props.get("link.input.node").and_then(|s| s.parse().ok());
                    if let (Some(o), Some(i)) = (o, i) {
                        let mut mm = mon.borrow_mut();
                        mm.links.insert(obj.id, (o, i));
                        if mm.our_node == Some(o) {
                            mm.last_sink = Some(i);
                        }
                        mm.publish(&ev);
                    }
                }
                ObjectType::Metadata if props.get("metadata.name") == Some("default") => {
                    let Ok(md) = reg.bind::<pw::metadata::Metadata, _>(obj) else { return };
                    let m = mon.clone();
                    let e = ev.clone();
                    let listener = md
                        .add_listener_local()
                        .property(move |subject, key, _type, value| {
                            if subject == 0 && key == Some("default.audio.sink") {
                                // value is JSON: {"name":"alsa_output.…"}
                                let name = value.and_then(|v| {
                                    let start = v.find("\"name\"")?;
                                    let rest = &v[start + 6..];
                                    let q1 = rest.find('"')? + 1;
                                    let q2 = rest[q1..].find('"')? + q1;
                                    Some(rest[q1..q2].to_string())
                                });
                                let mut mm = m.borrow_mut();
                                mm.default_sink = name;
                                mm.publish(&e);
                            }
                            0
                        })
                        .register();
                    mon.borrow_mut().metadata = Some((md, listener));
                }
                _ => {}
            }
        })
        .global_remove({
            let mon = monitor.clone();
            let ev = events.clone();
            let cork = cork.clone();
            move |id| {
                // The sink we play to (or were linked to a moment ago) went away: pause first.
                let lost = {
                    let mm = mon.borrow();
                    let ours = mm.linked_sink() == Some(id) || mm.last_sink == Some(id);
                    mm.nodes.get(&id).filter(|_| ours && mm.pause_on_loss).map(|n| n.description.clone())
                };
                if let Some(name) = lost {
                    cork(Loss::Device(name));
                }
                let mut mm = mon.borrow_mut();
                if mm.devices.contains_key(&id) {
                    mm.unplugs.forget(id);
                    mm.port_names.retain(|(card, _), _| *card != id);
                }
                if mm.last_sink == Some(id) {
                    mm.last_sink = None;
                }
                let changed =
                    mm.nodes.remove(&id).is_some() | mm.links.remove(&id).is_some() | mm.devices.remove(&id).is_some();
                if changed {
                    mm.publish(&ev);
                }
            }
        })
        .register();

    // ---- stream management ---------------------------------------------------------------
    let node_name = config.node_name.clone().unwrap_or_else(|| "vinile".into());

    let target: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(config.target.clone()));
    let open_stream = {
        let core = core.clone();
        let slot = slot.clone();
        let events = events.clone();
        let target = target.clone();
        move |spec: StreamSpec, mut reader: Reader| -> anyhow::Result<()> {
            if let Some(old) = slot.borrow_mut().take() {
                let _ = old.stream.disconnect();
            }
            let rate = format!("1/{}", spec.rate);
            let mut props = properties! {
                *pw::keys::MEDIA_TYPE => "Audio",
                *pw::keys::MEDIA_CATEGORY => "Playback",
                *pw::keys::MEDIA_ROLE => "Music",
                *pw::keys::APP_NAME => "Vinile",
                *pw::keys::APP_ID => "io.github.ahmuro.Vinile",
                "application.icon-name" => "io.github.ahmuro.Vinile",
                *pw::keys::NODE_NAME => node_name.as_str(),
                *pw::keys::NODE_DESCRIPTION => "Vinile",
                "node.rate" => rate.as_str(),
                "node.force-rate" => "0",
            };
            if let Some(t) = target.borrow().as_ref() {
                props.insert("target.object", t.as_str());
            }
            let stream = pw::stream::StreamRc::new(core.clone(), "Vinile", props)?;
            let fb = spec.frame_bytes();
            let ev = events.clone();
            let listener = stream
                .add_local_listener_with_user_data(())
                .state_changed(move |_, _, _old, new| {
                    if let pw::stream::StreamState::Error(e) = new {
                        let _ = ev.send(OutputEvent::Error(e));
                    }
                })
                .process(move |stream, _| {
                    // Real-time thread: no locks, no allocation.
                    let Some(mut buffer) = stream.dequeue_buffer() else { return };
                    let requested = buffer.requested() as usize;
                    let datas = buffer.datas_mut();
                    let data = &mut datas[0];
                    let mut size = 0;
                    if let Some(slice) = data.data() {
                        let mut n = slice.len() / fb * fb;
                        if requested > 0 {
                            n = n.min(requested * fb);
                        }
                        reader.fill(&mut slice[..n]);
                        size = n;
                    }
                    let chunk = data.chunk_mut();
                    *chunk.offset_mut() = 0;
                    *chunk.stride_mut() = fb as _;
                    *chunk.size_mut() = size as _;
                })
                .register()?;

            let mut info = AudioInfoRaw::new();
            info.set_format(match spec.format {
                PcmFormat::S16 => AudioFormat::S16LE,
                PcmFormat::S32 => AudioFormat::S32LE,
                PcmFormat::F32 => AudioFormat::F32LE,
            });
            info.set_rate(spec.rate);
            info.set_channels(spec.channels as u32);
            info.set_position(positions(spec.channels));
            let bytes = serialize(&Value::Object(Object {
                type_: ss::SPA_TYPE_OBJECT_Format,
                id: ss::SPA_PARAM_EnumFormat,
                properties: info.into(),
            }))
            .ok_or_else(|| anyhow::anyhow!("format pod"))?;
            let mut params = [Pod::from_bytes(&bytes).ok_or_else(|| anyhow::anyhow!("format pod"))?];
            stream.connect(
                spa::utils::Direction::Output,
                None,
                pw::stream::StreamFlags::AUTOCONNECT
                    | pw::stream::StreamFlags::MAP_BUFFERS
                    | pw::stream::StreamFlags::RT_PROCESS,
                &mut params,
            )?;
            *slot.borrow_mut() = Some(StreamSlot { stream, _listener: listener, active: true });
            Ok(())
        }
    };

    let ml_weak = mainloop.downgrade();
    let last_rate = Rc::new(RefCell::new(u32::MAX));
    let _cmd = rx.attach(mainloop.loop_(), {
        let slot = slot.clone();
        let monitor = monitor.clone();
        let events = events.clone();
        let last_rate = last_rate.clone();
        move |cmd| match cmd {
            OutputCmd::Open { spec, reader } => {
                // The old stream's clock no longer applies; report the new one once it runs.
                *last_rate.borrow_mut() = 0;
                let _ = events.send(OutputEvent::GraphRate(0));
                if let Err(e) = open_stream(spec, reader) {
                    let _ = events.send(OutputEvent::Error(format!("could not open the audio stream: {e}")));
                }
            }
            OutputCmd::Close => {
                if let Some(old) = slot.borrow_mut().take() {
                    let _ = old.stream.disconnect();
                }
                let mut m = monitor.borrow_mut();
                m.our_node = None;
                m.last_sink = None;
                m.publish(&events);
                let _ = events.send(OutputEvent::GraphRate(0));
            }
            OutputCmd::SetActive(on) => {
                if let Some(s) = slot.borrow_mut().as_mut()
                    && s.active != on {
                        let _ = s.stream.set_active(on);
                        s.active = on;
                    }
            }
            OutputCmd::SetVolume(v) => monitor.borrow().set_volume(Some(v), None),
            OutputCmd::SetMute(m) => monitor.borrow().set_volume(None, Some(m)),
            OutputCmd::SetTarget(t) => {
                *target.borrow_mut() = t.clone();
                let mut m = monitor.borrow_mut();
                m.target = t;
                m.publish(&events);
            }
            OutputCmd::PauseOnLoss(on) => monitor.borrow_mut().pause_on_loss = on,
            OutputCmd::Quit => {
                if let Some(old) = slot.borrow_mut().take() {
                    let _ = old.stream.disconnect();
                }
                if let Some(ml) = ml_weak.upgrade() {
                    ml.quit();
                }
            }
        }
    });

    // ---- periodic: our node id (for link tracking) and the graph clock --------------------
    let timer = mainloop.loop_().add_timer({
        let slot = slot.clone();
        let monitor = monitor.clone();
        let events = events.clone();
        move |_| {
            let (node, rate) = match slot.borrow().as_ref() {
                Some(s) => {
                    let id = s.stream.node_id();
                    let node = (id != u32::MAX && id != 0).then_some(id);
                    let streaming = matches!(s.stream.state(), pw::stream::StreamState::Streaming) && s.active;
                    let rate = match s.stream.time() {
                        Ok(t) if streaming && t.rate().num > 0 => t.rate().denom / t.rate().num,
                        _ => 0,
                    };
                    (node, rate)
                }
                None => (None, 0),
            };
            {
                let mut m = monitor.borrow_mut();
                if m.our_node != node {
                    m.our_node = node;
                }
                if let Some(s) = m.linked_sink() {
                    m.last_sink = Some(s);
                }
                m.publish(&events);
            }
            let mut lr = last_rate.borrow_mut();
            if *lr != rate {
                *lr = rate;
                let _ = events.send(OutputEvent::GraphRate(rate));
            }
        }
    });
    timer.update_timer(Some(Duration::from_millis(100)), Some(Duration::from_millis(250)));

    let _ = ready.send(Ok(()));
    mainloop.run();
    drop(slot);
    Ok(())
}

fn positions(channels: u16) -> [u32; spa::param::audio::MAX_CHANNELS] {
    let mut p = [0u32; spa::param::audio::MAX_CHANNELS];
    let layout: &[u32] = match channels {
        1 => &[ss::SPA_AUDIO_CHANNEL_MONO],
        2 => &[ss::SPA_AUDIO_CHANNEL_FL, ss::SPA_AUDIO_CHANNEL_FR],
        3 => &[ss::SPA_AUDIO_CHANNEL_FL, ss::SPA_AUDIO_CHANNEL_FR, ss::SPA_AUDIO_CHANNEL_FC],
        4 => &[ss::SPA_AUDIO_CHANNEL_FL, ss::SPA_AUDIO_CHANNEL_FR, ss::SPA_AUDIO_CHANNEL_RL, ss::SPA_AUDIO_CHANNEL_RR],
        5 => &[
            ss::SPA_AUDIO_CHANNEL_FL,
            ss::SPA_AUDIO_CHANNEL_FR,
            ss::SPA_AUDIO_CHANNEL_FC,
            ss::SPA_AUDIO_CHANNEL_RL,
            ss::SPA_AUDIO_CHANNEL_RR,
        ],
        _ => &[
            ss::SPA_AUDIO_CHANNEL_FL,
            ss::SPA_AUDIO_CHANNEL_FR,
            ss::SPA_AUDIO_CHANNEL_FC,
            ss::SPA_AUDIO_CHANNEL_LFE,
            ss::SPA_AUDIO_CHANNEL_RL,
            ss::SPA_AUDIO_CHANNEL_RR,
            ss::SPA_AUDIO_CHANNEL_SL,
            ss::SPA_AUDIO_CHANNEL_SR,
        ],
    };
    for (i, c) in layout.iter().take(channels as usize).enumerate() {
        p[i] = *c;
    }
    for (i, slot) in p.iter_mut().enumerate().take(channels as usize).skip(layout.len()) {
        *slot = ss::SPA_AUDIO_CHANNEL_AUX0 + (i - layout.len()) as u32;
    }
    p
}
