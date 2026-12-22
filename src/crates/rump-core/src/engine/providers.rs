use super::*;

impl Inner {
    pub(super) async fn lyrics_current(&self) -> Result<Option<String>> {
        let track = self.lock_state().current.clone();
        let Some(track) = track else {
            return Ok(None);
        };
        if let Some(cached) = lock(&self.lyrics_cache).get(&track.id).cloned() {
            return Ok(cached);
        }
        let lyrics = match &track.source {
            TrackSource::Local { .. } => self.local.lyrics(&track).await?,
            TrackSource::Yandex { .. } => self.yandex.lyrics(&track).await?,
            TrackSource::Url { .. } => None,
        };
        let mut cache = lock(&self.lyrics_cache);
        if cache.len() >= LYRICS_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(track.id.clone(), lyrics.clone());
        Ok(lyrics)
    }

    pub(super) async fn playlist_tracks(&self, uid: &str, kind: &str) -> Result<Vec<Track>> {
        let tracks = self.yandex.fetch_playlist_tracks(uid, kind).await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("playlist is empty".into()));
        }
        Ok(tracks)
    }

    pub(super) async fn chart_tracks(&self, chart_type: &str) -> Result<Vec<Track>> {
        let tracks = self.yandex.fetch_chart_tracks(chart_type).await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("chart is empty".into()));
        }
        Ok(tracks)
    }

    pub(super) async fn start_liked(&self, autoplay: bool) -> Result<()> {
        let tracks = self.yandex.fetch_liked_tracks().await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("no liked tracks found".into()));
        }
        if autoplay {
            self.play_tracks(tracks, Some(0), Some("liked".into()))
                .await
        } else {
            self.load_tracks(tracks, "liked")
        }
    }
}
