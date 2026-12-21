use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::output::AudioOutput;
use crate::error::{Result, RumpError};

const MAX_IN_FLIGHT: usize = 3;
const BUFFER_FRAMES: usize = 2048;
const BUFFER_BYTES: usize = BUFFER_FRAMES * 4; // 16-bit stereo interleaved
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

// CoreAudio constants (from <CoreAudioTypes/CoreAudioBaseTypes.h>).
const AUDIO_FORMAT_LINEAR_PCM: u32 = 0x6C70_636D; // 'lpcm'
const LINEAR_PCM_FLAG_SIGNED_INTEGER: u32 = 0x4;
const LINEAR_PCM_FLAG_PACKED: u32 = 0x8;

type OsStatus = i32;
type AudioQueueRef = *mut c_void;
type AudioQueueBufferRef = *mut AudioQueueBuffer;
type AudioQueueOutputCallback = extern "C" fn(*mut c_void, AudioQueueRef, AudioQueueBufferRef);

#[repr(C)]
struct AudioStreamBasicDescription {
    m_sample_rate: f64,
    m_format_id: u32,
    m_format_flags: u32,
    m_bytes_per_packet: u32,
    m_frames_per_packet: u32,
    m_bytes_per_frame: u32,
    m_channels_per_frame: u32,
    m_bits_per_channel: u32,
    m_reserved: u32,
}

#[repr(C)]
struct AudioQueueBuffer {
    m_audio_data_bytes_capacity: u32,
    m_audio_data: *mut c_void,
    m_audio_data_byte_size: u32,
    m_user_data: *mut c_void,
    m_packet_description_capacity: u32,
    m_packet_descriptions: *mut c_void,
    m_packet_description_count: u32,
}

#[allow(unsafe_code)]
#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        in_format: *const AudioStreamBasicDescription,
        in_callback_proc: AudioQueueOutputCallback,
        in_user_data: *mut c_void,
        in_callback_run_loop: *mut c_void,
        in_callback_run_loop_mode: *mut c_void,
        in_flags: u32,
        out_aq: *mut AudioQueueRef,
    ) -> OsStatus;
    fn AudioQueueAllocateBuffer(
        in_aq: AudioQueueRef,
        in_buffer_byte_size: u32,
        out_buffer: *mut AudioQueueBufferRef,
    ) -> OsStatus;
    fn AudioQueueEnqueueBuffer(
        in_aq: AudioQueueRef,
        in_buf: AudioQueueBufferRef,
        in_num_packet_descs: u32,
        in_packet_descs: *const c_void,
    ) -> OsStatus;
    fn AudioQueueStart(in_aq: AudioQueueRef, in_start_time: *const c_void) -> OsStatus;
    fn AudioQueuePause(in_aq: AudioQueueRef) -> OsStatus;
    fn AudioQueueIsRunning(in_aq: AudioQueueRef, out_is_running: *mut u8) -> OsStatus;
    fn AudioQueueStop(in_aq: AudioQueueRef, in_immediate: u8) -> OsStatus;
    fn AudioQueueDispose(in_aq: AudioQueueRef, in_immediate: u8) -> OsStatus;
}

struct CallbackCtx {
    tx: Sender<AudioQueueBufferRef>,
    in_flight: AtomicUsize,
}

struct QueueHandles {
    queue: AudioQueueRef,
    ctx: Box<CallbackCtx>,
    free_rx: Receiver<AudioQueueBufferRef>,
}

extern "C" fn output_callback(
    user_data: *mut c_void,
    _queue: AudioQueueRef,
    buffer: AudioQueueBufferRef,
) {
    if user_data.is_null() || buffer.is_null() {
        return;
    }
    #[allow(unsafe_code)]
    // SAFETY: user_data points to the CallbackCtx, which outlives the queue and is only
    // dropped after AudioQueueDispose has returned.
    let ctx = unsafe { &*(user_data as *const CallbackCtx) };
    ctx.in_flight.fetch_sub(1, Ordering::SeqCst);
    let _ = ctx.tx.send(buffer);
}

/// macOS CoreAudio output via AudioQueue: 16-bit stereo PCM through the default device.
pub struct CoreAudioOutput {
    queue: AudioQueueRef,
    ctx: Box<CallbackCtx>,
    free_rx: Receiver<AudioQueueBufferRef>,
    sample_rate: u32,
    paused: bool,
}

impl CoreAudioOutput {
    pub fn open(_device: &str, sample_rate: u32) -> Result<Self> {
        let sample_rate = sample_rate.max(1);
        let handles = create_queue(sample_rate)?;
        Ok(Self {
            queue: handles.queue,
            ctx: handles.ctx,
            free_rx: handles.free_rx,
            sample_rate,
            paused: false,
        })
    }

    fn acquire_buffer(&mut self) -> Result<AudioQueueBufferRef> {
        let deadline = Instant::now() + WRITE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RumpError::Audio("macOS audio output stalled".into()));
            }
            match self.free_rx.recv_timeout(remaining) {
                Ok(buffer) => return Ok(buffer),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(RumpError::Audio(
                        "macOS audio output buffer pool closed".into(),
                    ));
                }
            }
        }
    }

    #[allow(unsafe_code)]
    fn submit(&mut self, samples: &[i16]) -> Result<()> {
        if self.queue.is_null() || samples.is_empty() {
            return Ok(());
        }
        let max_samples = BUFFER_BYTES / size_of::<i16>();
        for chunk in samples.chunks(max_samples) {
            let buffer = self.acquire_buffer()?;
            let bytes = std::mem::size_of_val(chunk);
            // SAFETY: buffer is an idle queue buffer owned by the pool, its data capacity is
            // BUFFER_BYTES >= bytes, and the queue handle is valid until it is disposed.
            unsafe {
                let buffer_ref = &mut *buffer;
                ptr::copy_nonoverlapping(
                    chunk.as_ptr().cast::<u8>(),
                    buffer_ref.m_audio_data.cast::<u8>(),
                    bytes,
                );
                buffer_ref.m_audio_data_byte_size = bytes as u32;
                self.ctx.in_flight.fetch_add(1, Ordering::SeqCst);
                let rc = AudioQueueEnqueueBuffer(self.queue, buffer, 0, ptr::null());
                if rc != 0 {
                    self.ctx.in_flight.fetch_sub(1, Ordering::SeqCst);
                    let _ = self.ctx.tx.send(buffer);
                    return Err(RumpError::Audio(format!(
                        "AudioQueueEnqueueBuffer failed with OSStatus {rc}"
                    )));
                }
                if !self.paused && !is_running(self.queue) {
                    let rc = AudioQueueStart(self.queue, ptr::null());
                    if rc != 0 {
                        return Err(RumpError::Audio(format!(
                            "AudioQueueStart failed with OSStatus {rc}"
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    fn pause_playback(&mut self, paused: bool) {
        if self.queue.is_null() {
            return;
        }
        self.paused = paused;
        // SAFETY: queue handle was created by AudioQueueNewOutput and is not disposed yet.
        unsafe {
            if paused {
                let _ = AudioQueuePause(self.queue);
            } else {
                let _ = AudioQueueStart(self.queue, ptr::null());
            }
        }
    }

    fn dispose_queue(&mut self) {
        if self.queue.is_null() {
            return;
        }
        #[allow(unsafe_code)]
        // SAFETY: handle was created by AudioQueueNewOutput and is disposed exactly once.
        unsafe {
            let _ = AudioQueueStop(self.queue, 1);
            let _ = AudioQueueDispose(self.queue, 1);
        }
        self.queue = ptr::null_mut();
    }

    fn flush_playback(&mut self) -> Result<()> {
        // Rebuilding the queue discards every enqueued buffer atomically; disposing of the
        // old queue releases its buffers and stops invoking callbacks for it.
        self.dispose_queue();
        let handles = create_queue(self.sample_rate)?;
        self.queue = handles.queue;
        self.ctx = handles.ctx;
        self.free_rx = handles.free_rx;
        self.paused = false;
        Ok(())
    }

    fn drain_playback(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.ctx.in_flight.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn close_pcm(&mut self) {
        self.dispose_queue();
    }
}

#[allow(unsafe_code)]
fn create_queue(sample_rate: u32) -> Result<QueueHandles> {
    let format = AudioStreamBasicDescription {
        m_sample_rate: f64::from(sample_rate),
        m_format_id: AUDIO_FORMAT_LINEAR_PCM,
        m_format_flags: LINEAR_PCM_FLAG_SIGNED_INTEGER | LINEAR_PCM_FLAG_PACKED,
        m_bytes_per_packet: 4,
        m_frames_per_packet: 1,
        m_bytes_per_frame: 4,
        m_channels_per_frame: 2,
        m_bits_per_channel: 16,
        m_reserved: 0,
    };
    let (tx, rx) = channel::<AudioQueueBufferRef>();
    let ctx = Box::new(CallbackCtx {
        tx,
        in_flight: AtomicUsize::new(0),
    });
    let user_data = (&*ctx as *const CallbackCtx).cast_mut().cast::<c_void>();
    // SAFETY: format and user_data stay valid for the duration of the call, and user_data
    // points to the heap-allocated CallbackCtx that is kept alongside the queue.
    unsafe {
        let mut queue: AudioQueueRef = ptr::null_mut();
        let rc = AudioQueueNewOutput(
            &format,
            output_callback,
            user_data,
            ptr::null_mut(),
            ptr::null_mut(),
            0,
            &mut queue,
        );
        if rc != 0 {
            return Err(RumpError::Audio(format!(
                "failed to open macOS audio output at {sample_rate} Hz (OSStatus {rc})"
            )));
        }
        for _ in 0..MAX_IN_FLIGHT {
            let mut buffer: AudioQueueBufferRef = ptr::null_mut();
            let rc = AudioQueueAllocateBuffer(queue, BUFFER_BYTES as u32, &mut buffer);
            if rc != 0 {
                let _ = AudioQueueStop(queue, 1);
                let _ = AudioQueueDispose(queue, 1);
                return Err(RumpError::Audio(format!(
                    "AudioQueueAllocateBuffer failed with OSStatus {rc}"
                )));
            }
            let _ = ctx.tx.send(buffer);
        }
        Ok(QueueHandles {
            queue,
            ctx,
            free_rx: rx,
        })
    }
}

#[allow(unsafe_code)]
fn is_running(queue: AudioQueueRef) -> bool {
    let mut running: u8 = 0;
    // SAFETY: queue handle is valid and running is a writable Boolean out-parameter.
    let rc = unsafe { AudioQueueIsRunning(queue, &mut running) };
    rc == 0 && running != 0
}

impl AudioOutput for CoreAudioOutput {
    fn open(&mut self, _sample_rate: u32) -> Result<()> {
        Ok(())
    }

    fn write(&mut self, samples: &[i16]) -> Result<()> {
        self.submit(samples)
    }

    fn pause(&mut self, paused: bool) -> Result<()> {
        self.pause_playback(paused);
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        self.pause_playback(false);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.flush_playback()
    }

    fn drain(&mut self) -> Result<()> {
        self.drain_playback();
        Ok(())
    }

    fn close(&mut self) {
        self.close_pcm();
    }
}

impl Drop for CoreAudioOutput {
    fn drop(&mut self) {
        self.close_pcm();
    }
}
