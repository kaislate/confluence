//! One hosted VST3 plugin: creating the component and controller, reading
//! their parameters and state, opening the editor, and activating the audio
//! processor.
//!
//! Everything here runs on the plugin thread. The audio-thread half is
//! [`Processor`](super::processor::Processor).

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use confluence_api::{ParamState, PluginInfo as ApiPluginInfo};
use confluence_core::mailbox;
use vst3::Steinberg::Vst::{
    BusDirections_, BusInfo, BusTypes_, IAudioProcessor, IAudioProcessorTrait, IComponent, IComponentHandler,
    IComponentTrait, IConnectionPoint, IConnectionPointTrait, IEditController, IEditControllerTrait, IMidiMapping,
    IMidiMappingTrait, MediaTypes_, ParameterInfo as Vst3ParameterInfo, ProcessModes_, ProcessSetup, SpeakerArr,
    SpeakerArrangement, SymbolicSampleSizes_, UnitInfo,
};
use vst3::Steinberg::{kResultOk, FUnknown, IPlugView, IPlugViewTrait, IPluginBaseTrait, ViewRect, TUID};
use vst3::{ComPtr, ComWrapper};

use super::host::{
    wide_string, ComponentHandler, ControllerMap, EditSlots, HandlerState, HostApplication, MemoryStream, PlugFrame,
};
use super::module::{create, module_for, Module};
use super::processor::{Instrument, Processor, PENDING};
use crate::editor;
use crate::through::Through;
use crate::Described;

/// The native editor platform VST3 views are asked to support.
#[cfg(windows)]
const PLATFORM: vst3::Steinberg::FIDString = vst3::Steinberg::kPlatformTypeHWND;
#[cfg(not(windows))]
const PLATFORM: vst3::Steinberg::FIDString = vst3::Steinberg::kPlatformTypeNSView;

/// Speaker arrangement for a bus with `channels` channels, when VST3 has a
/// standard one. The plugin keeps its own arrangement otherwise.
fn arrangement(channels: u32) -> Option<SpeakerArrangement> {
    Some(match channels {
        1 => SpeakerArr::kMono,
        2 => SpeakerArr::kStereo,
        3 => SpeakerArr::k30Cine,
        4 => SpeakerArr::k40Music,
        5 => SpeakerArr::k50,
        6 => SpeakerArr::k51,
        8 => SpeakerArr::k71Music,
        _ => return None,
    })
}

/// What a bus is, read from the component.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bus {
    pub channels: u32,
    pub main: bool,
}

/// Audio buses read before activation.
pub(crate) struct Buses {
    pub inputs: Vec<Bus>,
    pub outputs: Vec<Bus>,
    /// `None`: an instrument.
    pub main_input: Option<usize>,
    pub main_output: usize,
    pub instrument: bool,
}

/// The component's audio buses. `says_instrument`: its class does.
fn read_buses(component: &ComPtr<IComponent>, says_instrument: bool) -> Buses {
    let side = |direction| {
        // SAFETY: the component is alive, and the call takes plain values.
        let count = unsafe { component.getBusCount(MediaTypes_::kAudio as i32, direction) }.max(0);
        let mut buses = Vec::new();
        for index in 0..count {
            // SAFETY: BusInfo is plain C data the component fills in.
            let mut info: BusInfo = unsafe { std::mem::zeroed() };
            // SAFETY: the component is alive, and the out-parameter is a local.
            if unsafe { component.getBusInfo(MediaTypes_::kAudio as i32, direction, index, &mut info) } != kResultOk {
                // Keep the native index: the entries line up with the buses.
                buses.push(Bus { channels: 0, main: false });
                continue;
            }
            buses
                .push(Bus { channels: info.channelCount.max(0) as u32, main: info.busType == BusTypes_::kMain as i32 });
        }
        buses
    };
    let inputs = side(BusDirections_::kInput as i32);
    let outputs = side(BusDirections_::kOutput as i32);
    let main_output = outputs.iter().position(|b| b.main).unwrap_or(0);
    let (main_input, instrument) = main_input(&inputs, says_instrument);
    Buses { inputs, outputs, main_input, main_output, instrument }
}

/// The input a bus plays into, and whether the plugin is an instrument, which
/// has none: only side inputs, or no input at all. An effect may forget to say
/// which input is its main one: it is the first.
fn main_input(inputs: &[Bus], says_instrument: bool) -> (Option<usize>, bool) {
    let main = inputs.iter().position(|b| b.main);
    let instrument = main.is_none() && (inputs.is_empty() || says_instrument);
    (if instrument { None } else { main.or(Some(0)) }, instrument)
}

/// An open editor view and the window it draws in.
#[cfg(windows)]
struct EditorState {
    view: ComPtr<IPlugView>,
    _frame: ComWrapper<PlugFrame>,
    hwnd: windows::Win32::Foundation::HWND,
}

/// A loaded VST3 plugin, on the thread that made it.
pub(crate) struct Instance {
    /// The plugin thread's id for it (the editor's window events name it).
    plugin: u64,
    pub api_info: ApiPluginInfo,
    pub params: Vec<ParamState>,
    pub latency: u32,
    pub has_editor: bool,
    pub editor_open: Arc<AtomicBool>,
    pub buses: Buses,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: ComPtr<IEditController>,
    _handler: ComWrapper<ComponentHandler>,
    edits: Arc<EditSlots>,
    handler_state: Arc<HandlerState>,
    /// Which parameters an instrument's controllers move.
    controllers: Arc<ControllerMap>,
    says_instrument: bool,
    connection: Option<Connection>,
    separate_controller: bool,
    processing: bool,
    active: bool,
    #[cfg(windows)]
    editor: Option<EditorState>,
    // Last: the host object and the module outlive every interface into them.
    _host: ComWrapper<HostApplication>,
    _module: Rc<Module>,
}

struct Connection {
    component: ComPtr<IConnectionPoint>,
    controller: ComPtr<IConnectionPoint>,
    to_controller: ComWrapper<ConnectionProxy>,
    to_component: ComWrapper<ConnectionProxy>,
}

/// Forwards messages between component and controller on whatever thread
/// sends them, as hosts that connect the two directly do.
pub(crate) struct ConnectionProxy {
    destination: ComPtr<IConnectionPoint>,
}

impl ConnectionProxy {
    fn new(destination: ComPtr<IConnectionPoint>) -> ComWrapper<ConnectionProxy> {
        ComWrapper::new(ConnectionProxy { destination })
    }

    fn ptr(proxy: &ComWrapper<ConnectionProxy>) -> *mut IConnectionPoint {
        proxy.as_com_ref::<IConnectionPoint>().map_or(std::ptr::null_mut(), |p| p.as_ptr())
    }
}

impl vst3::Class for ConnectionProxy {
    type Interfaces = (IConnectionPoint,);
}

impl IConnectionPointTrait for ConnectionProxy {
    unsafe fn connect(&self, _other: *mut IConnectionPoint) -> vst3::Steinberg::tresult {
        kResultOk
    }

    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> vst3::Steinberg::tresult {
        kResultOk
    }

    unsafe fn notify(&self, message: *mut vst3::Steinberg::Vst::IMessage) -> vst3::Steinberg::tresult {
        // SAFETY: the destination is alive, and the message is valid for the call.
        unsafe { self.destination.notify(message) }
    }
}

/// A normalized parameter value, clamped; a plugin that reports a
/// non-finite value is taken as zero rather than poisoning the engine.
fn normalized_value(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl Instance {
    /// Creates plugin `id` from `path`, activates it at `rate` for `block`
    /// frames, and returns it with the processor for a `channels`-channel bus.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create(
        plugin: u64,
        path: &std::path::Path,
        id: &str,
        rate: f64,
        block: u32,
        channels: u32,
        params_rx: mailbox::Receiver<(u32, f64)>,
        reported_tx: mailbox::Sender<(u32, f64)>,
    ) -> Result<(Instance, Processor), String> {
        let mut instance = Instance::open(plugin, path, id)?;
        instance.activate(rate, block, channels)?;
        let processor = instance.make_processor(rate, block as usize, channels, params_rx, reported_tx);
        Ok((instance, processor))
    }

    /// Creates plugin `id` from `path` without starting it: enough for its
    /// editor.
    pub(crate) fn open(plugin: u64, path: &std::path::Path, id: &str) -> Result<Instance, String> {
        let module = module_for(path)?;
        let (cid, Described { info: class, kinds }) = module.find_class(id)?;
        let host = ComWrapper::new(HostApplication { name: "Confluence".to_string() });
        let context = host
            .as_com_ref::<vst3::Steinberg::Vst::IHostApplication>()
            .map_or(std::ptr::null_mut(), |h| h.as_ptr() as *mut FUnknown);

        let component: ComPtr<IComponent> =
            create(&module, &cid).ok_or_else(|| format!("{} could not create {id}", path.display()))?;
        // SAFETY: the component is alive, and the context is null or the live
        // host application object kept by `host`.
        if unsafe { component.initialize(context) } != kResultOk {
            return Err(format!("{} ({id}) could not start", path.display()));
        }
        let Some(processor) = component.cast::<IAudioProcessor>() else {
            // SAFETY: initialized once above.
            unsafe { component.terminate() };
            return Err(format!("{} ({id}) is not an audio processor", path.display()));
        };

        let (controller, separate_controller) = match component.cast::<IEditController>() {
            Some(controller) => (controller, false),
            None => match create_controller(&module, &component, context) {
                Ok(created) => created,
                Err(e) => {
                    // SAFETY: initialized once above.
                    unsafe { component.terminate() };
                    return Err(e);
                }
            },
        };

        let connection = separate_controller
            .then(|| {
                let component_point = component.cast::<IConnectionPoint>()?;
                let controller_point = controller.cast::<IConnectionPoint>()?;
                let to_controller = ConnectionProxy::new(controller_point.clone());
                let to_component = ConnectionProxy::new(component_point.clone());
                // SAFETY: both points are alive, and the proxies live in the connection.
                unsafe {
                    component_point.connect(ConnectionProxy::ptr(&to_controller));
                    controller_point.connect(ConnectionProxy::ptr(&to_component));
                }
                Some(Connection {
                    component: component_point,
                    controller: controller_point,
                    to_controller,
                    to_component,
                })
            })
            .flatten();

        let param_ids = parameter_ids(&controller);
        let edits = Arc::new(EditSlots::new(&param_ids));
        let handler_state = Arc::new(HandlerState::default());
        let handler = ComWrapper::new(ComponentHandler { edits: edits.clone(), state: handler_state.clone() });
        let handler_ptr = handler.as_com_ref::<IComponentHandler>().map_or(std::ptr::null_mut(), |h| h.as_ptr());
        // SAFETY: the controller is alive, and the handler is this instance's
        // own, kept until the drop clears it.
        unsafe { controller.setComponentHandler(handler_ptr) };

        let says_instrument = kinds.iter().any(|k| k == "Instrument");
        let buses = read_buses(&component, says_instrument);
        let editor_open = Arc::new(AtomicBool::new(false));
        let mut instance = Instance {
            plugin,
            api_info: ApiPluginInfo {
                path: path.display().to_string(),
                id: id.to_string(),
                name: class.name.clone(),
                vendor: class.vendor.clone(),
                version: class.version.clone(),
            },
            params: Vec::new(),
            latency: 0,
            has_editor: false,
            editor_open,
            buses,
            component,
            processor,
            controller,
            _handler: handler,
            edits,
            handler_state,
            controllers: Arc::new(ControllerMap::new()),
            says_instrument,
            connection,
            separate_controller,
            processing: false,
            active: false,
            #[cfg(windows)]
            editor: None,
            _host: host,
            _module: module,
        };
        instance.params = instance.read_params();
        instance.has_editor = instance.probe_editor();
        Ok(instance)
    }

    /// Sets the bus layout, activates the plugin, and starts processing.
    fn activate(&mut self, rate: f64, block: u32, channels: u32) -> Result<(), String> {
        if self.buses.outputs.is_empty() {
            return Err("this plugin has no audio output".into());
        }
        let inputs = self.buses.inputs.len() as i32;
        let outputs = self.buses.outputs.len() as i32;
        // Ask for the bus's own current arrangement, except the main buses,
        // which follow the insert bus when VST3 has a standard arrangement for
        // its channel count.
        let current = |direction, count: i32| -> Vec<SpeakerArrangement> {
            (0..count)
                .map(|index| {
                    let mut arr = SpeakerArr::kEmpty;
                    // SAFETY: the processor is alive, and `arr` is a local.
                    unsafe { self.processor.getBusArrangement(direction, index, &mut arr) };
                    arr
                })
                .collect()
        };
        let mut input_arr = current(BusDirections_::kInput as i32, inputs);
        let mut output_arr = current(BusDirections_::kOutput as i32, outputs);
        let main_in = self.buses.main_input.and_then(|i| input_arr.get_mut(i));
        if let (Some(bus), Some(arr)) = (main_in, arrangement(channels)) {
            *bus = arr;
        }
        if let (Some(bus), Some(arr)) = (output_arr.get_mut(self.buses.main_output), arrangement(channels)) {
            *bus = arr;
        }
        // A plugin that does not accept the arrangement keeps its own; the
        // channel counts it reports are what the processor maps.
        // SAFETY: the processor is alive, and the arrays outlive the call.
        unsafe {
            let ins = if input_arr.is_empty() { std::ptr::null_mut() } else { input_arr.as_mut_ptr() };
            self.processor.setBusArrangements(ins, inputs, output_arr.as_mut_ptr(), outputs);
        }
        for (direction, buses, main) in [
            (BusDirections_::kInput as i32, self.buses.inputs.clone(), self.buses.main_input),
            (BusDirections_::kOutput as i32, self.buses.outputs.clone(), Some(self.buses.main_output)),
        ] {
            for (index, _) in buses.iter().enumerate() {
                let active = Some(index) == main;
                // SAFETY: the component is alive, and the call takes plain values.
                unsafe {
                    self.component.activateBus(MediaTypes_::kAudio as i32, direction, index as i32, u8::from(active));
                }
            }
        }
        // The notes' way in: many plugins hear none while it is off.
        let (events, input) = (MediaTypes_::kEvent as i32, BusDirections_::kInput as i32);
        // SAFETY: the component is alive, and the calls take plain values.
        unsafe {
            if self.component.getBusCount(events, input) > 0 {
                self.component.activateBus(events, input, 0, 1);
            }
        }
        // The arrangement call may have changed the channel counts.
        self.buses = read_buses(&self.component, self.says_instrument);
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: block.min(i32::MAX as u32) as i32,
            sampleRate: rate,
        };
        // SAFETY: the processor is alive, and the call takes plain values.
        if unsafe { self.processor.canProcessSampleSize(SymbolicSampleSizes_::kSample32 as i32) } != kResultOk {
            return Err(format!("{} does not process 32-bit float audio", self.api_info.name));
        }
        // SAFETY: the processor is alive, and the setup outlives the call.
        if unsafe { self.processor.setupProcessing(&mut setup) } != kResultOk {
            return Err(format!("{} cannot run at {rate} Hz in blocks of {block}", self.api_info.name));
        }
        // SAFETY: setupProcessing succeeded above.
        if unsafe { self.component.setActive(1) } != kResultOk {
            return Err(format!("{} could not be activated", self.api_info.name));
        }
        self.active = true;
        // A failed setProcessing still lets the first process call decide, as
        // some plugins report a failure but run.
        // SAFETY: the component is active.
        unsafe { self.processor.setProcessing(1) };
        self.processing = true;
        // SAFETY: the processor is active.
        self.latency = unsafe { self.processor.getLatencySamples() };
        self.read_controllers();
        Ok(())
    }

    /// Asks an instrument which parameter each MIDI controller moves: VST3 has
    /// no other way to hand it a pedal or a wheel.
    fn read_controllers(&self) {
        if !self.buses.instrument {
            return;
        }
        let mapping = self.controller.cast::<IMidiMapping>();
        self.controllers.fill(|channel, controller| {
            let mut id = 0;
            // SAFETY: the mapping is alive, and `id` is a local.
            let found = unsafe { mapping.as_ref()?.getMidiControllerAssignment(0, channel, controller, &mut id) };
            (found == kResultOk).then_some(id)
        });
    }

    fn make_processor(
        &self,
        rate: f64,
        block: usize,
        bus_channels: u32,
        params_rx: mailbox::Receiver<(u32, f64)>,
        reported_tx: mailbox::Sender<(u32, f64)>,
    ) -> Processor {
        let active = |buses: &[Bus], main: Option<usize>| -> Vec<bool> {
            buses.iter().enumerate().map(|(i, _)| Some(i) == main).collect()
        };
        let instrument = self.buses.instrument.then(|| Instrument {
            controllers: self.controllers.clone(),
            through: Through::new(bus_channels as usize, self.latency),
            pending: Vec::with_capacity(PENDING),
        });
        let inputs = self.buses.inputs.iter().map(|b| if b.channels > 0 { b.channels as usize } else { 0 }).collect();
        let outputs = self.buses.outputs.iter().map(|b| if b.channels > 0 { b.channels as usize } else { 0 }).collect();
        Processor::new(
            self.processor.clone(),
            inputs,
            outputs,
            active(&self.buses.inputs, self.buses.main_input),
            active(&self.buses.outputs, Some(self.buses.main_output)),
            self.buses.main_input,
            self.buses.main_output,
            rate,
            block,
            params_rx,
            reported_tx,
            self.edits.clone(),
            self.editor_open.clone(),
            instrument,
        )
    }

    /// Re-reads every parameter from the controller, with the values and
    /// texts it reports now.
    pub(crate) fn read_params(&mut self) -> Vec<ParamState> {
        let units = unit_names(&self.controller);
        let count = unsafe { self.controller.getParameterCount() }.max(0);
        let mut params = Vec::new();
        for index in 0..count {
            // SAFETY: ParameterInfo is plain C data the controller fills in.
            let mut info: Vst3ParameterInfo = unsafe { std::mem::zeroed() };
            // SAFETY: the controller is alive, and the out-parameter is a local.
            if unsafe { self.controller.getParameterInfo(index, &mut info) } != kResultOk {
                continue;
            }
            use vst3::Steinberg::Vst::ParameterInfo_::ParameterFlags_;
            if info.flags & ParameterFlags_::kIsHidden != 0 {
                continue;
            }
            let id = info.id;
            let steps = info.stepCount.max(0) as u32;
            // SAFETY: the controller is alive.
            let current = normalized_value(unsafe { self.controller.getParamNormalized(id) });
            let value = if steps > 0 { current * f64::from(steps) } else { current };
            let default_normalized = normalized_value(info.defaultNormalizedValue);
            let default = if steps > 0 { default_normalized * f64::from(steps) } else { default_normalized };
            params.push(ParamState {
                id,
                name: wide_string(&info.title),
                module: units.get(&info.unitId).cloned().unwrap_or_default(),
                min: 0.0,
                max: if steps > 0 { f64::from(steps) } else { 1.0 },
                default,
                value,
                text: self.text_normalized(id, current).unwrap_or_else(|| format!("{current:.3}")),
                stepped: steps > 0,
                read_only: info.flags & ParameterFlags_::kIsReadOnly != 0,
            });
        }
        params
    }

    /// The parameter's value in the plugin's normalized range.
    fn normalized(&self, id: u32, value: f64) -> f64 {
        match self.params.iter().find(|p| p.id == id) {
            Some(p) if p.stepped && p.max > 0.0 => (value / p.max).clamp(0.0, 1.0),
            _ => value.clamp(0.0, 1.0),
        }
    }

    fn text_normalized(&mut self, id: u32, normalized: f64) -> Option<String> {
        let mut text = [0 as vst3::Steinberg::char16; 128];
        // SAFETY: the controller is alive, and the buffer is a local of the
        // size the API expects.
        let result = unsafe { self.controller.getParamStringByValue(id, normalized, &mut text) };
        (result == kResultOk).then(|| wide_string(&text))
    }

    /// The plugin's display text for a (host-scale) parameter value. Keeps the
    /// controller at the value when the host moved it.
    pub(crate) fn text(&mut self, id: u32, value: f64) -> Option<String> {
        let normalized = self.normalized(id, value);
        // SAFETY: the controller is alive.
        let current = unsafe { self.controller.getParamNormalized(id) };
        if (current - normalized).abs() > 1e-9 {
            // SAFETY: as above.
            unsafe { self.controller.setParamNormalized(id, normalized) };
        }
        self.text_normalized(id, normalized)
    }

    /// Every parameter's current value, on the host's scale.
    pub(crate) fn values(&mut self) -> Vec<(u32, f64)> {
        self.params
            .iter()
            .map(|p| {
                // SAFETY: the controller is alive.
                let normalized = normalized_value(unsafe { self.controller.getParamNormalized(p.id) });
                let value = if p.stepped { normalized * p.max } else { normalized };
                (p.id, value)
            })
            .collect()
    }

    pub(crate) fn save_state(&mut self) -> Result<Vec<u8>, String> {
        let component = MemoryStream::new();
        // SAFETY: both objects are alive for the calls, and the streams are ours.
        let saved = unsafe { self.component.getState(MemoryStream::as_ptr(&component)) };
        if saved != kResultOk {
            return Err(format!("{} could not save its state", self.api_info.name));
        }
        let mut bytes = component.take_bytes();
        if self.separate_controller {
            let controller = MemoryStream::new();
            // A controller may have no state of its own (it says so with a
            // failure result): the component's state is then all there is.
            // SAFETY: as above.
            let saved = unsafe { self.controller.getState(MemoryStream::as_ptr(&controller)) };
            let controller_bytes = if saved == kResultOk { controller.take_bytes() } else { Vec::new() };
            let mut out = (bytes.len() as u32).to_le_bytes().to_vec();
            out.append(&mut bytes);
            out.extend_from_slice(&controller_bytes);
            return Ok(out);
        }
        Ok(std::mem::take(&mut bytes))
    }

    pub(crate) fn load_state(&mut self, state: &[u8]) -> Result<(), String> {
        let split = if self.separate_controller {
            let len = state.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
            let len = len.ok_or_else(|| format!("{}: the state is cut short", self.api_info.name))?;
            let (component, rest) = state
                .get(4..4 + len)
                .map(|c| (c, &state[4 + len..]))
                .ok_or_else(|| format!("{}: the state is cut short", self.api_info.name))?;
            Some((component, rest))
        } else {
            None
        };
        let (component_bytes, controller_bytes) = match split {
            Some((component, controller)) => (component, Some(controller)),
            None => (state, None),
        };
        let component = MemoryStream::from_bytes(component_bytes);
        // SAFETY: the component is alive, and the stream is ours, alive for the call.
        let result = unsafe { self.component.setState(MemoryStream::as_ptr(&component)) };
        if result != kResultOk {
            return Err(format!("{} refused its state", self.api_info.name));
        }
        if let Some(controller_bytes) = controller_bytes {
            let component_again = MemoryStream::from_bytes(component_bytes);
            // SAFETY: as above.
            unsafe { self.controller.setComponentState(MemoryStream::as_ptr(&component_again)) };
            if !controller_bytes.is_empty() {
                let controller = MemoryStream::from_bytes(controller_bytes);
                // SAFETY: as above.
                unsafe { self.controller.setState(MemoryStream::as_ptr(&controller)) };
            }
        }
        self.params = self.read_params();
        Ok(())
    }

    /// Whether the controller offers an editor for our window platform.
    fn probe_editor(&mut self) -> bool {
        // SAFETY: the controller is alive; createView returns an owned
        // reference or null, released again here.
        let view = unsafe { ComPtr::from_raw(self.controller.createView(vst3::Steinberg::Vst::ViewType::kEditor)) };
        let Some(view) = view else { return false };
        // SAFETY: the view is alive, and the platform string is static.
        unsafe { view.isPlatformTypeSupported(PLATFORM) == kResultOk }
    }

    pub(crate) fn open_editor(&mut self, plugin: u64, title: &str) -> Result<(), String> {
        #[cfg(windows)]
        {
            if let Some(editor) = &self.editor {
                editor::show_plugin_window(editor.hwnd);
                return Ok(());
            }
            let hwnd = editor::create_plugin_window(title, plugin)?;
            let fail = |e: String| {
                editor::destroy_plugin_window(hwnd);
                e
            };
            // SAFETY: the controller is alive; the view is released below on failure.
            let view = unsafe { ComPtr::from_raw(self.controller.createView(vst3::Steinberg::Vst::ViewType::kEditor)) }
                .ok_or_else(|| fail(format!("{} has no editor", self.api_info.name)))?;
            // SAFETY: the view is alive, and the platform string is static.
            if unsafe { view.isPlatformTypeSupported(PLATFORM) } != kResultOk {
                return Err(fail(format!("{}'s editor cannot open here", self.api_info.name)));
            }
            let mut rect: ViewRect = unsafe { std::mem::zeroed() };
            // SAFETY: the view is alive, and `rect` is a local.
            let size = if unsafe { view.getSize(&mut rect) } == kResultOk {
                (
                    (i64::from(rect.right) - i64::from(rect.left)).max(0) as u32,
                    (i64::from(rect.bottom) - i64::from(rect.top)).max(0) as u32,
                )
            } else {
                (480, 320)
            };
            let frame = PlugFrame::new(move |w, h| editor::set_plugin_window_size(hwnd, w, h));
            // SAFETY: the view is alive, and the frame is kept alive below.
            unsafe {
                view.setFrame(PlugFrame::as_ptr(&frame));
                if view.attached(hwnd.0, PLATFORM) != kResultOk {
                    view.setFrame(std::ptr::null_mut());
                    return Err(fail(format!("{}'s editor could not open", self.api_info.name)));
                }
            }
            let size = {
                use vst3::Steinberg::{IPlugViewContentScaleSupport, IPlugViewContentScaleSupportTrait};
                if let Some(scaling) = view.cast::<IPlugViewContentScaleSupport>() {
                    // SAFETY: the view is alive; the scale is this window's.
                    unsafe { scaling.setContentScaleFactor(editor::window_scale(hwnd) as f32) };
                }
                let mut rect: ViewRect = unsafe { std::mem::zeroed() };
                // SAFETY: the view is alive, and `rect` is a local.
                if unsafe { view.getSize(&mut rect) } == kResultOk {
                    (
                        (i64::from(rect.right) - i64::from(rect.left)).max(0) as u32,
                        (i64::from(rect.bottom) - i64::from(rect.top)).max(0) as u32,
                    )
                } else {
                    size
                }
            };
            editor::set_plugin_window_size(hwnd, size.0, size.1);
            editor::show_plugin_window(hwnd);
            self.editor = Some(EditorState { view, _frame: frame, hwnd });
            self.editor_open.store(true, Ordering::Release);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (plugin, title);
            Err(format!("{}'s editor is not supported on this platform", self.api_info.name))
        }
    }

    /// The window its editor is in.
    pub(crate) fn window(&self) -> Option<isize> {
        #[cfg(windows)]
        return self.editor.as_ref().map(|e| e.hwnd.0 as isize);
        #[cfg(not(windows))]
        None
    }

    pub(crate) fn close_editor(&mut self) {
        #[cfg(windows)]
        if let Some(editor) = self.editor.take() {
            let EditorState { view, _frame, hwnd } = editor;
            // SAFETY: the view is alive; detach it before releasing it, and
            // destroy the window after the plugin is done with it.
            unsafe {
                view.removed();
                view.setFrame(std::ptr::null_mut());
            }
            drop(view);
            drop(_frame);
            editor::destroy_plugin_window(hwnd);
        }
        self.editor_open.store(false, Ordering::Release);
    }

    pub(crate) fn resize_editor(&mut self, width: u32, height: u32) {
        #[cfg(windows)]
        if let Some(editor) = &self.editor {
            let mut rect = ViewRect { left: 0, top: 0, right: width as i32, bottom: height as i32 };
            // SAFETY: the view is alive, and `rect` is a local.
            unsafe {
                editor.view.checkSizeConstraint(&mut rect);
                let _ = editor.view.onSize(&mut rect);
            }
            let (w, h) = (
                (i64::from(rect.right) - i64::from(rect.left)).max(0) as u32,
                (i64::from(rect.bottom) - i64::from(rect.top)).max(0) as u32,
            );
            editor::set_plugin_window_size(editor.hwnd, w, h);
        }
        #[cfg(not(windows))]
        let _ = (width, height);
    }

    /// Serves what the plugin asked of the owning thread.
    pub(crate) fn idle(&mut self) {
        if self.handler_state.editor_requested.swap(false, Ordering::AcqRel)
            && !self.editor_open.load(Ordering::Acquire)
        {
            let name = self.api_info.name.clone();
            let _ = self.open_editor(self.plugin, &name);
        }
        let flags = self.handler_state.restart.swap(0, Ordering::AcqRel);
        use vst3::Steinberg::Vst::RestartFlags_;
        if flags & RestartFlags_::kLatencyChanged != 0 {
            // SAFETY: the processor is alive; reading latency is a plain call.
            self.latency = unsafe { self.processor.getLatencySamples() };
        }
        if flags
            & (RestartFlags_::kParamTitlesChanged
                | RestartFlags_::kReloadComponent
                | RestartFlags_::kParamIDMappingChanged)
            != 0
        {
            self.params = self.read_params();
        }
        if flags & (RestartFlags_::kMidiCCAssignmentChanged | RestartFlags_::kReloadComponent) != 0 {
            self.read_controllers();
        }
        self.handler_state.parameters_changed.store(false, Ordering::Relaxed);
        self.handler_state.values_changed.store(false, Ordering::Relaxed);
        self.handler_state.dirty.store(false, Ordering::Relaxed);
    }

    /// Stops processing and deactivates, on this thread. The processor must
    /// already be back from the audio thread and dropped.
    pub(crate) fn deactivate(&mut self) {
        if self.processing {
            // SAFETY: the processor is alive, and no block is running: the
            // audio side returned the processor before this request.
            unsafe { self.processor.setProcessing(0) };
            self.processing = false;
        }
        if self.active {
            // SAFETY: processing stopped above.
            unsafe { self.component.setActive(0) };
            self.active = false;
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.close_editor();
        self.deactivate();
        // SAFETY: everything created is undone once, in reverse order, while
        // the COM pointers are still alive.
        unsafe {
            self.controller.setComponentHandler(std::ptr::null_mut());
            if let Some(connection) = &self.connection {
                connection.component.disconnect(ConnectionProxy::ptr(&connection.to_controller));
                connection.controller.disconnect(ConnectionProxy::ptr(&connection.to_component));
            }
            if self.separate_controller {
                self.controller.terminate();
            }
            self.component.terminate();
        }
    }
}

/// The controller of a component that is not its own: created from the class
/// it names, initialized.
fn create_controller(
    module: &Module,
    component: &ComPtr<IComponent>,
    context: *mut FUnknown,
) -> Result<(ComPtr<IEditController>, bool), String> {
    let mut controller_cid: TUID = [0; 16];
    // SAFETY: the component is alive, and the out-parameter is a local.
    if unsafe { component.getControllerClassId(&mut controller_cid) } != kResultOk {
        return Err("this plugin has no editor or parameters".into());
    }
    let controller: ComPtr<IEditController> =
        create(module, &controller_cid).ok_or("the plugin's controller could not be created")?;
    // SAFETY: the controller is alive, and the context is the host application.
    if unsafe { controller.initialize(context) } != kResultOk {
        return Err("the plugin's controller could not start".into());
    }
    Ok((controller, true))
}

/// Every parameter id the controller lists, hidden ones included (an editor
/// may edit a hidden parameter).
fn parameter_ids(controller: &ComPtr<IEditController>) -> Vec<u32> {
    // SAFETY: the controller is alive.
    let count = unsafe { controller.getParameterCount() }.max(0);
    let mut ids = Vec::new();
    for index in 0..count {
        let mut info: Vst3ParameterInfo = unsafe { std::mem::zeroed() };
        // SAFETY: the controller is alive, and the out-parameter is a local.
        if unsafe { controller.getParameterInfo(index, &mut info) } == kResultOk {
            ids.push(info.id);
        }
    }
    ids
}

/// Unit id to unit name, for the parameter's module path.
fn unit_names(controller: &ComPtr<IEditController>) -> std::collections::HashMap<i32, String> {
    use vst3::Steinberg::Vst::{IUnitInfo, IUnitInfoTrait};
    let mut names = std::collections::HashMap::new();
    let Some(units) = controller.cast::<IUnitInfo>() else { return names };
    // SAFETY: the unit info is alive.
    let count = unsafe { units.getUnitCount() }.max(0);
    for index in 0..count {
        let mut info: UnitInfo = unsafe { std::mem::zeroed() };
        // SAFETY: the unit info is alive, and the out-parameter is a local.
        if unsafe { units.getUnitInfo(index, &mut info) } == kResultOk {
            names.insert(info.id, wide_string(&info.name));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_without_a_main_input_is_an_instrument() {
        let bus = |main| Bus { channels: 2, main };
        assert_eq!(main_input(&[], false), (None, true));
        assert_eq!(main_input(&[bus(false)], true), (None, true), "a side input is not played into");
        assert_eq!(main_input(&[bus(false), bus(true)], true), (Some(1), false));
        assert_eq!(main_input(&[bus(false)], false), (Some(0), false), "an effect that does not say");
    }
}
