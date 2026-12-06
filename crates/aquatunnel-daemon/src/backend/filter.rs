//! Raw bindings for the multiport filter, which has no safe wrapper in pipewire-rs.
#![allow(unsafe_code)]

use std::{
    ffi::{CStr, c_void},
    io,
    num::NonZeroU32,
    ptr::{self, NonNull},
    slice,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

use pipewire::{
    core::Core,
    properties::properties,
    spa::sys::{SPA_CHUNK_FLAG_CORRUPTED, SPA_CHUNK_FLAG_EMPTY, spa_chunk, spa_io_position},
    sys::*,
};

use crate::dsp::{Block, MAX_FRAMES, Mixer, SLOTS};

pub(super) const NAME: &str = "aquatunnel-mixer";
pub(super) const CAPTURE: [&str; SLOTS] = ["mic-1", "mic-2", "mic-3"];
pub(super) const PLAYBACK: [&str; 2] = ["playback-left", "playback-right"];
pub(super) const RECORDING: &str = "recording";
pub(super) const OUTPUTS: [[&str; 2]; SLOTS] = [
    ["out-1-left", "out-1-right"],
    ["out-2-left", "out-2-right"],
    ["out-3-left", "out-3-right"],
];

struct Ports {
    capture: [*mut c_void; SLOTS],
    playback: [*mut c_void; 2],
    recording: *mut c_void,
    outputs: [[*mut c_void; 2]; SLOTS],
}

struct Callback<'a, 'm> {
    ports: Ports,
    mixer: &'a mut Mixer<'m>,
    missed: &'a AtomicU64,
}

pub(super) struct Filter<'a, 'm> {
    raw: NonNull<pw_filter>,
    // PipeWire keeps the addresses of both allocations until destruction.
    _callback: Box<Callback<'a, 'm>>,
    _hook: Box<pipewire::spa::sys::spa_hook>,
    _core: &'a Core,
}

impl<'a, 'm> Filter<'a, 'm> {
    pub(super) fn connect(
        core: &'a Core,
        mixer: &'a mut Mixer<'m>,
        missed: &'a AtomicU64,
    ) -> io::Result<Self> {
        static EVENTS: pw_filter_events = pw_filter_events {
            version: PW_VERSION_FILTER_EVENTS,
            destroy: None,
            state_changed: None,
            io_changed: None,
            param_changed: None,
            add_buffer: None,
            remove_buffer: None,
            process: Some(process),
            drained: None,
            command: None,
        };
        // SAFETY: The safe Core borrow outlives the filter. PipeWire takes
        // ownership of the properties, and the name has static storage.
        let raw = unsafe {
            pw_filter_new(
                core.as_raw_ptr(),
                c"Aquatunnel mixer".as_ptr(),
                properties! {
                    "node.name" => NAME,
                    "media.class" => "Audio/Filter",
                    "wireplumber.is-virtual" => "true",
                    "node.virtual" => "true",
                    "node.autoconnect" => "false",
                }
                .into_raw(),
            )
        };
        let raw = NonNull::new(raw).ok_or_else(io::Error::last_os_error)?;

        let mut filter = Self {
            raw,
            _core: core,
            _callback: Box::new(Callback {
                ports: Ports {
                    capture: [ptr::null_mut(); SLOTS],
                    playback: [ptr::null_mut(); 2],
                    recording: ptr::null_mut(),
                    outputs: [[ptr::null_mut(); 2]; SLOTS],
                },
                mixer,
                missed,
            }),
            // SAFETY: A zeroed spa_hook is its required initial state.
            _hook: Box::new(unsafe { std::mem::zeroed() }),
        };
        let ports = &mut filter._callback.ports;
        for (port, name) in ports.capture.iter_mut().zip(CAPTURE) {
            *port = add_port(raw, false, name)?;
        }
        for (port, name) in ports.playback.iter_mut().zip(PLAYBACK) {
            *port = add_port(raw, false, name)?;
        }
        ports.recording = add_port(raw, true, RECORDING)?;
        for (ports, names) in ports.outputs.iter_mut().zip(OUTPUTS) {
            for (port, name) in ports.iter_mut().zip(names) {
                *port = add_port(raw, true, name)?;
            }
        }
        // SAFETY: Port handles are fully initialized before processing starts.
        // The boxed data and hook have stable addresses and outlive callbacks.
        // Only this graph's serial RT callback accesses the borrowed Mixer.
        let result = unsafe {
            pw_filter_add_listener(
                raw.as_ptr(),
                &raw mut *filter._hook,
                &EVENTS,
                (&raw mut *filter._callback).cast(),
            );
            pw_filter_connect(
                raw.as_ptr(),
                pw_filter_flags_PW_FILTER_FLAG_RT_PROCESS,
                ptr::null_mut(),
                0,
            )
        };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(-result));
        }
        Ok(filter)
    }

    pub(super) fn id(&self) -> Option<u32> {
        // SAFETY: Only the control thread calls this on its live filter.
        let id = unsafe { pw_filter_get_node_id(self.raw.as_ptr()) };
        (id != u32::MAX).then_some(id)
    }

    pub(super) fn error(&self) -> Option<String> {
        let mut message = ptr::null();
        // SAFETY: The error string, if provided, is valid until the control
        // thread changes the filter state. Copy it before returning.
        unsafe {
            let state = pw_filter_get_state(self.raw.as_ptr(), &raw mut message);
            (state == pw_filter_state_PW_FILTER_STATE_ERROR).then(|| {
                if message.is_null() {
                    "unknown filter error".into()
                } else {
                    CStr::from_ptr(message).to_string_lossy().into_owned()
                }
            })
        }
    }
}

impl Drop for Filter<'_, '_> {
    fn drop(&mut self) {
        // SAFETY: The creator thread destroys the filter once. PipeWire
        // disconnects it from the data loop before returning. Release callback
        // storage and the exclusive mixer borrow only after that point.
        unsafe { pw_filter_destroy(self.raw.as_ptr()) };
    }
}

fn add_port(filter: NonNull<pw_filter>, output: bool, name: &str) -> io::Result<*mut c_void> {
    use pipewire::spa::sys::{SPA_DIRECTION_INPUT, SPA_DIRECTION_OUTPUT};
    let direction = if output {
        SPA_DIRECTION_OUTPUT
    } else {
        SPA_DIRECTION_INPUT
    };
    // SAFETY: The caller owns an unconnected live filter. PipeWire takes
    // ownership of the port properties and keeps the returned handle alive.
    let port = unsafe {
        pw_filter_add_port(
            filter.as_ptr(),
            direction,
            pw_filter_port_flags_PW_FILTER_PORT_FLAG_MAP_BUFFERS,
            1,
            properties! {
                "format.dsp" => "32 bit float mono audio",
                "port.name" => name,
            }
            .into_raw(),
            ptr::null_mut(),
            0,
        )
    };
    NonNull::new(port)
        .map(NonNull::as_ptr)
        .ok_or_else(io::Error::last_os_error)
}

// A dequeued buffer stays owned by the callback until Drop queues it.
struct CycleBuffer {
    port: *mut c_void,
    raw: NonNull<pw_buffer>,
    data: *mut u8,
    chunk: *mut spa_chunk,
    capacity: u32,
}

impl CycleBuffer {
    /// The caller must pass a live port handle from the current callback.
    unsafe fn dequeue(port: *mut c_void) -> Option<Self> {
        // SAFETY: The port belongs to the running filter and this callback
        // is the exclusive dequeuer. PipeWire owns the SPA descriptors.
        let raw = NonNull::new(unsafe { pw_filter_dequeue_buffer(port) })?;
        let mut buffer = Self {
            port,
            raw,
            data: ptr::null_mut(),
            chunk: ptr::null_mut(),
            capacity: 0,
        };
        // SAFETY: A dequeued pw_buffer and its descriptors remain valid
        // until we queue it again. Copy mapping metadata without borrowing PCM.
        unsafe {
            if let Some(spa) = (*raw.as_ptr()).buffer.as_ref()
                && spa.n_datas > 0
                && let Some(data) = spa.datas.as_ref()
            {
                buffer.data = data.data.cast();
                buffer.chunk = data.chunk;
                buffer.capacity = data.maxsize;
            }
        }
        Some(buffer)
    }

    fn input(&self, bytes: u32) -> *const f32 {
        // SAFETY: The metadata belongs to the currently dequeued buffer.
        let Some(chunk) = (unsafe { self.chunk.as_ref() }) else {
            return ptr::null();
        };
        if self.data.is_null()
            || chunk.flags & (SPA_CHUNK_FLAG_EMPTY | SPA_CHUNK_FLAG_CORRUPTED) as i32 != 0
            || chunk.size < bytes
            || chunk.offset > self.capacity
            || bytes > self.capacity - chunk.offset
        {
            return ptr::null();
        }
        // SAFETY: The complete PCM range was checked against the mapping.
        unsafe { self.data.add(chunk.offset as usize).cast() }
    }

    fn set_output_size(&mut self, size: u32) {
        // SAFETY: The callback owns the dequeued output metadata until Drop.
        if let Some(chunk) = unsafe { self.chunk.as_mut() } {
            *chunk = spa_chunk {
                offset: 0,
                size,
                stride: size_of::<f32>() as i32,
                flags: if size == 0 {
                    SPA_CHUNK_FLAG_EMPTY as i32
                } else {
                    0
                },
            };
        }
    }
}

impl Drop for CycleBuffer {
    fn drop(&mut self) {
        // SAFETY: We dequeued this buffer once on this port and kept it alive
        // through DSP processing. No Rust PCM slices survive the queue call.
        unsafe { pw_filter_queue_buffer(self.port, self.raw.as_ptr()) };
    }
}

unsafe extern "C" fn process(data: *mut c_void, position: *mut spa_io_position) {
    // SAFETY: PipeWire passes the live, exclusively accessed callback data and
    // the current cycle position. Neither is used after the callback returns.
    let callback = unsafe { &mut *data.cast::<Callback<'_, '_>>() };
    let ports = &callback.ports;
    // SAFETY: All port handles belong to this cycle's filter.
    let dequeue = |port| unsafe { CycleBuffer::dequeue(port) };
    let capture = ports.capture.map(dequeue);
    let playback = ports.playback.map(dequeue);
    let mut recording = dequeue(ports.recording);
    let mut outputs = ports.outputs.map(|channels| channels.map(dequeue));
    for buffer in recording
        .iter_mut()
        .chain(outputs.iter_mut().flatten().flatten())
    {
        buffer.set_output_size(0);
    }

    // SAFETY: The driver supplies position for the duration of this call.
    let Some(position) = (unsafe { position.as_ref() }) else {
        callback.missed.fetch_add(1, Relaxed);
        return;
    };
    let clock = &position.clock;
    if clock.duration == 0 {
        return;
    }
    let rate = clock
        .rate
        .denom
        .checked_div(clock.rate.num)
        .and_then(NonZeroU32::new);
    let Some(rate) = rate.filter(|_| clock.duration <= MAX_FRAMES as u64) else {
        callback.missed.fetch_add(1, Relaxed);
        return;
    };
    let frames = clock.duration as usize;
    let bytes = (frames * size_of::<f32>()) as u32;

    let input_pointer = |buffer: &Option<CycleBuffer>| {
        buffer
            .as_ref()
            .map_or(ptr::null(), |buffer| buffer.input(bytes))
    };
    let capture_ptrs = capture.each_ref().map(input_pointer);
    let playback_ptrs = playback.each_ref().map(input_pointer);
    let inputs = capture_ptrs.into_iter().chain(playback_ptrs);
    let mut previous = [ptr::null(); 1 + SLOTS * 2];
    let mut count = 0;
    let mut output = |buffer: &mut Option<CycleBuffer>| {
        let buffer = buffer.as_mut()?;
        let data = buffer.data.cast::<f32>();
        let overlaps = |other: *const f32| {
            !other.is_null() && data.addr().abs_diff(other.addr()) < bytes as usize
        };
        if data.is_null()
            || !data.is_aligned()
            || buffer.chunk.is_null()
            || buffer.capacity < bytes
            || inputs.clone().any(overlaps)
            || previous[..count].iter().copied().any(overlaps)
        {
            callback.missed.fetch_add(1, Relaxed);
            return None;
        }
        previous[count] = data.cast_const();
        count += 1;
        buffer.set_output_size(bytes);
        // SAFETY: PipeWire grants write access to this mapped output. No PCM
        // slice overlaps it. Initialize every sample before creating a Rust
        // slice, since newly mapped output buffers may contain unwritten data.
        unsafe {
            ptr::write_bytes(data, 0, frames);
            Some(slice::from_raw_parts_mut(data, frames))
        }
    };
    let input = |data: *const f32| {
        // SAFETY: The buffer was checked for capacity and initialized PCM.
        // Overlap between immutable inputs is supported.
        (!data.is_null() && data.is_aligned())
            .then(|| unsafe { slice::from_raw_parts(data, frames) })
    };

    let _ = callback.mixer.process(Block {
        frames,
        rate,
        microphones: capture_ptrs.map(input),
        playback: playback_ptrs.map(input),
        virtual_mic: output(&mut recording),
        outputs: outputs
            .each_mut()
            .map(|channels| channels.each_mut().map(&mut output)),
    });
}
