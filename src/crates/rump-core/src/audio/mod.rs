#[cfg(target_os = "linux")]
mod alsa;
#[cfg(target_os = "macos")]
mod coreaudio;
mod decoder;
mod equalizer;
mod output;
mod viz;
#[cfg(windows)]
mod winmm;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;

use tokio::sync::mpsc::UnboundedSender;

use crate::model::{EqualizerSettings, Track};

#[cfg(target_os = "linux")]
pub use self::alsa::AlsaOutput;
#[cfg(target_os = "macos")]
pub use self::coreaudio::CoreAudioOutput;
pub use self::decoder::{FileDecoder, probe_duration_ms};
pub use self::equalizer::Equalizer;
pub use self::output::{AudioOutput, NullOutput};
pub use self::viz::{Analyzer, VizTap};
#[cfg(windows)]
pub use self::winmm::WinMmOutput;

/// Open the platform's default audio output for the given sample rate.
pub fn open_platform_output(
    device: &str,
    sample_rate: u32,
) -> crate::error::Result<(Box<dyn AudioOutput>, &'static str)> {
    #[cfg(target_os = "linux")]
    {
        Ok((Box::new(AlsaOutput::open(device, sample_rate)?), "alsa"))
    }
    #[cfg(windows)]
    {
        Ok((Box::new(WinMmOutput::open(device, sample_rate)?), "winmm"))
    }
    #[cfg(target_os = "macos")]
    {
        Ok((
            Box::new(CoreAudioOutput::open(device, sample_rate)?),
            "coreaudio",
        ))
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (device, sample_rate);
        Err(crate::error::RumpError::Audio(
            "no audio output backend is available on this platform".into(),
        ))
    }
}

#[derive(Debug, Clone, Default)]
pub struct AudioConfig {
    pub device: Option<String>,
    pub force_null: bool,
}

#[derive(Debug)]
pub enum AudioCommand {
    Load {
        playback_id: u64,
        track: Track,
        path: PathBuf,
        start_ms: u64,
        autoplay: bool,
    },
    Play,
    Pause,
    Seek {
        ms: u64,
    },
    SetVolume {
        volume: f32,
    },
    SetEqualizer {
        equalizer: EqualizerSettings,
    },
    Stop,
    Shutdown,
}

#[derive(Debug)]
pub enum AudioNotice {
    Started {
        playback_id: u64,
        backend: String,
        duration_ms: u64,
    },
    Ended {
        playback_id: u64,
    },
    Error {
        playback_id: u64,
        message: String,
    },
}

/// Lock-free position/duration shared between the engine and the audio worker.
#[derive(Debug, Default)]
pub struct Progress {
    position_ms: AtomicU64,
    duration_ms: AtomicU64,
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn position_ms(&self) -> u64 {
        self.position_ms.load(Ordering::Relaxed)
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms.load(Ordering::Relaxed)
    }

    pub fn set_position(&self, ms: u64) {
        self.position_ms.store(ms, Ordering::Relaxed);
    }

    pub fn set_duration(&self, ms: u64) {
        self.duration_ms.store(ms, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.position_ms.store(0, Ordering::Relaxed);
        self.duration_ms.store(0, Ordering::Relaxed);
    }
}

pub fn spawn_audio_worker(
    config: AudioConfig,
    progress: Arc<Progress>,
    tap: Arc<VizTap>,
    notices: UnboundedSender<AudioNotice>,
) -> (Sender<AudioCommand>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("rump-audio".into())
        .spawn(move || worker::run(rx, notices, progress, tap, config))
        .expect("failed to spawn audio worker thread");
    (tx, handle)
}
