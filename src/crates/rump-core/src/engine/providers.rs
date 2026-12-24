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
            TrackSource::Url { .. } | TrackSource::Unavailable => None,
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

    pub(super) async fn start_disliked(&self, autoplay: bool) -> Result<()> {
        let tracks = self.disliked_tracks().await?;
        if tracks.is_empty() {
            return Err(RumpError::NotFound("no disliked tracks found".into()));
        }
        if autoplay {
            self.play_tracks(tracks, Some(0), Some("disliked".into()))
                .await
        } else {
            self.load_tracks(tracks, "disliked")
        }
    }

    async fn disliked_tracks(&self) -> Result<Vec<Track>> {
        if self.yandex.is_configured() {
            let tracks = self.yandex.fetch_disliked_tracks().await?;
            let changed = {
                let mut disliked = lock(&self.disliked);
                let changed = disliked.replace_tracks(&tracks);
                if changed && let Err(err) = disliked.save(&self.paths.disliked_tracks_path()) {
                    tracing::warn!(error = %err, "failed to save disliked tracks");
                }
                changed
            };
            if changed {
                self.emit_state();
            }
            return Ok(tracks);
        }
        Ok(lock(&self.disliked).tracks())
    }
}
