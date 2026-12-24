use tokio::task::JoinSet;

use super::*;
use crate::charts::{self, Chart, ChartEntry, ChartImportOutcome, ChartMatch, MAX_CHART_LIMIT};

const RESOLVE_CONCURRENCY: usize = 4;

struct ChartResolution {
    tracks: Vec<Track>,
    matched: Vec<ChartMatch>,
    unresolved: Vec<ChartEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportMode {
    Append,
    Load,
    Play,
}

impl ImportMode {
    fn parse(raw: Option<&str>) -> Result<Self> {
        match raw
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("append") | Some("queue") | Some("add") => Ok(Self::Append),
            Some("load") | Some("replace") => Ok(Self::Load),
            Some("play") => Ok(Self::Play),
            Some(other) => Err(RumpError::Invalid(format!(
                "unknown queue mode '{other}'; use append, load or play"
            ))),
        }
    }
}

impl Engine {
    pub async fn fetch_chart(
        &self,
        source: &str,
        region: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Chart> {
        charts::fetch_chart(&self.inner.yandex.http_client(), source, region, limit).await
    }

    /// Resolves a requested song list against Yandex Music and applies the
    /// tracks to the queue (`append`, `load` or `play`). Unmatched entries stay
    /// in the queue as disabled placeholders to preserve chart order.
    pub async fn import_song_list(
        &self,
        entries: &[ChartEntry],
        mode: &str,
        source: Option<String>,
        title: Option<String>,
    ) -> Result<ChartImportOutcome> {
        let mode = ImportMode::parse(Some(mode))?;
        if entries.is_empty() {
            return Err(RumpError::Invalid("song list is empty".into()));
        }
        if entries.len() > MAX_CHART_LIMIT {
            return Err(RumpError::Invalid(format!(
                "song list is too long ({} entries); maximum is {MAX_CHART_LIMIT}",
                entries.len()
            )));
        }
        if !self.inner.yandex.is_configured() {
            return Err(RumpError::Auth(
                "Yandex Music token is not configured; run `rump auth login` or set RUMP_YM_TOKEN"
                    .into(),
            ));
        }
        let resolution = self.inner.resolve_chart_entries(entries).await;
        let tracks = resolution.tracks;
        let added = match mode {
            ImportMode::Append => {
                let queue_empty = {
                    let state = self.inner.lock_state();
                    state.queue.is_empty() && state.transient.is_none()
                };
                if queue_empty {
                    let count = tracks.len();
                    self.inner.load_tracks_with_title(
                        tracks,
                        source.as_deref().unwrap_or("chart"),
                        title,
                    )?;
                    count
                } else {
                    self.inner.append_tracks(tracks)?
                }
            }
            ImportMode::Load => {
                let count = tracks.len();
                self.inner.load_tracks_with_title(
                    tracks,
                    source.as_deref().unwrap_or("chart"),
                    title,
                )?;
                count
            }
            ImportMode::Play => {
                let count = tracks.len();
                self.inner
                    .play_tracks_with_title(tracks, Some(0), source, title)
                    .await?;
                count
            }
        };
        Ok(ChartImportOutcome {
            matched: resolution.matched,
            unresolved: resolution.unresolved,
            added,
        })
    }
}

impl Inner {
    async fn resolve_chart_entries(&self, entries: &[ChartEntry]) -> ChartResolution {
        let yandex = self.yandex.clone();
        let mut tracks = Vec::new();
        let mut matched = Vec::new();
        let mut unresolved = Vec::new();
        for chunk in entries.chunks(RESOLVE_CONCURRENCY) {
            let mut tasks = JoinSet::new();
            for (offset, entry) in chunk.iter().cloned().enumerate() {
                let yandex = yandex.clone();
                tasks.spawn(async move {
                    let query = match (entry.artist.trim(), entry.title.trim()) {
                        ("", title) => title.to_string(),
                        (artist, title) => format!("{artist} {title}"),
                    };
                    let candidate = match yandex.fetch_search_tracks(&query).await {
                        Ok(candidates) => charts::best_match(&entry, &candidates),
                        Err(err) => {
                            tracing::warn!(error = %err, query = %query, "chart song lookup failed");
                            None
                        }
                    };
                    (offset, entry, candidate)
                });
            }
            let mut chunk_results: Vec<Option<(ChartEntry, Option<Track>)>> =
                vec![None; chunk.len()];
            while let Some(joined) = tasks.join_next().await {
                match joined {
                    Ok((offset, entry, candidate)) => {
                        chunk_results[offset] = Some((entry, candidate));
                    }
                    Err(err) => tracing::warn!(error = %err, "chart song lookup task failed"),
                }
            }
            for (entry, candidate) in chunk_results.into_iter().flatten() {
                match candidate {
                    Some(track) => {
                        tracks.push(track.clone());
                        matched.push(ChartMatch {
                            requested: entry,
                            track,
                        });
                    }
                    None => {
                        let artist = entry.artist.trim();
                        let artists = if artist.is_empty() {
                            Vec::new()
                        } else {
                            vec![artist.to_string()]
                        };
                        tracks.push(Track::unavailable(entry.title.trim(), artists));
                        unresolved.push(entry);
                    }
                }
            }
        }
        ChartResolution {
            tracks,
            matched,
            unresolved,
        }
    }
}
