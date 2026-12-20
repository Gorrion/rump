use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::output::AudioOutput;
use crate::error::{Result, RumpError};

const WAVE_MAPPER: usize = 0xFFFF_FFFF;
const CALLBACK_NULL: u32 = 0;
const WHDR_DONE: u32 = 0x0000_0001;
const WAVE_FORMAT_PCM: u16 = 1;
const MAX_IN_FLIGHT: usize = 3;
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const HEADER_CLEAR_TIMEOUT: Duration = Duration::from_secs(1);

type Hwaveout = *mut c_void;
type MmResult = u32;

#[repr(C)]
struct WaveFormatEx {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

#[repr(C)]
struct WaveHdr {
    lp_data: *mut u8,
    dw_buffer_length: u32,
    dw_bytes_recorded: u32,
    dw_user: usize,
    dw_flags: u32,
    dw_loops: u32,
    lp_next: *mut WaveHdr,
    dw_reserved: usize,
}

#[allow(unsafe_code)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn waveOutOpen(
        phwo: *mut Hwaveout,
        u_device_id: usize,
        pwfx: *const WaveFormatEx,
        dw_callback: usize,
        dw_instance: usize,
        fdw_open: u32,
    ) -> MmResult;
    fn waveOutPrepareHeader(hwo: Hwaveout, pwh: *mut WaveHdr, cbwh: u32) -> MmResult;
    fn waveOutUnprepareHeader(hwo: Hwaveout, pwh: *mut WaveHdr, cbwh: u32) -> MmResult;
    fn waveOutWrite(hwo: Hwaveout, pwh: *mut WaveHdr, cbwh: u32) -> MmResult;
    fn waveOutReset(hwo: Hwaveout) -> MmResult;
    fn waveOutPause(hwo: Hwaveout) -> MmResult;
    fn waveOutRestart(hwo: Hwaveout) -> MmResult;
    fn waveOutClose(hwo: Hwaveout) -> MmResult;
    fn waveOutGetNumDevs() -> u32;
}

struct InFlight {
    // Owns the PCM buffer pointed to by `header.lp_data`; only dropped after WHDR_DONE.
    _samples: Vec<i16>,
    header: WaveHdr,
}

/// Windows waveOut (winmm) output: 16-bit stereo PCM through the default audio device.
pub struct WinMmOutput {
    handle: Hwaveout,
    queue: Vec<Box<InFlight>>,
}

impl WinMmOutput {
    #[allow(unsafe_code)]
    pub fn open(_device: &str, sample_rate: u32) -> Result<Self> {
        let sample_rate = sample_rate.max(1);
        // SAFETY: winmm calls with valid stack pointers and a checked format block.
        unsafe {
            if waveOutGetNumDevs() == 0 {
                return Err(RumpError::Audio(
                    "no Windows audio output devices found".into(),
                ));
            }
            let format = WaveFormatEx {
                w_format_tag: WAVE_FORMAT_PCM,
                n_channels: 2,
                n_samples_per_sec: sample_rate,
                n_avg_bytes_per_sec: sample_rate * 4,
                n_block_align: 4,
                w_bits_per_sample: 16,
                cb_size: 0,
            };
            let mut handle: Hwaveout = ptr::null_mut();
            let rc = waveOutOpen(
                &mut handle,
                WAVE_MAPPER,
                &format,
                0,
                0,
                CALLBACK_NULL,
            );
            if rc != 0 {
                return Err(RumpError::Audio(format!(
                    "failed to open Windows audio output at {sample_rate} Hz (winmm error {rc})"
                )));
            }
            Ok(Self {
                handle,
                queue: Vec::new(),
            })
        }
    }

    fn reap(&mut self) {
        let queue = std::mem::take(&mut self.queue);
        let mut remaining = Vec::with_capacity(queue.len());
        for mut slot in queue {
            #[allow(unsafe_code)]
            let done = {
                // SAFETY: the driver writes dwFlags; read it with a volatile load.
                let flags = unsafe { ptr::read_volatile(&slot.header.dw_flags) };
                flags & WHDR_DONE != 0
            };
            if done {
                #[allow(unsafe_code)]
                {
                    // SAFETY: header was prepared and is now marked done by the driver.
                    let _ = unsafe {
                        waveOutUnprepareHeader(
                            self.handle,
                            &mut slot.header,
                            size_of::<WaveHdr>() as u32,
                        )
                    };
                }
            } else {
                remaining.push(slot);
            }
        }
        self.queue = remaining;
    }

    fn submit(&mut self, samples: &[i16]) -> Result<()> {
        if samples.is_empty() || self.handle.is_null() {
            return Ok(());
        }
        self.reap();
        let deadline = Instant::now() + WRITE_TIMEOUT;
        while self.queue.len() >= MAX_IN_FLIGHT {
            if Instant::now() >= deadline {
                return Err(RumpError::Audio("Windows audio output stalled".into()));
            }
            thread::sleep(Duration::from_millis(2));
            self.reap();
        }

        let mut samples = samples.to_vec();
        let data = samples.as_mut_ptr().cast::<u8>();
        let bytes = (samples.len() * size_of::<i16>()) as u32;
        let mut slot = Box::new(InFlight {
            _samples: samples,
            header: WaveHdr {
                lp_data: data,
                dw_buffer_length: bytes,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: ptr::null_mut(),
                dw_reserved: 0,
            },
        });
        let header: *mut WaveHdr = &mut slot.header;
        #[allow(unsafe_code)]
        let prepared = {
            // SAFETY: header points into the heap-allocated InFlight kept alive in `queue`.
            unsafe { waveOutPrepareHeader(self.handle, header, size_of::<WaveHdr>() as u32) }
        };
        if prepared != 0 {
            return Err(RumpError::Audio(format!(
                "waveOutPrepareHeader failed with error {prepared}"
            )));
        }
        #[allow(unsafe_code)]
        let written = {
            // SAFETY: header is prepared and the backing PCM buffer stays alive until reaped.
            unsafe { waveOutWrite(self.handle, header, size_of::<WaveHdr>() as u32) }
        };
        if written != 0 {
            #[allow(unsafe_code)]
            {
                // SAFETY: header was prepared above and has not been accepted by the device.
                let _ = unsafe {
                    waveOutUnprepareHeader(self.handle, header, size_of::<WaveHdr>() as u32)
                };
            }
            return Err(RumpError::Audio(format!(
                "waveOutWrite failed with error {written}"
            )));
        }
        self.queue.push(slot);
        Ok(())
    }

    fn reset_and_clear(&mut self) {
        if self.handle.is_null() {
            self.queue.clear();
            return;
        }
        #[allow(unsafe_code)]
        {
            // SAFETY: handle was opened by waveOutOpen and is still valid.
            unsafe {
                let _ = waveOutReset(self.handle);
                let _ = waveOutRestart(self.handle);
            }
        }
        self.reap();
        let deadline = Instant::now() + HEADER_CLEAR_TIMEOUT;
        while !self.queue.is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
            self.reap();
        }
        for slot in std::mem::take(&mut self.queue) {
            // If the driver still references a header after reset, leaking it is safer than
            // freeing memory the audio subsystem might continue to touch.
            std::mem::forget(slot);
        }
    }

    fn pause_playback(&mut self, paused: bool) {
        if self.handle.is_null() {
            return;
        }
        #[allow(unsafe_code)]
        {
            // SAFETY: handle was opened by waveOutOpen and is still valid.
            unsafe {
                if paused {
                    let _ = waveOutPause(self.handle);
                } else {
                    let _ = waveOutRestart(self.handle);
                }
            }
        }
    }

    fn drain_playback(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.reap();
            if self.queue.is_empty() || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn close_pcm(&mut self) {
        if self.handle.is_null() {
            return;
        }
        self.reset_and_clear();
        #[allow(unsafe_code)]
        {
            // SAFETY: handle is valid and closed exactly once before being cleared.
            unsafe {
                let _ = waveOutClose(self.handle);
            }
        }
        self.handle = ptr::null_mut();
    }
}

impl AudioOutput for WinMmOutput {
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
        self.reset_and_clear();
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        self.drain_playback();
        Ok(())
    }

    fn close(&mut self) {
        self.close_pcm();
    }
}

impl Drop for WinMmOutput {
    fn drop(&mut self) {
        self.close_pcm();
    }
}
