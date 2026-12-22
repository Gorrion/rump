use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_ulong, c_void};
use std::ptr;

use libloading::Library;

use crate::error::{Result, RumpError};

// ALSA ABI constants (from <alsa/pcm.h>).
const SND_PCM_STREAM_PLAYBACK: c_int = 0;
const SND_PCM_FORMAT_S16_LE: c_int = 2;
const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;
const LATENCY_USEC: c_uint = 150_000;

type SndPcmOpen = unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
type SndPcmSetParams =
    unsafe extern "C" fn(*mut c_void, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int;
type SndPcmWritei = unsafe extern "C" fn(*mut c_void, *const c_void, c_ulong) -> isize;
type SndPcmDelay = unsafe extern "C" fn(*mut c_void, *mut c_long) -> c_int;
type SndPcmRecover = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
type SndPcmDrain = unsafe extern "C" fn(*mut c_void) -> c_int;
type SndPcmDrop = unsafe extern "C" fn(*mut c_void) -> c_int;
type SndPcmPrepare = unsafe extern "C" fn(*mut c_void) -> c_int;
type SndPcmPause = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type SndPcmClose = unsafe extern "C" fn(*mut c_void) -> c_int;
type SndStrerror = unsafe extern "C" fn(c_int) -> *const c_char;

struct AlsaLib {
    _library: Library,
    open: SndPcmOpen,
    set_params: SndPcmSetParams,
    writei: SndPcmWritei,
    delay: SndPcmDelay,
    recover: SndPcmRecover,
    drain: SndPcmDrain,
    drop_: SndPcmDrop,
    prepare: SndPcmPrepare,
    pause: SndPcmPause,
    close: SndPcmClose,
    strerror: SndStrerror,
}

#[allow(unsafe_code)]
impl AlsaLib {
    fn load() -> Result<Self> {
        // SAFETY: loading a system shared library and resolving the documented C symbols.
        unsafe {
            let library = Library::new("libasound.so.2")
                .map_err(|e| RumpError::Audio(format!("failed to load libasound.so.2: {e}")))?;
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let sym = library
                        .get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| {
                            RumpError::Audio(format!("missing ALSA symbol {}: {e}", $name))
                        })?;
                    *sym
                }};
            }
            Ok(Self {
                open: sym!("snd_pcm_open", SndPcmOpen),
                set_params: sym!("snd_pcm_set_params", SndPcmSetParams),
                writei: sym!("snd_pcm_writei", SndPcmWritei),
                delay: sym!("snd_pcm_delay", SndPcmDelay),
                recover: sym!("snd_pcm_recover", SndPcmRecover),
                drain: sym!("snd_pcm_drain", SndPcmDrain),
                drop_: sym!("snd_pcm_drop", SndPcmDrop),
                prepare: sym!("snd_pcm_prepare", SndPcmPrepare),
                pause: sym!("snd_pcm_pause", SndPcmPause),
                close: sym!("snd_pcm_close", SndPcmClose),
                strerror: sym!("snd_strerror", SndStrerror),
                _library: library,
            })
        }
    }

    fn error_text(&self, code: c_int) -> String {
        // SAFETY: snd_strerror returns a valid static NUL-terminated string.
        unsafe {
            let ptr = (self.strerror)(code);
            if ptr.is_null() {
                format!("ALSA error {code}")
            } else {
                CStr::from_ptr(ptr).to_string_lossy().into_owned()
            }
        }
    }
}

/// ALSA PCM output loaded at runtime so the crate builds without ALSA headers.
pub struct AlsaOutput {
    lib: AlsaLib,
    pcm: *mut c_void,
}

impl AlsaOutput {
    #[allow(unsafe_code)]
    pub fn open(device: &str, sample_rate: u32) -> Result<Self> {
        let lib = AlsaLib::load()?;
        let device_c = CString::new(device)
            .map_err(|_| RumpError::Audio("audio device name contains NUL".into()))?;
        let mut pcm: *mut c_void = ptr::null_mut();
        // SAFETY: valid pointers for the duration of the calls; pcm is checked after open.
        unsafe {
            let rc = (lib.open)(&mut pcm, device_c.as_ptr(), SND_PCM_STREAM_PLAYBACK, 0);
            if rc < 0 {
                return Err(RumpError::Audio(format!(
                    "failed to open ALSA device '{device}': {}",
                    lib.error_text(rc)
                )));
            }
            let rc = (lib.set_params)(
                pcm,
                SND_PCM_FORMAT_S16_LE,
                SND_PCM_ACCESS_RW_INTERLEAVED,
                2,
                sample_rate,
                1,
                LATENCY_USEC,
            );
            if rc < 0 {
                let message = lib.error_text(rc);
                (lib.close)(pcm);
                return Err(RumpError::Audio(format!(
                    "failed to configure ALSA device '{device}' at {sample_rate} Hz: {message}"
                )));
            }
        }
        Ok(Self { lib, pcm })
    }

    #[allow(unsafe_code)]
    pub(crate) fn write_samples(&mut self, samples: &[i16]) -> Result<()> {
        if self.pcm.is_null() || samples.is_empty() {
            return Ok(());
        }
        let total_frames = samples.len() / 2;
        let mut written = 0usize;
        while written < total_frames {
            let remaining = total_frames - written;
            let ptr = samples[written * 2..].as_ptr().cast::<c_void>();
            // SAFETY: pcm is valid and the buffer has `remaining * 2` i16 samples.
            let n = unsafe { (self.lib.writei)(self.pcm, ptr, remaining as c_ulong) };
            if n < 0 {
                let code = n as c_int;
                // SAFETY: pcm is valid; recover handles xrun/suspend.
                let rc = unsafe { (self.lib.recover)(self.pcm, code, 1) };
                if rc < 0 {
                    return Err(RumpError::Audio(format!(
                        "ALSA write failed: {}",
                        self.lib.error_text(rc)
                    )));
                }
                continue;
            }
            if n == 0 {
                continue;
            }
            written += n as usize;
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    pub(crate) fn queued_frames(&self) -> usize {
        if self.pcm.is_null() {
            return 0;
        }
        let mut delay: c_long = 0;
        // SAFETY: pcm is valid; delay is written by ALSA on success.
        let rc = unsafe { (self.lib.delay)(self.pcm, &mut delay) };
        if rc < 0 || delay <= 0 {
            0
        } else {
            delay as usize
        }
    }

    #[allow(unsafe_code)]
    fn drop_and_prepare(&mut self) {
        if !self.pcm.is_null() {
            // SAFETY: pcm is valid until close.
            unsafe {
                let _ = (self.lib.drop_)(self.pcm);
                let _ = (self.lib.prepare)(self.pcm);
            }
        }
    }

    #[allow(unsafe_code)]
    pub(crate) fn flush_playback(&mut self) {
        self.drop_and_prepare();
    }

    #[allow(unsafe_code)]
    pub(crate) fn pause_playback(&mut self, paused: bool) {
        if !self.pcm.is_null() {
            // SAFETY: pcm is valid; some devices do not implement pause, ignore errors.
            unsafe {
                let _ = (self.lib.pause)(self.pcm, i32::from(paused));
            }
        }
    }

    #[allow(unsafe_code)]
    pub(crate) fn drain_playback(&mut self) {
        if !self.pcm.is_null() {
            // SAFETY: pcm is valid.
            unsafe {
                let _ = (self.lib.drain)(self.pcm);
            }
        }
    }

    #[allow(unsafe_code)]
    pub(crate) fn close_pcm(&mut self) {
        if !self.pcm.is_null() {
            // SAFETY: pcm was opened by snd_pcm_open and is closed once.
            unsafe {
                let _ = (self.lib.close)(self.pcm);
            }
            self.pcm = ptr::null_mut();
        }
    }
}

impl Drop for AlsaOutput {
    fn drop(&mut self) {
        self.close_pcm();
    }
}
