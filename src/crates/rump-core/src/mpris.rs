//! Headless MPRIS D-Bus service (`org.mpris.MediaPlayer2.rump`).
//!
//! Desktop environments on Wayland (and X11) route hardware/keyboard media keys
//! through the session bus to the active MPRIS player, so exposing this service
//! from `rumpd` makes play/pause/next/previous work even when the UI is not
//! focused. The service is fail-soft: if the session bus is unavailable or the
//! name is already taken, a warning is logged and playback continues normally.

use std::borrow::Cow;
use std::collections::HashMap;

use tokio::sync::broadcast;
use zbus::fdo;
use zbus::names::InterfaceName;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::engine::Engine;
use crate::error::RumpError;
use crate::events::Event;
use crate::model::{PlaybackStatus, PlayerSnapshot, RepeatMode};

pub const BUS_NAME: &str = "org.mpris.MediaPlayer2.rump";
pub const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
pub const ROOT_INTERFACE: &str = "org.mpris.MediaPlayer2";
pub const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";

const NO_TRACK_PATH: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";
const TRACK_PATH_PREFIX: &str = "/org/rump/track/";
const MAX_TRACK_ID_LEN: usize = 128;

const SUPPORTED_MIME_TYPES: &[&str] = &[
    "audio/mpeg",
    "audio/flac",
    "audio/x-flac",
    "audio/ogg",
    "audio/vorbis",
    "audio/mp4",
    "audio/aac",
    "audio/wav",
    "audio/x-wav",
];

/// Failure while setting up the MPRIS service. Exposed for callers that want to
/// log or inspect the cause; `spawn` already handles bus absence fail-soft.
#[derive(Debug, thiserror::Error)]
pub enum MprisError {
    #[error("D-Bus error: {0}")]
    Dbus(#[from] zbus::Error),
    #[error("D-Bus value error: {0}")]
    Value(#[from] zbus::zvariant::Error),
}

/// Handle keeping the MPRIS service connection and signal task alive.
pub struct MprisHandle {
    connection: Option<zbus::Connection>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MprisHandle {
    /// Underlying D-Bus connection (useful for diagnostics/tests).
    pub fn connection(&self) -> Option<&zbus::Connection> {
        self.connection.as_ref()
    }

    /// Stop the signal task and close the D-Bus connection (releasing the name).
    pub async fn shutdown(mut self) {
        self.stop().await;
    }

    async fn stop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        if let Some(connection) = self.connection.take() {
            let _ = connection.close().await;
        }
    }
}

impl Drop for MprisHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Start the MPRIS service on the session bus.
///
/// Returns `Ok(None)` (after logging a warning) when there is no session bus or
/// the bus name cannot be acquired, so a headless daemon keeps working.
pub async fn spawn(engine: Engine) -> Result<Option<MprisHandle>, MprisError> {
    match start(engine).await {
        Ok(handle) => Ok(Some(handle)),
        Err(err) => {
            tracing::warn!(error = %err, "MPRIS service unavailable");
            Ok(None)
        }
    }
}

async fn start(engine: Engine) -> Result<MprisHandle, MprisError> {
    // Subscribe before registering the name so no state change is missed;
    // stale events queued during connection setup are drained afterwards.
    let mut events = engine.subscribe();

    let connection = zbus::connection::Builder::session()?
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, RootInterface)?
        .serve_at(OBJECT_PATH, PlayerInterface::new(engine.clone()))?
        .build()
        .await?;

    while events.try_recv().is_ok() {}

    let emitter = SignalEmitter::new(&connection, OBJECT_PATH)?.into_owned();
    let last = PlayerState::from_snapshot(&engine.snapshot()).ok();
    let task = tokio::spawn(run_signal_task(engine, emitter, events, last));

    Ok(MprisHandle {
        connection: Some(connection),
        task: Some(task),
    })
}

async fn run_signal_task(
    engine: Engine,
    emitter: SignalEmitter<'static>,
    mut events: broadcast::Receiver<Event>,
    mut last: Option<PlayerState>,
) {
    loop {
        let snapshot = match events.recv().await {
            Ok(Event::State(snapshot)) => snapshot,
            Ok(_) => continue,
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::debug!(skipped, "MPRIS event stream lagged; refreshing state");
                let snapshot = engine.snapshot();
                let new = match PlayerState::from_snapshot(&snapshot) {
                    Ok(state) => state,
                    Err(err) => {
                        tracing::warn!(error = %err, "failed to build MPRIS state");
                        continue;
                    }
                };
                let changed = match &last {
                    Some(old) => diff_properties(old, &new),
                    None => new.all_properties(),
                };
                emit_properties_changed(&emitter, changed).await;
                last = Some(new);
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => break,
        };

        let new = match PlayerState::from_snapshot(&snapshot) {
            Ok(state) => state,
            Err(err) => {
                tracing::warn!(error = %err, "failed to build MPRIS state");
                continue;
            }
        };
        let changed = match &last {
            Some(old) => diff_properties(old, &new),
            None => new.all_properties(),
        };
        emit_properties_changed(&emitter, changed).await;
        last = Some(new);
    }
}

async fn emit_properties_changed(
    emitter: &SignalEmitter<'_>,
    changed: HashMap<&'static str, Value<'static>>,
) {
    if changed.is_empty() {
        return;
    }
    let interface = InterfaceName::from_static_str_unchecked(PLAYER_INTERFACE);
    if let Err(err) =
        fdo::Properties::properties_changed(emitter, interface, changed, Cow::Borrowed(&[])).await
    {
        tracing::debug!(error = %err, "failed to emit MPRIS PropertiesChanged signal");
    }
}

/// MPRIS representation of a snapshot, used to diff for `PropertiesChanged`.
#[derive(Debug, Clone, PartialEq)]
struct PlayerState {
    playback_status: &'static str,
    loop_status: &'static str,
    shuffle: bool,
    volume: f64,
    position_us: i64,
    metadata: HashMap<String, OwnedValue>,
}

impl PlayerState {
    fn from_snapshot(snapshot: &PlayerSnapshot) -> fdo::Result<Self> {
        Ok(Self {
            playback_status: playback_status_str(snapshot.status),
            loop_status: loop_status_str(snapshot.repeat),
            shuffle: snapshot.shuffle,
            volume: volume_to_mpris(snapshot.volume),
            position_us: ms_to_us(snapshot.position_ms),
            metadata: build_metadata(snapshot)?,
        })
    }

    fn all_properties(&self) -> HashMap<&'static str, Value<'static>> {
        let mut props = HashMap::new();
        props.insert("PlaybackStatus", Value::from(self.playback_status));
        props.insert("LoopStatus", Value::from(self.loop_status));
        props.insert("Shuffle", Value::from(self.shuffle));
        props.insert("Volume", Value::from(self.volume));
        props.insert("Position", Value::from(self.position_us));
        props.insert("Metadata", Value::from(self.metadata.clone()));
        props
    }
}

fn diff_properties(old: &PlayerState, new: &PlayerState) -> HashMap<&'static str, Value<'static>> {
    let mut props = HashMap::new();
    if old.playback_status != new.playback_status {
        props.insert("PlaybackStatus", Value::from(new.playback_status));
    }
    if old.loop_status != new.loop_status {
        props.insert("LoopStatus", Value::from(new.loop_status));
    }
    if old.shuffle != new.shuffle {
        props.insert("Shuffle", Value::from(new.shuffle));
    }
    if old.volume != new.volume {
        props.insert("Volume", Value::from(new.volume));
    }
    if old.position_us != new.position_us {
        props.insert("Position", Value::from(new.position_us));
    }
    if old.metadata != new.metadata {
        props.insert("Metadata", Value::from(new.metadata.clone()));
    }
    props
}

pub fn playback_status_str(status: PlaybackStatus) -> &'static str {
    match status {
        PlaybackStatus::Stopped => "Stopped",
        PlaybackStatus::Paused => "Paused",
        // MPRIS has no Loading state; treat a pending play as Playing so desktop
        // widgets keep showing the track as active.
        PlaybackStatus::Playing | PlaybackStatus::Loading => "Playing",
    }
}

pub fn loop_status_str(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::Off => "None",
        RepeatMode::All => "Playlist",
        RepeatMode::One => "Track",
    }
}

pub fn repeat_from_loop_status(value: &str) -> Option<RepeatMode> {
    match value {
        "None" => Some(RepeatMode::Off),
        "Playlist" => Some(RepeatMode::All),
        "Track" => Some(RepeatMode::One),
        _ => None,
    }
}

pub fn volume_to_mpris(volume: u8) -> f64 {
    f64::from(volume.min(100)) / 100.0
}

pub fn volume_from_mpris(volume: f64) -> u8 {
    if !volume.is_finite() {
        return 0;
    }
    (volume.clamp(0.0, 1.0) * 100.0).round() as u8
}

pub fn ms_to_us(ms: u64) -> i64 {
    i64::try_from(ms.saturating_mul(1000)).unwrap_or(i64::MAX)
}

pub fn ms_from_us(us: i64) -> u64 {
    u64::try_from(us.max(0) / 1000).unwrap_or(0)
}

fn clamp_duration(ms: u64, duration_ms: u64) -> u64 {
    if duration_ms > 0 {
        ms.min(duration_ms)
    } else {
        ms
    }
}

/// Resolve a relative MPRIS `Seek(offset_us)` against the current position.
pub fn seek_target_ms(position_ms: u64, offset_us: i64, duration_ms: u64) -> u64 {
    let current_us = i128::from(position_ms) * 1000;
    let target_us = (current_us + i128::from(offset_us)).max(0);
    let target_ms = u64::try_from(target_us / 1000).unwrap_or(u64::MAX);
    clamp_duration(target_ms, duration_ms)
}

/// Resolve an absolute MPRIS `SetPosition(position_us)`.
pub fn set_position_ms(position_us: i64, duration_ms: u64) -> u64 {
    clamp_duration(ms_from_us(position_us), duration_ms)
}

/// Build a valid D-Bus object path for a track id.
pub fn track_object_path(track_id: &str) -> String {
    let mut sanitized = String::with_capacity(track_id.len().min(MAX_TRACK_ID_LEN));
    for ch in track_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            sanitized.push(ch);
        } else {
            sanitized.push('_');
        }
        if sanitized.len() >= MAX_TRACK_ID_LEN {
            break;
        }
    }
    if sanitized.is_empty() {
        sanitized.push_str("unknown");
    }
    format!("{TRACK_PATH_PREFIX}{sanitized}")
}

/// Sanitize an mpris:trackid such as `ym:1234` into a valid object path.
pub fn track_object_path_valid(track_id: &str) -> Result<OwnedObjectPath, zbus::zvariant::Error> {
    OwnedObjectPath::try_from(track_object_path(track_id))
}

fn owned_value(value: Value<'static>) -> fdo::Result<OwnedValue> {
    OwnedValue::try_from(value).map_err(|err| fdo::Error::Failed(err.to_string()))
}

fn string_value(value: impl Into<String>) -> fdo::Result<OwnedValue> {
    owned_value(Value::from(value.into()))
}

fn string_array_value(values: Vec<String>) -> fdo::Result<OwnedValue> {
    owned_value(Value::from(values))
}

fn build_metadata(snapshot: &PlayerSnapshot) -> fdo::Result<HashMap<String, OwnedValue>> {
    let mut metadata = HashMap::new();
    let Some(track) = snapshot.track.as_ref() else {
        let no_track = OwnedObjectPath::try_from(NO_TRACK_PATH)
            .map_err(|err| fdo::Error::Failed(err.to_string()))?;
        metadata.insert(
            "mpris:trackid".to_string(),
            owned_value(Value::from(no_track))?,
        );
        return Ok(metadata);
    };

    let track_object =
        track_object_path_valid(&track.id).map_err(|err| fdo::Error::Failed(err.to_string()))?;
    metadata.insert(
        "mpris:trackid".to_string(),
        owned_value(Value::from(track_object))?,
    );

    let duration_ms = if snapshot.duration_ms > 0 {
        snapshot.duration_ms
    } else {
        track.duration_ms
    };
    metadata.insert(
        "mpris:length".to_string(),
        OwnedValue::from(ms_to_us(duration_ms)),
    );
    metadata.insert(
        "xesam:title".to_string(),
        string_value(track.title.clone())?,
    );
    metadata.insert(
        "xesam:artist".to_string(),
        string_array_value(track.artists.clone())?,
    );
    if let Some(album) = track
        .album
        .as_deref()
        .filter(|album| !album.trim().is_empty())
    {
        metadata.insert("xesam:album".to_string(), string_value(album)?);
    }
    if let Some(cover) = track
        .cover_url
        .as_deref()
        .filter(|cover| !cover.trim().is_empty())
    {
        metadata.insert("mpris:artUrl".to_string(), string_value(cover)?);
    }
    Ok(metadata)
}

fn fdo_error(err: RumpError) -> fdo::Error {
    fdo::Error::Failed(err.to_string())
}

struct RootInterface;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl RootInterface {
    #[zbus(property(emits_changed_signal = "const"))]
    fn identity(&self) -> String {
        "Rump".to_string()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn desktop_entry(&self) -> String {
        "rump".to_string()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_set_fullscreen(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn fullscreen(&self) -> bool {
        false
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn supported_mime_types(&self) -> Vec<String> {
        SUPPORTED_MIME_TYPES
            .iter()
            .map(|mime| (*mime).to_string())
            .collect()
    }

    async fn raise(&self) -> fdo::Result<()> {
        Ok(())
    }

    async fn quit(&self) -> fdo::Result<()> {
        Err(fdo::Error::Failed(
            "Quit via MPRIS is not supported".to_string(),
        ))
    }
}

struct PlayerInterface {
    engine: Engine,
}

impl PlayerInterface {
    fn new(engine: Engine) -> Self {
        Self { engine }
    }

    fn current_track_id(snapshot: &PlayerSnapshot) -> Option<String> {
        snapshot
            .track
            .as_ref()
            .map(|track| track_object_path(&track.id))
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerInterface {
    #[zbus(property)]
    fn playback_status(&self) -> String {
        playback_status_str(self.engine.snapshot().status).to_string()
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        loop_status_str(self.engine.snapshot().repeat).to_string()
    }

    #[zbus(property)]
    fn set_loop_status(&self, status: &str) -> fdo::Result<()> {
        let mode = repeat_from_loop_status(status)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("invalid LoopStatus '{status}'")))?;
        self.engine.set_repeat(mode).map_err(fdo_error)
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn set_rate(&self, rate: f64) -> fdo::Result<()> {
        if (rate - 1.0).abs() <= f64::EPSILON {
            Ok(())
        } else {
            Err(fdo::Error::NotSupported(
                "playback rate changes are not supported".to_string(),
            ))
        }
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.engine.snapshot().shuffle
    }

    #[zbus(property)]
    fn set_shuffle(&self, shuffle: bool) -> fdo::Result<()> {
        self.engine.set_shuffle(shuffle).map_err(fdo_error)
    }

    #[zbus(property)]
    fn metadata(&self) -> fdo::Result<HashMap<String, OwnedValue>> {
        build_metadata(&self.engine.snapshot())
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        volume_to_mpris(self.engine.snapshot().volume)
    }

    #[zbus(property)]
    fn set_volume(&self, volume: f64) -> fdo::Result<()> {
        self.engine
            .set_volume(volume_from_mpris(volume))
            .map_err(fdo_error)
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        ms_to_us(self.engine.snapshot().position_ms)
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_go_previous(&self) -> bool {
        true
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }

    async fn next(&self) -> fdo::Result<()> {
        tracing::debug!("MPRIS Next");
        self.engine.next().await.map_err(fdo_error)
    }

    async fn previous(&self) -> fdo::Result<()> {
        tracing::debug!("MPRIS Previous");
        self.engine.previous().await.map_err(fdo_error)
    }

    async fn pause(&self) -> fdo::Result<()> {
        tracing::debug!("MPRIS Pause");
        self.engine.pause().await.map_err(fdo_error)
    }

    async fn play_pause(&self) -> fdo::Result<()> {
        tracing::debug!("MPRIS PlayPause");
        self.engine.toggle().await.map_err(fdo_error)
    }

    async fn stop(&self) -> fdo::Result<()> {
        tracing::debug!("MPRIS Stop");
        self.engine.stop().await.map_err(fdo_error)
    }

    async fn play(&self) -> fdo::Result<()> {
        tracing::debug!("MPRIS Play");
        let snapshot = self.engine.snapshot();
        if snapshot.status == PlaybackStatus::Playing {
            return Ok(());
        }
        if snapshot.status == PlaybackStatus::Stopped
            && snapshot.track.is_none()
            && snapshot.queue_len == 0
        {
            return Err(fdo::Error::Failed("no track to play".to_string()));
        }
        self.engine.play().await.map_err(fdo_error)
    }

    async fn seek(
        &self,
        offset: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let snapshot = self.engine.snapshot();
        let target_ms = seek_target_ms(snapshot.position_ms, offset, snapshot.duration_ms);
        tracing::debug!(offset_us = offset, target_ms, "MPRIS Seek");
        self.engine.seek(target_ms).await.map_err(fdo_error)?;
        emit_seeked(&emitter, ms_to_us(target_ms)).await;
        Ok(())
    }

    async fn set_position(
        &self,
        track_id: OwnedObjectPath,
        position: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let snapshot = self.engine.snapshot();
        let Some(current_id) = Self::current_track_id(&snapshot) else {
            return Ok(());
        };
        // MPRIS: if the track id does not match the current track, ignore the call.
        if track_id.as_str() != current_id {
            return Ok(());
        }
        let target_ms = set_position_ms(position, snapshot.duration_ms);
        tracing::debug!(position_us = position, target_ms, "MPRIS SetPosition");
        self.engine.seek(target_ms).await.map_err(fdo_error)?;
        emit_seeked(&emitter, ms_to_us(target_ms)).await;
        Ok(())
    }

    async fn open_uri(&self, _uri: &str) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported(
            "OpenUri is not supported".to_string(),
        ))
    }
}

async fn emit_seeked(emitter: &SignalEmitter<'_>, position_us: i64) {
    if let Err(err) = emitter
        .emit(PLAYER_INTERFACE, "Seeked", &(position_us,))
        .await
    {
        tracing::debug!(error = %err, "failed to emit MPRIS Seeked signal");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;
    use zbus::zvariant::Type;

    #[test]
    fn maps_playback_status() {
        assert_eq!(playback_status_str(PlaybackStatus::Stopped), "Stopped");
        assert_eq!(playback_status_str(PlaybackStatus::Playing), "Playing");
        assert_eq!(playback_status_str(PlaybackStatus::Paused), "Paused");
        assert_eq!(playback_status_str(PlaybackStatus::Loading), "Playing");
    }

    #[test]
    fn maps_loop_status() {
        assert_eq!(loop_status_str(RepeatMode::Off), "None");
        assert_eq!(loop_status_str(RepeatMode::All), "Playlist");
        assert_eq!(loop_status_str(RepeatMode::One), "Track");
        assert_eq!(repeat_from_loop_status("None"), Some(RepeatMode::Off));
        assert_eq!(repeat_from_loop_status("Playlist"), Some(RepeatMode::All));
        assert_eq!(repeat_from_loop_status("Track"), Some(RepeatMode::One));
        assert_eq!(repeat_from_loop_status("off"), None);
    }

    #[test]
    fn maps_volume() {
        assert_eq!(volume_to_mpris(0), 0.0);
        assert_eq!(volume_to_mpris(57), 0.57);
        assert_eq!(volume_to_mpris(250), 1.0);
        assert_eq!(volume_from_mpris(0.0), 0);
        assert_eq!(volume_from_mpris(0.555), 56);
        assert_eq!(volume_from_mpris(-2.0), 0);
        assert_eq!(volume_from_mpris(2.0), 100);
        assert_eq!(volume_from_mpris(f64::NAN), 0);
    }

    #[test]
    fn sanitizes_track_ids() {
        assert_eq!(
            track_object_path("ym:12345/abc def"),
            "/org/rump/track/ym_12345_abc_def"
        );
        assert_eq!(track_object_path(""), "/org/rump/track/unknown");
        let long = "a".repeat(300);
        let path = track_object_path(&long);
        assert_eq!(path.len(), TRACK_PATH_PREFIX.len() + MAX_TRACK_ID_LEN);
        assert!(OwnedObjectPath::try_from(path).is_ok());
        assert!(OwnedObjectPath::try_from(track_object_path("local:/a b.mp3")).is_ok());
        assert!(OwnedObjectPath::try_from(track_object_path("ym:1")).is_ok());
    }

    #[test]
    fn converts_seek_positions() {
        assert_eq!(seek_target_ms(5_000, 2_000_000, 30_000), 7_000);
        assert_eq!(seek_target_ms(2_000, -5_000_000, 30_000), 0);
        assert_eq!(seek_target_ms(29_500, 5_000_000, 30_000), 30_000);
        assert_eq!(seek_target_ms(5_000, 1_000_000, 0), 6_000);
        assert_eq!(set_position_ms(12_345_678, 30_000), 12_345);
        assert_eq!(set_position_ms(-5, 30_000), 0);
        assert_eq!(set_position_ms(99_000_000, 30_000), 30_000);
        assert_eq!(ms_to_us(1_500), 1_500_000);
        assert_eq!(ms_from_us(-1), 0);
    }

    #[test]
    fn builds_metadata_dictionary() {
        let track = Track::yandex(
            "123",
            "Track Title",
            vec!["Artist A".to_string(), "Artist B".to_string()],
            None,
            Some("Album".to_string()),
            Some("456".to_string()),
            180_000,
            Some("https://example.invalid/cover.jpg".to_string()),
        );
        let snapshot = PlayerSnapshot {
            track: Some(track),
            duration_ms: 180_000,
            ..Default::default()
        };
        let metadata = build_metadata(&snapshot).expect("metadata");

        let trackid = OwnedObjectPath::try_from(metadata["mpris:trackid"].clone())
            .expect("valid trackid object path");
        assert_eq!(trackid.as_str(), "/org/rump/track/ym_123");
        assert_eq!(
            i64::try_from(metadata["mpris:length"].clone()).expect("length"),
            180_000_000
        );
        assert_eq!(
            String::try_from(metadata["xesam:title"].clone()).expect("title"),
            "Track Title"
        );
        assert_eq!(
            Vec::<String>::try_from(metadata["xesam:artist"].clone()).expect("artists"),
            vec!["Artist A".to_string(), "Artist B".to_string()]
        );
        assert_eq!(
            String::try_from(metadata["xesam:album"].clone()).expect("album"),
            "Album"
        );
        assert_eq!(
            String::try_from(metadata["mpris:artUrl"].clone()).expect("artUrl"),
            "https://example.invalid/cover.jpg"
        );

        // The property signature must be a{sv}.
        assert_eq!(
            HashMap::<String, OwnedValue>::SIGNATURE.to_string(),
            "a{sv}"
        );
    }

    #[test]
    fn builds_empty_metadata_without_track() {
        let metadata = build_metadata(&PlayerSnapshot::default()).expect("metadata");
        let trackid = OwnedObjectPath::try_from(metadata["mpris:trackid"].clone())
            .expect("valid trackid object path");
        assert_eq!(trackid.as_str(), NO_TRACK_PATH);
        assert_eq!(metadata.len(), 1);
    }

    #[test]
    fn diffs_player_properties() {
        let old = PlayerState {
            playback_status: "Stopped",
            loop_status: "None",
            shuffle: false,
            volume: 0.5,
            position_us: 0,
            metadata: build_metadata(&PlayerSnapshot::default()).expect("metadata"),
        };
        let new = PlayerState {
            playback_status: "Playing",
            loop_status: "Playlist",
            shuffle: true,
            volume: 0.6,
            position_us: 2_000_000,
            metadata: old.metadata.clone(),
        };
        let changed = diff_properties(&old, &new);
        assert!(changed.contains_key("PlaybackStatus"));
        assert!(changed.contains_key("LoopStatus"));
        assert!(changed.contains_key("Shuffle"));
        assert!(changed.contains_key("Volume"));
        assert!(changed.contains_key("Position"));
        assert!(!changed.contains_key("Metadata"));
        assert_eq!(
            String::try_from(changed["PlaybackStatus"].clone()).expect("status"),
            "Playing"
        );
    }
}
