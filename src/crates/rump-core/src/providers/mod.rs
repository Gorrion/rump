mod local;
pub mod yandex;

use async_trait::async_trait;

use crate::error::{Result, RumpError};
use crate::model::{
    AlbumSummary, ArtistSummary, PlaylistSummary, SearchResult, Station, StreamSource, Track,
};

pub use self::local::LocalProvider;
pub use self::yandex::auth::{
    TokenSource, TokenStore, YANDEX_OAUTH_AUTHORIZE_URL, normalize_token_input,
};
pub use self::yandex::{MY_WAVE_STATION, YandexProvider};

fn unsupported(provider: &str, feature: &str) -> RumpError {
    RumpError::Unsupported(format!("provider '{provider}' does not support {feature}"))
}

/// Streaming/local catalog abstraction. All playback is resolved to a local file or
/// remote stream by `resolve`, keeping playback logic provider-agnostic.
#[async_trait]
pub trait MusicProvider: Send + Sync {
    fn id(&self) -> &'static str;

    fn is_configured(&self) -> bool;

    async fn resolve(&self, track: &Track) -> Result<StreamSource>;

    async fn search_tracks(&self, _query: &str) -> Result<Vec<Track>> {
        Err(unsupported(self.id(), "track search"))
    }

    async fn search_catalog(&self, _query: &str) -> Result<Vec<SearchResult>> {
        Ok(Vec::new())
    }

    async fn liked_tracks(&self) -> Result<Vec<Track>> {
        Err(unsupported(self.id(), "liked tracks"))
    }

    async fn radio_started(&self, _station_id: &str) -> Result<()> {
        Err(unsupported(self.id(), "radio"))
    }

    async fn radio_batch(
        &self,
        _station_id: &str,
        _last_track_id: Option<&str>,
    ) -> Result<Vec<Track>> {
        Err(unsupported(self.id(), "radio"))
    }

    async fn artist_tracks(&self, _artist_id: &str) -> Result<Vec<Track>> {
        Err(unsupported(self.id(), "artist tracks"))
    }

    async fn artist_albums(&self, _artist_id: &str) -> Result<Vec<AlbumSummary>> {
        Err(unsupported(self.id(), "artist albums"))
    }

    async fn album_tracks(&self, _album_id: &str) -> Result<Vec<Track>> {
        Err(unsupported(self.id(), "album tracks"))
    }

    async fn playlist_tracks(&self, _uid: &str, _kind: &str) -> Result<Vec<Track>> {
        Err(unsupported(self.id(), "playlist tracks"))
    }

    async fn user_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        Err(unsupported(self.id(), "user playlists"))
    }

    async fn create_playlist(&self, _title: &str) -> Result<PlaylistSummary> {
        Err(unsupported(self.id(), "playlist creation"))
    }

    async fn add_track_to_playlist(&self, _uid: &str, _kind: &str, _track: &Track) -> Result<()> {
        Err(unsupported(self.id(), "playlist editing"))
    }

    async fn delete_playlist(&self, _uid: &str, _kind: &str) -> Result<()> {
        Err(unsupported(self.id(), "playlist deletion"))
    }

    async fn remove_track_from_playlist(
        &self,
        _uid: &str,
        _kind: &str,
        _track: &Track,
    ) -> Result<bool> {
        Err(unsupported(self.id(), "playlist editing"))
    }

    async fn user_artists(&self) -> Result<Vec<ArtistSummary>> {
        Err(unsupported(self.id(), "user artists"))
    }

    async fn user_albums(&self) -> Result<Vec<AlbumSummary>> {
        Err(unsupported(self.id(), "user albums"))
    }

    async fn stations(&self) -> Result<Vec<Station>> {
        Err(unsupported(self.id(), "stations"))
    }

    async fn like(&self, _track: &Track) -> Result<()> {
        Err(unsupported(self.id(), "likes"))
    }

    async fn dislike(&self, _track: &Track) -> Result<()> {
        Err(unsupported(self.id(), "dislikes"))
    }

    async fn like_artist(&self, _artist_id: &str) -> Result<()> {
        Err(unsupported(self.id(), "artist likes"))
    }

    async fn dislike_artist(&self, _artist_id: &str) -> Result<()> {
        Err(unsupported(self.id(), "artist dislikes"))
    }

    async fn report_play(&self, _track: &Track) -> Result<()> {
        Ok(())
    }

    async fn lyrics(&self, _track: &Track) -> Result<Option<String>> {
        Ok(None)
    }
}

/// Returns the Yandex track id embedded in a track, if it is a Yandex track.
pub fn yandex_track_id(track: &Track) -> Option<&str> {
    match &track.source {
        crate::model::TrackSource::Yandex { track_id } => Some(track_id),
        _ => None,
    }
}
