use super::*;

impl Inner {
    pub(super) async fn start_wave(self: &Arc<Inner>, track_id: &str, autoplay: bool) -> Result<()> {
        const WAVE_BATCHES: usize = 10;
        let (session_id, first) = self.yandex.start_wave_session(track_id).await?;
        if first.is_empty() {
            return Err(RumpError::Provider("wave returned no tracks".into()));
        }
        let mut queue_track = first.first().and_then(yandex_id_of);
        let mut seen: HashSet<String> = first.iter().map(|track| track.id.clone()).collect();
        let mut initial = self.without_disliked(first);
        let mut fetched = 1;
        while initial.is_empty() && fetched < WAVE_BATCHES {
            let Some(first_id) = queue_track.clone() else {
                break;
            };
            let batch = self
                .yandex
                .fetch_wave_batch(&session_id, Some(&first_id))
                .await?;
            fetched += 1;
            if batch.is_empty() {
                break;
            }
            queue_track = batch.first().and_then(yandex_id_of);
            seen.extend(batch.iter().map(|track| track.id.clone()));
            initial = self.without_disliked(batch);
        }
        if initial.is_empty() {
            return Err(RumpError::Provider("wave returned no tracks".into()));
        }
        if autoplay {
            self.play_tracks(initial, Some(0), Some("wave".to_string()))
                .await?;
        } else {
            self.load_tracks(initial, "wave")?;
        }

        let generation = self.lock_state().radio_generation;
        let inner = self.clone();
        tokio::spawn(async move {
            for _ in fetched..WAVE_BATCHES {
                if inner.lock_state().radio_generation != generation {
                    break;
                }
                let Some(first_id) = queue_track.clone() else {
                    break;
                };
                let batch = match inner
                    .yandex
                    .fetch_wave_batch(&session_id, Some(&first_id))
                    .await
                {
                    Ok(batch) => batch,
                    Err(err) => {
                        tracing::warn!(error = %err, "wave batch fetch failed");
                        break;
                    }
                };
                if batch.is_empty() {
                    break;
                }
                queue_track = batch.first().and_then(yandex_id_of);
                let fresh: Vec<Track> = batch
                    .into_iter()
                    .filter(|track| seen.insert(track.id.clone()))
                    .collect();
                let fresh = inner.without_disliked(fresh);
                if fresh.is_empty() {
                    continue;
                }
                let added = {
                    let mut state = inner.lock_state();
                    if state.radio_generation != generation
                        || state.source.as_deref() != Some("wave")
                    {
                        0
                    } else {
                        state.queue.append(fresh)
                    }
                };
                if added == 0 {
                    break;
                }
                inner.emit_queue();
                inner.emit_state();
            }
        });
        Ok(())
    }

    pub(super) async fn start_radio(
        self: &Arc<Inner>,
        station_id: &str,
        source: &str,
        batches: usize,
        autoplay: bool,
    ) -> Result<()> {
        self.yandex.send_radio_started(station_id).await?;
        let mut last: Option<String> = None;
        let mut first = Vec::new();
        let mut fetched = 0;
        while fetched < batches {
            let batch = self
                .yandex
                .fetch_radio_batch(station_id, last.as_deref())
                .await?;
            fetched += 1;
            if batch.is_empty() {
                break;
            }
            last = batch.last().and_then(yandex_id_of);
            first = self.without_disliked(batch);
            if !first.is_empty() {
                break;
            }
        }
        if first.is_empty() {
            return Err(RumpError::Provider(
                "radio station returned no tracks".into(),
            ));
        }
        if autoplay {
            self.play_tracks(first, Some(0), Some(source.to_string()))
                .await?;
        } else {
            self.load_tracks(first, source)?;
        }

        let generation = self.lock_state().radio_generation;
        let inner = self.clone();
        let station = station_id.to_string();
        let source_label = source.to_string();
        tokio::spawn(async move {
            for _ in fetched..batches {
                if inner.lock_state().radio_generation != generation {
                    break;
                }
                let batch = match inner
                    .yandex
                    .fetch_radio_batch(&station, last.as_deref())
                    .await
                {
                    Ok(batch) => batch,
                    Err(err) => {
                        tracing::warn!(error = %err, "radio batch fetch failed");
                        break;
                    }
                };
                if batch.is_empty() {
                    break;
                }
                last = batch.last().and_then(yandex_id_of);
                let batch = inner.without_disliked(batch);
                if batch.is_empty() {
                    continue;
                }
                let added = {
                    let mut state = inner.lock_state();
                    if state.radio_generation != generation
                        || state.source.as_deref() != Some(source_label.as_str())
                    {
                        0
                    } else {
                        state.queue.append(batch)
                    }
                };
                if added == 0 {
                    break;
                }
                inner.emit_queue();
                inner.emit_state();
            }
        });
        Ok(())
    }
}
