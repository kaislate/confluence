//! Host-side COM objects for a VST3 plugin: the host application it asks
//! about, the component handler that receives its edits, the memory stream
//! its state is saved through, and the parameter, event and editor objects it
//! calls during processing.
//!
//! The objects called from the audio thread (`ParameterChanges`,
//! `ParamValueQueue`, `EventList`) are allocated once when the processor is
//! made and only touch pre-sized storage afterwards: no allocation, no lock,
//! no free. Edits reported from other threads land in atomic slots.

#![allow(non_snake_case)]

use std::cell::{Cell, UnsafeCell};
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

use vst3::Steinberg::Vst::{
    Event, Event_, Event__type0, IAttributeList, IAttributeListTrait, IComponentHandler, IComponentHandler2,
    IComponentHandler2Trait, IComponentHandlerTrait, IEventList, IEventListTrait, IHostApplication,
    IHostApplicationTrait, IMessage, IMessageTrait, IParamValueQueue, IParamValueQueueTrait, IParameterChanges,
    IParameterChangesTrait, IPlugInterfaceSupport, IPlugInterfaceSupportTrait, NoteOffEvent, NoteOnEvent, ParamID,
    ParamValue, PolyPressureEvent, RestartFlags_, String128, TChar,
};
use vst3::Steinberg::{
    int32, int64, kInvalidArgument, kResultFalse, kResultOk, tresult, FIDString, IBStream, IBStreamTrait, IBStream_,
    IPlugFrame, IPlugFrameTrait, TUID,
};
use vst3::{Class, ComPtr, ComWrapper, Interface};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Copies `text` into a VST3 fixed string, NUL-terminated.
pub(crate) fn copy_wide(text: &str, out: &mut [TChar]) {
    if out.is_empty() {
        return;
    }
    let mut len = 0;
    for (unit, slot) in text.encode_utf16().zip(out.iter_mut()) {
        *slot = unit;
        len += 1;
    }
    let end = len.min(out.len() - 1);
    out[end] = 0;
}

/// A NUL-terminated VST3 fixed string as text.
pub(crate) fn wide_string(chars: &[TChar]) -> String {
    let len = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..len])
}

/// A NUL-terminated VST3 byte string as text.
pub(crate) fn c_string(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The host application a plugin asks about its host through.
pub(crate) struct HostApplication {
    pub name: String,
}

impl Class for HostApplication {
    type Interfaces = (IHostApplication, IPlugInterfaceSupport);
}

/// Whether the host calls the plugin interface `iid`, which plugins may ask
/// before relying on it.
fn calls_interface(iid: &[u8; 16]) -> bool {
    use vst3::Steinberg::Vst::{
        IAudioProcessor, IComponent, IConnectionPoint, IEditController, IMidiMapping, IProcessContextRequirements,
    };
    [
        IComponent::IID,
        IAudioProcessor::IID,
        IEditController::IID,
        IConnectionPoint::IID,
        IMidiMapping::IID,
        IProcessContextRequirements::IID,
    ]
    .contains(iid)
}

impl IPlugInterfaceSupportTrait for HostApplication {
    unsafe fn isPlugInterfaceSupported(&self, iid: *const TUID) -> tresult {
        if iid.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: `iid` is checked above and points to the caller's TUID.
        let iid = unsafe { *iid }.map(|b| b as u8);
        if calls_interface(&iid) {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

impl IHostApplicationTrait for HostApplication {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: `name` is checked above and points to the caller's String128.
        copy_wide(&self.name, unsafe { &mut *name });
        kResultOk
    }

    unsafe fn createInstance(&self, cid: *mut TUID, iid: *mut TUID, obj: *mut *mut c_void) -> tresult {
        if cid.is_null() || iid.is_null() || obj.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the pointers are checked above; the factory passes the ids
        // and result slot of its own call.
        let (cid, iid) = unsafe { ((*cid).map(|b| b as u8), (*iid).map(|b| b as u8)) };
        let created = if cid == IMessage::IID && iid == IMessage::IID {
            ComWrapper::new(Message::default()).to_com_ptr::<IMessage>().map(ComPtr::into_raw).map(|p| p as *mut c_void)
        } else if cid == IAttributeList::IID && iid == IAttributeList::IID {
            ComWrapper::new(AttributeList::default())
                .to_com_ptr::<IAttributeList>()
                .map(ComPtr::into_raw)
                .map(|p| p as *mut c_void)
        } else {
            None
        };
        let ok = created.is_some();
        // SAFETY: `obj` is checked above and is the caller's result slot.
        unsafe { *obj = created.unwrap_or(std::ptr::null_mut()) };
        if ok {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

/// A message a plugin exchanges with its host (editor context menus).
pub(crate) struct Message {
    id: Mutex<Option<CString>>,
    attributes: ComWrapper<AttributeList>,
}

impl Default for Message {
    fn default() -> Message {
        Message { id: Mutex::new(None), attributes: ComWrapper::new(AttributeList::default()) }
    }
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        lock(&self.id).as_ref().map_or(std::ptr::null(), |id| id.as_ptr())
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        // SAFETY: a non-null id is a NUL-terminated string, by the VST3 contract.
        let id = (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_owned());
        *lock(&self.id) = id;
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        self.attributes.as_com_ref::<IAttributeList>().map_or(std::ptr::null_mut(), |list| list.as_ptr())
    }
}

enum Attribute {
    Int(i64),
    Float(f64),
    String(Vec<TChar>),
    Binary(Vec<u8>),
}

/// The key/value store of a message.
#[derive(Default)]
pub(crate) struct AttributeList {
    values: Mutex<HashMap<CString, Attribute>>,
}

impl Class for AttributeList {
    type Interfaces = (IAttributeList,);
}

impl AttributeList {
    /// # Safety
    ///
    /// A non-null `id` is a NUL-terminated string.
    unsafe fn set(&self, id: *const c_char, value: Attribute) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the caller guarantees a non-null id is NUL-terminated.
        let key = unsafe { CStr::from_ptr(id) }.to_owned();
        lock(&self.values).insert(key, value);
        kResultOk
    }

    /// # Safety
    ///
    /// A non-null `id` is a NUL-terminated string.
    unsafe fn get(&self, id: *const c_char) -> Option<Attribute> {
        if id.is_null() {
            return None;
        }
        // SAFETY: as above.
        let key = unsafe { CStr::from_ptr(id) };
        lock(&self.values).get(key).map(|v| match v {
            Attribute::Int(v) => Attribute::Int(*v),
            Attribute::Float(v) => Attribute::Float(*v),
            Attribute::String(v) => Attribute::String(v.clone()),
            Attribute::Binary(v) => Attribute::Binary(v.clone()),
        })
    }
}

impl IAttributeListTrait for AttributeList {
    unsafe fn setInt(&self, id: *const c_char, value: int64) -> tresult {
        // SAFETY: passed through from the VST3 contract.
        unsafe { self.set(id, Attribute::Int(value)) }
    }

    unsafe fn getInt(&self, id: *const c_char, value: *mut int64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the id contract is the caller's; `value` is checked.
        match unsafe { self.get(id) } {
            Some(Attribute::Int(v)) => {
                // SAFETY: checked above.
                unsafe { *value = v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: *const c_char, value: f64) -> tresult {
        // SAFETY: passed through from the VST3 contract.
        unsafe { self.set(id, Attribute::Float(value)) }
    }

    unsafe fn getFloat(&self, id: *const c_char, value: *mut f64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: as `getInt`.
        match unsafe { self.get(id) } {
            Some(Attribute::Float(v)) => {
                // SAFETY: checked above.
                unsafe { *value = v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: *const c_char, string: *const TChar) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut chars = Vec::new();
        let mut cursor = string;
        // SAFETY: a non-null string is NUL-terminated, by the VST3 contract.
        unsafe {
            while *cursor != 0 {
                chars.push(*cursor);
                cursor = cursor.add(1);
            }
            self.set(id, Attribute::String(chars))
        }
    }

    unsafe fn getString(&self, id: *const c_char, string: *mut TChar, size_in_bytes: u32) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: as `getInt`.
        match unsafe { self.get(id) } {
            Some(Attribute::String(chars)) => {
                let capacity = size_in_bytes as usize / std::mem::size_of::<TChar>();
                if capacity == 0 {
                    return kResultFalse;
                }
                let len = chars.len().min(capacity - 1);
                // SAFETY: `string` is checked and holds `size_in_bytes`.
                unsafe {
                    std::ptr::copy_nonoverlapping(chars.as_ptr(), string, len);
                    *string.add(len) = 0;
                }
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setBinary(&self, id: *const c_char, data: *const c_void, size_in_bytes: u32) -> tresult {
        if data.is_null() && size_in_bytes != 0 {
            return kInvalidArgument;
        }
        let bytes = if size_in_bytes == 0 {
            &[]
        } else {
            // SAFETY: data is non-null and readable for size_in_bytes, per the contract.
            unsafe { std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize) }
        };
        // SAFETY: the id contract is the caller's.
        unsafe { self.set(id, Attribute::Binary(bytes.to_vec())) }
    }

    unsafe fn getBinary(&self, id: *const c_char, data: *mut *const c_void, size_in_bytes: *mut u32) -> tresult {
        if id.is_null() || data.is_null() || size_in_bytes.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: the id contract is the caller's; the out-parameters are checked.
        let key = unsafe { CStr::from_ptr(id) };
        match lock(&self.values).get(key) {
            Some(Attribute::Binary(bytes)) => {
                // The pointer stays valid while the attribute is not replaced.
                // SAFETY: both out-parameters are checked above.
                unsafe {
                    *data = bytes.as_ptr() as *const c_void;
                    *size_in_bytes = bytes.len() as u32;
                }
                kResultOk
            }
            _ => kResultFalse,
        }
    }
}

/// The most a plugin's state may take, guarding the engine against a runaway
/// or hostile writer.
const MAX_STATE_BYTES: usize = 64 << 20;

/// A memory-backed `IBStream`, for saving and restoring plugin state.
pub(crate) struct MemoryStream {
    data: Mutex<(Vec<u8>, usize)>,
}

impl MemoryStream {
    pub(crate) fn new() -> ComWrapper<MemoryStream> {
        Self::from_bytes(&[])
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> ComWrapper<MemoryStream> {
        ComWrapper::new(MemoryStream { data: Mutex::new((bytes.to_vec(), 0)) })
    }

    pub(crate) fn take_bytes(&self) -> Vec<u8> {
        std::mem::take(&mut lock(&self.data).0)
    }

    pub(crate) fn as_ptr(stream: &ComWrapper<MemoryStream>) -> *mut IBStream {
        stream.as_com_ref::<IBStream>().map_or(std::ptr::null_mut(), |s| s.as_ptr())
    }
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut c_void, num_bytes: int32, num_bytes_read: *mut int32) -> tresult {
        if !num_bytes_read.is_null() {
            // SAFETY: checked non-null.
            unsafe { *num_bytes_read = 0 };
        }
        if num_bytes < 0 || (buffer.is_null() && num_bytes != 0) {
            return kInvalidArgument;
        }
        let mut inner = lock(&self.data);
        let (data, pos) = &mut *inner;
        let count = (num_bytes as usize).min(data.len().saturating_sub(*pos));
        // SAFETY: the caller passed a buffer of `num_bytes`; `count` are readable.
        unsafe {
            if count != 0 {
                std::ptr::copy_nonoverlapping(data.as_ptr().add(*pos), buffer as *mut u8, count);
            }
            if !num_bytes_read.is_null() {
                *num_bytes_read = count as int32;
            }
        }
        *pos += count;
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, num_bytes: int32, num_bytes_written: *mut int32) -> tresult {
        if !num_bytes_written.is_null() {
            // SAFETY: checked non-null.
            unsafe { *num_bytes_written = 0 };
        }
        if num_bytes < 0 || (buffer.is_null() && num_bytes != 0) {
            return kInvalidArgument;
        }
        let count = num_bytes as usize;
        if count == 0 {
            return kResultOk;
        }
        // SAFETY: the caller passed `num_bytes` readable bytes.
        let bytes = unsafe { std::slice::from_raw_parts(buffer as *const u8, count) };
        let mut inner = lock(&self.data);
        let (data, pos) = &mut *inner;
        let Some(end) = pos.checked_add(count) else { return kResultFalse };
        if end > MAX_STATE_BYTES {
            return kResultFalse;
        }
        if data.len() < end {
            data.resize(end, 0);
        }
        data[*pos..end].copy_from_slice(bytes);
        *pos = end;
        if !num_bytes_written.is_null() {
            // SAFETY: checked non-null.
            unsafe { *num_bytes_written = count as int32 };
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let mut inner = lock(&self.data);
        let base = match mode as IBStream_::IStreamSeekMode {
            IBStream_::IStreamSeekMode_::kIBSeekSet => 0,
            IBStream_::IStreamSeekMode_::kIBSeekCur => inner.1 as i64,
            IBStream_::IStreamSeekMode_::kIBSeekEnd => inner.0.len() as i64,
            _ => return kInvalidArgument,
        };
        let Some(target) = base.checked_add(pos) else { return kInvalidArgument };
        if target < 0 || target as usize > MAX_STATE_BYTES {
            return kInvalidArgument;
        }
        inner.1 = target as usize;
        if !result.is_null() {
            // SAFETY: checked non-null.
            unsafe { *result = target };
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        // SAFETY: checked non-null.
        unsafe { *pos = lock(&self.data).1 as int64 };
        kResultOk
    }
}

/// A fixed-capacity `IEventList`. The input list stays empty; the output list
/// keeps what the plugin writes until the block ends, then drops it.
pub(crate) struct EventList {
    events: Box<[UnsafeCell<Event>]>,
    count: AtomicUsize,
}

// SAFETY: the list is called from the thread that processes the plugin, one
// call at a time; the count orders access to the slots.
unsafe impl Send for EventList {}
// SAFETY: as above.
unsafe impl Sync for EventList {}

impl EventList {
    pub(crate) fn new(capacity: usize) -> ComWrapper<EventList> {
        let capacity = capacity.max(1);
        let events = (0..capacity).map(|_| UnsafeCell::new(unsafe { std::mem::zeroed() })).collect();
        ComWrapper::new(EventList { events, count: AtomicUsize::new(0) })
    }

    pub(crate) fn as_ptr(list: &ComWrapper<EventList>) -> *mut IEventList {
        list.as_com_ref::<IEventList>().map_or(std::ptr::null_mut(), |l| l.as_ptr())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.count.load(Ordering::Relaxed) == 0
    }

    pub(crate) fn clear(&self) {
        self.count.store(0, Ordering::Relaxed);
    }

    pub(crate) fn len(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }

    /// Queues the pressure on one key. Fixed storage only, as for a note.
    pub(crate) fn push_pressure(&self, channel: u8, key: u8, pressure: u8) {
        // SAFETY: Event is plain C data.
        let mut event: Event = unsafe { std::mem::zeroed() };
        event.r#type = Event_::EventTypes_::kPolyPressureEvent as u16;
        event.__field0 = Event__type0 {
            polyPressure: PolyPressureEvent {
                channel: i16::from(channel),
                pitch: i16::from(key),
                pressure: f32::from(pressure) / 127.0,
                noteId: -1,
            },
        };
        // SAFETY: as for a note.
        let _ = unsafe { self.addEvent(std::ptr::from_mut(&mut event)) };
    }

    /// Queues a note as a VST3 note event (the form a plugin's MIDI input
    /// takes here). Fixed storage only: no allocation, no lock.
    pub(crate) fn push_note(&self, on: bool, channel: u8, key: u8, velocity: u8) {
        let mut event: Event = unsafe { std::mem::zeroed() };
        event.busIndex = 0;
        event.sampleOffset = 0;
        event.ppqPosition = 0.0;
        event.flags = 0;
        let velocity = f32::from(velocity) / 127.0;
        if on {
            event.r#type = Event_::EventTypes_::kNoteOnEvent as u16;
            event.__field0 = Event__type0 {
                noteOn: NoteOnEvent {
                    channel: i16::from(channel),
                    pitch: i16::from(key),
                    tuning: 0.0,
                    velocity,
                    length: 0,
                    noteId: -1,
                },
            };
        } else {
            event.r#type = Event_::EventTypes_::kNoteOffEvent as u16;
            event.__field0 = Event__type0 {
                noteOff: NoteOffEvent {
                    channel: i16::from(channel),
                    pitch: i16::from(key),
                    velocity,
                    noteId: -1,
                    tuning: 0.0,
                },
            };
        }
        // SAFETY: the list is the processing thread's, called one event at a
        // time; `addEvent` copies the event into the list's own storage.
        let _ = unsafe { self.addEvent(std::ptr::from_mut(&mut event)) };
    }
}

impl Class for EventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> int32 {
        self.count.load(Ordering::Relaxed) as int32
    }

    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        if e.is_null() || index < 0 || index as usize >= self.count.load(Ordering::Relaxed) {
            return kInvalidArgument;
        }
        // SAFETY: the index is inside the written range, and the caller owns `e`.
        unsafe { *e = *self.events[index as usize].get() };
        kResultOk
    }

    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        if e.is_null() {
            return kInvalidArgument;
        }
        let index = self.count.load(Ordering::Relaxed);
        if index >= self.events.len() {
            return kResultFalse;
        }
        // SAFETY: the index is free (single threading thread), and `e` is the caller's event.
        unsafe { *self.events[index].get() = *e };
        self.count.store(index + 1, Ordering::Relaxed);
        kResultOk
    }
}

/// One parameter's queue of sample-timed values inside an
/// `IParameterChanges`. The storage is sized when it is made.
pub(crate) struct ParamValueQueue {
    id: AtomicU32,
    offsets: Box<[AtomicI32]>,
    values: Box<[AtomicU64]>,
    count: AtomicUsize,
}

// SAFETY: the queue is used from the thread that processes the plugin; its
// atomics order the fields. Multiple threads only ever write whole values.
unsafe impl Send for ParamValueQueue {}
// SAFETY: as above.
unsafe impl Sync for ParamValueQueue {}

impl ParamValueQueue {
    fn new(points: usize) -> ComWrapper<ParamValueQueue> {
        let points = points.max(1);
        ComWrapper::new(ParamValueQueue {
            id: AtomicU32::new(0),
            offsets: (0..points).map(|_| AtomicI32::new(0)).collect(),
            values: (0..points).map(|_| AtomicU64::new(0)).collect(),
            count: AtomicUsize::new(0),
        })
    }

    fn as_ptr(queue: &ComWrapper<ParamValueQueue>) -> *mut IParamValueQueue {
        queue.as_com_ref::<IParamValueQueue>().map_or(std::ptr::null_mut(), |q| q.as_ptr())
    }

    fn reset(&self, id: u32) {
        self.id.store(id, Ordering::Relaxed);
        self.count.store(0, Ordering::Relaxed);
    }

    fn push(&self, offset: i32, value: f64) -> bool {
        let index = self.count.load(Ordering::Relaxed);
        if index >= self.offsets.len() {
            return false;
        }
        self.offsets[index].store(offset, Ordering::Relaxed);
        self.values[index].store(value.to_bits(), Ordering::Relaxed);
        self.count.store(index + 1, Ordering::Relaxed);
        true
    }

    fn id(&self) -> u32 {
        self.id.load(Ordering::Relaxed)
    }

    fn point(&self, index: usize) -> Option<(i32, f64)> {
        if index >= self.count.load(Ordering::Relaxed) {
            return None;
        }
        Some((self.offsets[index].load(Ordering::Relaxed), f64::from_bits(self.values[index].load(Ordering::Relaxed))))
    }
}

impl Class for ParamValueQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamValueQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id()
    }

    unsafe fn getPointCount(&self) -> int32 {
        self.count.load(Ordering::Relaxed) as int32
    }

    unsafe fn getPoint(&self, index: int32, sample_offset: *mut int32, value: *mut f64) -> tresult {
        if index < 0 || sample_offset.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        let Some((offset, v)) = self.point(index as usize) else { return kInvalidArgument };
        // SAFETY: both out-parameters are checked above.
        unsafe {
            *sample_offset = offset;
            *value = v;
        }
        kResultOk
    }

    unsafe fn addPoint(&self, sample_offset: int32, value: f64, index: *mut int32) -> tresult {
        if index.is_null() || sample_offset < 0 {
            return kInvalidArgument;
        }
        let at = self.count.load(Ordering::Relaxed);
        if !self.push(sample_offset, value) {
            return kResultFalse;
        }
        // SAFETY: checked above.
        unsafe { *index = at as int32 };
        kResultOk
    }
}

/// The `IParameterChanges` a VST3 processor reads input automation from and
/// writes its own parameter changes to.
pub(crate) struct ParameterChanges {
    queues: Box<[ComWrapper<ParamValueQueue>]>,
    used: AtomicUsize,
}

// SAFETY: as `ParamValueQueue`: used from the processing thread, with the
// queue count ordering access.
unsafe impl Send for ParameterChanges {}
// SAFETY: as above.
unsafe impl Sync for ParameterChanges {}

impl ParameterChanges {
    pub(crate) fn new(queues: usize, points: usize) -> ComWrapper<ParameterChanges> {
        let queues: Box<[ComWrapper<ParamValueQueue>]> =
            (0..queues.max(1)).map(|_| ParamValueQueue::new(points)).collect();
        ComWrapper::new(ParameterChanges { queues, used: AtomicUsize::new(0) })
    }

    pub(crate) fn as_ptr(changes: &ComWrapper<ParameterChanges>) -> *mut IParameterChanges {
        changes.as_com_ref::<IParameterChanges>().map_or(std::ptr::null_mut(), |c| c.as_ptr())
    }

    /// Forgets every queue: a block starts empty.
    pub(crate) fn clear(&self) {
        self.used.store(0, Ordering::Relaxed);
    }

    /// Adds one point for `id`, opening a queue if this block has none yet.
    pub(crate) fn push(&self, id: u32, offset: i32, value: f64) -> bool {
        let used = self.used.load(Ordering::Relaxed);
        for index in 0..used {
            if self.queues[index].id() == id {
                return self.queues[index].push(offset, value);
            }
        }
        if used >= self.queues.len() {
            return false;
        }
        self.queues[used].reset(id);
        let pushed = self.queues[used].push(offset, value);
        self.used.store(used + 1, Ordering::Relaxed);
        pushed
    }

    /// Adds a point for `id` one sample after its last one, so that several in
    /// one block arrive in turn. When there is no more room the last point
    /// takes the value: where it ends up matters most.
    pub(crate) fn push_next(&self, id: u32, value: f64, frames: usize) -> bool {
        let used = self.used.load(Ordering::Relaxed);
        let Some(queue) = self.queues[..used].iter().find(|q| q.id() == id) else { return self.push(id, 0, value) };
        let last = queue.count.load(Ordering::Relaxed).saturating_sub(1);
        let next = queue.point(last).map_or(0, |(offset, _)| offset + 1);
        if (next as usize) >= frames || !queue.push(next, value) {
            queue.values[last].store(value.to_bits(), Ordering::Relaxed);
        }
        true
    }

    /// Every point written by the plugin this block: (id, offset, value).
    pub(crate) fn drain(&self, out: &mut Vec<(u32, i32, f64)>) {
        out.clear();
        for index in 0..self.used.load(Ordering::Relaxed) {
            let queue = &self.queues[index];
            let id = queue.id();
            let mut point = 0;
            while let Some((offset, value)) = queue.point(point) {
                out.push((id, offset, value));
                point += 1;
            }
        }
    }
}

impl Class for ParameterChanges {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for ParameterChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        self.used.load(Ordering::Relaxed) as int32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        if index < 0 || index as usize >= self.used.load(Ordering::Relaxed) {
            return std::ptr::null_mut();
        }
        ParamValueQueue::as_ptr(&self.queues[index as usize])
    }

    unsafe fn addParameterData(&self, id: *const ParamID, index: *mut int32) -> *mut IParamValueQueue {
        if id.is_null() || index.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: both pointers are checked above.
        let wanted = unsafe { *id };
        let used = self.used.load(Ordering::Relaxed);
        for at in 0..used {
            if self.queues[at].id() == wanted {
                // SAFETY: checked above.
                unsafe { *index = at as int32 };
                return ParamValueQueue::as_ptr(&self.queues[at]);
            }
        }
        if used >= self.queues.len() {
            return std::ptr::null_mut();
        }
        self.queues[used].reset(wanted);
        self.used.store(used + 1, Ordering::Relaxed);
        // SAFETY: checked above.
        unsafe { *index = used as int32 };
        ParamValueQueue::as_ptr(&self.queues[used])
    }
}

/// Controllers a VST3 plugin can map to parameters: the 128 of MIDI, then the
/// pressure of a channel, then the pitch wheel.
const CONTROLLERS: usize = 130;
const PRESSURE: usize = 128;
const BEND: usize = 129;
/// No parameter.
const UNMAPPED: u32 = u32::MAX;

/// Which parameter each controller of each MIDI channel moves. The plugin
/// thread fills it from the plugin; the audio thread reads it.
pub(crate) struct ControllerMap(Box<[AtomicU32]>);

impl ControllerMap {
    pub(crate) fn new() -> ControllerMap {
        ControllerMap((0..16 * CONTROLLERS).map(|_| AtomicU32::new(UNMAPPED)).collect())
    }

    /// Asks `assigned` for every channel and controller.
    pub(crate) fn fill(&self, assigned: impl Fn(i16, i16) -> Option<u32>) {
        for (i, id) in self.0.iter().enumerate() {
            let param = assigned((i / CONTROLLERS) as i16, (i % CONTROLLERS) as i16);
            id.store(param.unwrap_or(UNMAPPED), Ordering::Relaxed);
        }
    }

    /// The parameter a MIDI message moves, and to where (0 to 1).
    pub(crate) fn change(&self, status: u8, a: u8, b: u8) -> Option<(u32, f64)> {
        let (controller, value) = match status & 0xF0 {
            0xB0 => (usize::from(a & 127), f64::from(b & 127) / 127.0),
            0xD0 => (PRESSURE, f64::from(a & 127) / 127.0),
            0xE0 => {
                // The wheel's middle (8192) is exactly a half.
                let at = f64::from(u16::from(b & 127) << 7 | u16::from(a & 127)) - 8192.0;
                (BEND, 0.5 + at / if at < 0.0 { 16384.0 } else { 16382.0 })
            }
            _ => return None,
        };
        let id = self.0[usize::from(status & 0x0F) * CONTROLLERS + controller].load(Ordering::Relaxed);
        (id != UNMAPPED).then_some((id, value))
    }
}

/// One parameter's atomic edit slot: whoever edits writes the value and marks
/// it; the processing thread takes it.
struct EditSlot {
    value: AtomicU64,
    dirty: AtomicBool,
}

/// The handler's edit slots, by parameter, shared with the plugin and the
/// processor. Written from the editor or audio thread without a lock.
pub(crate) struct EditSlots {
    slots: Box<[EditSlot]>,
    /// Parameter id of each slot, in slot order.
    ids: Box<[u32]>,
    /// (parameter id, slot), sorted by id for a lookup without allocation.
    index: Box<[(u32, u32)]>,
    /// Slots marked dirty, so a block with no edits scans nothing.
    dirty: AtomicUsize,
}

impl EditSlots {
    pub(crate) fn new(ids: &[u32]) -> EditSlots {
        let slots: Box<[EditSlot]> =
            (0..ids.len()).map(|_| EditSlot { value: AtomicU64::new(0), dirty: AtomicBool::new(false) }).collect();
        let mut index: Vec<(u32, u32)> = ids.iter().enumerate().map(|(i, &id)| (id, i as u32)).collect();
        index.sort_unstable();
        EditSlots { slots, ids: ids.into(), index: index.into_boxed_slice(), dirty: AtomicUsize::new(0) }
    }

    /// How many parameter slots there are.
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    /// Records `value` for `id`; an unknown parameter is ignored.
    fn record(&self, id: u32, value: f64) {
        let Ok(at) = self.index.binary_search_by_key(&id, |(id, _)| *id) else { return };
        let slot = &self.slots[self.index[at].1 as usize];
        slot.value.store(value.to_bits(), Ordering::Release);
        if !slot.dirty.swap(true, Ordering::AcqRel) {
            self.dirty.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Takes every edit recorded since the last call into `out` (which is
    /// cleared). Allocates nothing when `out` has room.
    pub(crate) fn is_empty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed) == 0
    }

    pub(crate) fn take(&self, out: &mut Vec<(u32, f64)>) {
        out.clear();
        if self.dirty.load(Ordering::Relaxed) == 0 {
            return;
        }
        for (at, slot) in self.slots.iter().enumerate() {
            if slot.dirty.swap(false, Ordering::AcqRel) {
                self.dirty.fetch_sub(1, Ordering::Relaxed);
                out.push((self.ids[at], f64::from_bits(slot.value.load(Ordering::Acquire))));
            }
        }
    }
}

/// What the plugin reported through its component handler since the host
/// last looked.
#[derive(Default)]
pub(crate) struct HandlerState {
    pub restart: AtomicI32,
    pub values_changed: AtomicBool,
    pub parameters_changed: AtomicBool,
    pub editor_requested: AtomicBool,
    pub dirty: AtomicBool,
}

/// Receives edits the controller reports (from its editor, or from a plugin's
/// own automation), plus restart and metadata requests.
pub(crate) struct ComponentHandler {
    pub edits: std::sync::Arc<EditSlots>,
    pub state: std::sync::Arc<HandlerState>,
}

impl Class for ComponentHandler {
    type Interfaces = (IComponentHandler, IComponentHandler2);
}

impl IComponentHandlerTrait for ComponentHandler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value_normalized: ParamValue) -> tresult {
        // A value a hair past an end by rounding is that end; one further out
        // is not a value.
        if !value_normalized.is_finite() || !(-1e-6..=1.0 + 1e-6).contains(&value_normalized) {
            return kInvalidArgument;
        }
        self.edits.record(id, value_normalized.clamp(0.0, 1.0));
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        if flags & RestartFlags_::kParamValuesChanged != 0 {
            self.state.values_changed.store(true, Ordering::Release);
        }
        if flags
            & (RestartFlags_::kParamTitlesChanged
                | RestartFlags_::kReloadComponent
                | RestartFlags_::kMidiCCAssignmentChanged
                | RestartFlags_::kParamIDMappingChanged)
            != 0
        {
            self.state.parameters_changed.store(true, Ordering::Release);
        }
        self.state.restart.fetch_or(flags, Ordering::AcqRel);
        kResultOk
    }
}

impl IComponentHandler2Trait for ComponentHandler {
    unsafe fn setDirty(&self, state: vst3::Steinberg::TBool) -> tresult {
        self.state.dirty.store(state != 0, Ordering::Release);
        kResultOk
    }

    unsafe fn requestOpenEditor(&self, name: FIDString) -> tresult {
        let editor = name.is_null()
            // SAFETY: a non-null name is NUL-terminated, by the VST3 contract.
            || unsafe { CStr::from_ptr(name) } == unsafe { CStr::from_ptr(vst3::Steinberg::Vst::ViewType::kEditor) };
        if !editor {
            return kResultFalse;
        }
        self.state.editor_requested.store(true, Ordering::Release);
        kResultOk
    }

    unsafe fn startGroupEdit(&self) -> tresult {
        kResultFalse
    }

    unsafe fn finishGroupEdit(&self) -> tresult {
        kResultFalse
    }
}

/// The `IPlugFrame` an editor view asks to be resized through.
pub(crate) struct PlugFrame {
    resize: Box<dyn Fn(u32, u32) -> bool>,
    resizing: Cell<bool>,
}

impl PlugFrame {
    pub(crate) fn new(resize: impl Fn(u32, u32) -> bool + 'static) -> ComWrapper<PlugFrame> {
        ComWrapper::new(PlugFrame { resize: Box::new(resize), resizing: Cell::new(false) })
    }

    pub(crate) fn as_ptr(frame: &ComWrapper<PlugFrame>) -> *mut IPlugFrame {
        frame.as_com_ref::<IPlugFrame>().map_or(std::ptr::null_mut(), |f| f.as_ptr())
    }
}

impl Class for PlugFrame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for PlugFrame {
    unsafe fn resizeView(
        &self,
        view: *mut vst3::Steinberg::IPlugView,
        new_size: *mut vst3::Steinberg::ViewRect,
    ) -> tresult {
        if view.is_null() || new_size.is_null() {
            return kInvalidArgument;
        }
        if self.resizing.get() {
            return kResultFalse;
        }
        // SAFETY: both pointers are checked above and belong to the caller.
        let mut rect = unsafe { *new_size };
        let width = (i64::from(rect.right) - i64::from(rect.left)).max(0) as u32;
        let height = (i64::from(rect.bottom) - i64::from(rect.top)).max(0) as u32;
        self.resizing.set(true);
        let resized = (self.resize)(width, height);
        self.resizing.set(false);
        if !resized {
            return kResultFalse;
        }
        rect.left = 0;
        rect.top = 0;
        rect.right = width as i32;
        rect.bottom = height as i32;
        // SAFETY: the view is the caller's live view, and `rect` is a local.
        unsafe { ((*(*view).vtbl).onSize)(view, &mut rect) };
        kResultOk
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::assert_no_alloc;

    use super::*;

    // The no-allocation checks below need the disabler installed.
    #[global_allocator]
    static ALLOC: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

    #[test]
    fn parameter_changes_push_and_drain_without_allocating() {
        let changes = ParameterChanges::new(8, 4);
        let mut drained = Vec::with_capacity(64);
        assert_no_alloc(|| {
            changes.clear();
            for id in 0..8u32 {
                assert!(changes.push(id, 0, f64::from(id)));
            }
            changes.drain(&mut drained);
        });
        assert_eq!(drained.len(), 8);
        assert_eq!(drained[3], (3, 0, 3.0));
    }

    #[test]
    fn edit_slots_record_and_take_without_allocating() {
        let ids: Vec<u32> = (0..64).collect();
        let slots = EditSlots::new(&ids);
        let mut out = Vec::with_capacity(64);
        assert_no_alloc(|| {
            slots.record(5, 0.5);
            slots.record(63, 1.0);
            slots.take(&mut out);
        });
        assert_eq!(out, [(5, 0.5), (63, 1.0)]);
        assert_no_alloc(|| {
            slots.take(&mut out);
        });
        assert!(out.is_empty());
    }

    #[test]
    fn event_list_adds_without_allocating() {
        let list = EventList::new(4);
        let event: Event = unsafe { std::mem::zeroed() };
        assert_no_alloc(|| {
            list.clear();
            for _ in 0..4 {
                assert_eq!(unsafe { list.addEvent(std::ptr::from_ref(&event).cast_mut()) }, kResultOk);
            }
        });
        assert_eq!(unsafe { list.getEventCount() }, 4);
        // Past its capacity it refuses instead of growing.
        assert_eq!(unsafe { list.addEvent(std::ptr::from_ref(&event).cast_mut()) }, kResultFalse);
    }

    #[test]
    fn note_events_queue_without_allocating() {
        let list = EventList::new(4);
        assert_no_alloc(|| {
            list.clear();
            list.push_note(true, 0, 60, 100);
            list.push_note(false, 0, 60, 0);
        });
        assert_eq!(unsafe { list.getEventCount() }, 2);
    }

    #[test]
    fn controllers_find_their_parameters_without_allocating() {
        let map = ControllerMap::new();
        assert_eq!(map.change(0xB0, 64, 127), None, "nothing is mapped yet");
        map.fill(|channel, controller| match (channel, controller) {
            (0, 64) => Some(7),
            (3, 1) => Some(8),
            (_, 128) => Some(9),
            (_, 129) => Some(10),
            _ => None,
        });
        assert_no_alloc(|| {
            assert_eq!(map.change(0xB0, 64, 127), Some((7, 1.0)));
            assert_eq!(map.change(0xB0, 64, 0), Some((7, 0.0)));
            assert_eq!(map.change(0xB1, 64, 127), None, "another channel");
            assert_eq!(map.change(0xB3, 1, 127), Some((8, 1.0)));
            assert_eq!(map.change(0xD5, 127, 0), Some((9, 1.0)), "pressure is in the second byte");
            assert_eq!(map.change(0xE0, 0, 64), Some((10, 0.5)), "the wheel at rest");
            assert_eq!(map.change(0xE0, 0, 0), Some((10, 0.0)));
            assert_eq!(map.change(0xE0, 127, 127), Some((10, 1.0)));
            assert_eq!(map.change(0x90, 60, 100), None, "a note is not a controller");
        });
        map.fill(|_, _| None);
        assert_eq!(map.change(0xB0, 64, 127), None, "the plugin took it back");
    }

    #[test]
    fn several_moves_of_a_controller_arrive_in_turn() {
        let changes = ParameterChanges::new(2, 3);
        let mut out = Vec::with_capacity(8);
        assert_no_alloc(|| {
            for v in [0.1, 0.2, 0.3, 0.4] {
                assert!(changes.push_next(5, v, 64));
            }
            changes.drain(&mut out);
        });
        assert_eq!(out, [(5, 0, 0.1), (5, 1, 0.2), (5, 2, 0.4)], "the last always lands");
        changes.clear();
        changes.push_next(5, 0.1, 1);
        changes.push_next(5, 0.9, 1);
        changes.drain(&mut out);
        assert_eq!(out, [(5, 0, 0.9)], "never past the block");
    }

    #[test]
    fn a_key_pressed_harder_is_an_event() {
        let list = EventList::new(2);
        assert_no_alloc(|| list.push_pressure(2, 60, 127));
        let mut e: Event = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { list.getEvent(0, &mut e) }, kResultOk);
        assert_eq!(e.r#type, Event_::EventTypes_::kPolyPressureEvent as u16);
        let p = unsafe { e.__field0.polyPressure };
        assert_eq!((p.channel, p.pitch, p.pressure), (2, 60, 1.0));
    }
}
