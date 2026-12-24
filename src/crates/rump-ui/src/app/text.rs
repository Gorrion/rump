use super::*;

pub(super) fn playlist_matches(title: &str, query_lower: &str) -> bool {
    query_lower.is_empty() || title.to_lowercase().contains(query_lower)
}

pub(super) fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    truncated.push_str("...");
    truncated
}

pub(super) fn measure_text(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), TEXT_COLOR)
        .size()
        .x
}

/// Truncates `text` with a trailing `...` so it fits in `max_width` pixels.
pub(super) fn truncate_to_width(
    ui: &egui::Ui,
    text: &str,
    font: &egui::FontId,
    max_width: f32,
) -> String {
    if measure_text(ui, text, font) <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let prefix: String = chars[..mid].iter().collect();
        if measure_text(ui, &format!("{prefix}..."), font) <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        return "...".to_string();
    }
    let prefix: String = chars[..lo].iter().collect();
    format!("{prefix}...")
}

/// Builds a `prefix + artist - title` row label that fills the available row
/// width, giving the title priority when the text has to be truncated.
pub(super) fn fit_song_row_text(
    ui: &egui::Ui,
    prefix: &str,
    artist: &str,
    title: &str,
    font: &egui::FontId,
    max_width: f32,
) -> String {
    let full = format!("{prefix}{artist} - {title}");
    if measure_text(ui, &full, font) <= max_width {
        return full;
    }
    let sep = " - ";
    let available =
        (max_width - measure_text(ui, prefix, font) - measure_text(ui, sep, font)).max(0.0);
    if available <= 0.0 {
        return truncate_to_width(ui, &full, font, max_width);
    }
    let artist_reserve = if artist.is_empty() {
        0.0
    } else {
        measure_text(ui, artist, font).min(available * 0.35)
    };
    let title_part = truncate_to_width(ui, title, font, available - artist_reserve);
    let title_width = measure_text(ui, &title_part, font);
    let artist_part = truncate_to_width(ui, artist, font, (available - title_width).max(0.0));
    format!("{prefix}{artist_part}{sep}{title_part}")
}

pub(super) fn artist_line(track: &Track, language: Language) -> String {
    if track.artists.is_empty() {
        tr(language, "Unknown artist").to_string()
    } else {
        track.artist_line()
    }
}

pub(super) fn track_display(track: &Track, language: Language) -> String {
    if track.artists.is_empty() {
        track.title.clone()
    } else {
        format!("{} — {}", track.title, artist_line(track, language))
    }
}

pub(super) fn song_tooltip(track: &Track, language: Language) -> String {
    let base = format!("{} — {}", artist_line(track, language), track.title);
    if track.is_playable() {
        base
    } else {
        format!("{base}\n{}", tr(language, "Unavailable on Yandex Music"))
    }
}

pub(super) fn is_current_track(current: Option<&Track>, track: &Track) -> bool {
    current.is_some_and(|current| current.id == track.id)
}

pub(super) fn track_yandex_id(track: &Track) -> Option<&str> {
    match &track.source {
        TrackSource::Yandex { track_id } => Some(track_id.as_str()),
        _ => None,
    }
}

pub(super) fn wave_by_song_label(track: &Track, language: Language) -> String {
    let artist = artist_line(track, language);
    if artist.is_empty() {
        tr_fmt(language, "Wave by the {}", &[&track.title])
    } else {
        tr_fmt(language, "Wave by the {} - {}", &[&track.title, &artist])
    }
}

pub(super) fn wave_by_artist_label(artist_name: &str, language: Language) -> String {
    tr_named(
        language,
        "Wave by the {artist_name}",
        "{artist_name}",
        artist_name,
    )
}
