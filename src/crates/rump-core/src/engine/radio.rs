use super::*;

fn unique_tracks(
    seen: &mut HashSet<String>,
    tracks: impl IntoIterator<Item = Track>,
) -> Vec<Track> {
    tracks
        .into_iter()
        .filter(|track| seen.insert(track.id.clone()))
        .collect()
}

impl Inner {
    pub(super) async fn start_wave(
        self: &Arc<Inner>,
        track_id: &str,
        autoplay: bool,
    ) -> Result<()> {
        self.start_wave_seeds(&[format!("track:{track_id}")], autoplay)
            .await
    }

    pub(super) async fn start_wave_seeds(
        self: &Arc<Inner>,
        seeds: &[String],
        autoplay: bool,
    ) -> Result<()> {
        const WAVE_BATCHES: usize = 10;
        let (session_id, first) = self.yandex.start_wave_session_seeds(seeds).await?;
        if first.is_empty() {
            return Err(RumpError::Provider("wave returned no tracks".into()));
        }
        let mut queue_track = first.first().and_then(yandex_id_of);
        let mut seen: HashSet<String> = HashSet::new();
        let mut initial = self.without_disliked(unique_tracks(&mut seen, first));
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
            initial = self.without_disliked(unique_tracks(&mut seen, batch));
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
                let fresh = unique_tracks(&mut seen, batch);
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
                        let old_len = state.queue.len();
                        let added = state.queue.append(fresh);
                        let new_len = state.queue.len();
                        if state.transient.is_none() && state.shuffle {
                            state.shuffle_cursor.on_append(old_len, new_len);
                        }
                        added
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
        let mut seen: HashSet<String> = HashSet::new();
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
            let unique = unique_tracks(&mut seen, batch);
            first = self.without_disliked(unique);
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
                let batch = unique_tracks(&mut seen, batch);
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
                        let old_len = state.queue.len();
                        let added = state.queue.append(batch);
                        let new_len = state.queue.len();
                        if state.transient.is_none() && state.shuffle {
                            state.shuffle_cursor.on_append(old_len, new_len);
                        }
                        added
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

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track::yandex(id, format!("Track {id}"), vec![], None, None, None, 0, None)
    }

    #[test]
    fn unique_tracks_dedups_across_batches_preserving_order() {
        let mut seen = HashSet::new();
        let first = unique_tracks(&mut seen, vec![track("1"), track("2"), track("1")]);
        let second = unique_tracks(
            &mut seen,
            vec![track("2"), track("3"), track("3"), track("1")],
        );
        assert_eq!(
            first.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["ym:1", "ym:2"]
        );
        assert_eq!(
            second.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["ym:3"]
        );
    }
}
