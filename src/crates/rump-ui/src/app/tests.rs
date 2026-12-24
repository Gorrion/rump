use super::lyrics::{
    LYRICS_FONT_MAX, LYRICS_FONT_MIN, LyricLine, lyric_font_size, lyric_line_index, parse_lyrics,
    upcoming_lyric_line, with_estimated_timing,
};
use super::text::{is_current_track, playlist_matches, track_display, wave_by_artist_label};
use super::widgets::queue_follow_scroll_offset;
use super::yandex::{
    add_targets_selected_playlist, external_queue_title, refresh_playlist_autoplay,
    reselect_reloads_playlist,
};
use super::*;

#[test]
fn fitted_viz_height_keeps_playlist_visible() {
    let fixed = super::PLAYLIST_GAP + (super::VIZ_FRAME_ESTIMATE - super::VIZ_HEIGHT);
    let available = 400.0;
    let fitted = super::RumpApp::fitted_viz_height(available, 320.0, true, false);
    assert!((fitted - (available - fixed - super::MIN_PLAYLIST_HEIGHT)).abs() < 0.01);
    assert!(available - fixed - fitted >= super::MIN_PLAYLIST_HEIGHT - 0.01);
    assert_eq!(
        super::RumpApp::fitted_viz_height(900.0, 320.0, true, false),
        320.0
    );
    assert_eq!(
        super::RumpApp::fitted_viz_height(400.0, 120.0, false, false),
        0.0
    );
}

#[test]
fn fitted_viz_height_respects_equalizer_reserve() {
    let available = 400.0;
    let plain = super::RumpApp::fitted_viz_height(available, 320.0, true, false);
    let with_eq = super::RumpApp::fitted_viz_height(available, 320.0, true, true);
    assert!(with_eq < plain);
    assert!((plain - with_eq - (super::PLAYLIST_GAP + super::EQ_FRAME_ESTIMATE)).abs() < 0.01);
}

#[test]
fn refreshing_a_playing_wave_playlist_autoplays_the_new_wave() {
    let wave = SelectedPlaylist::Wave {
        track_id: "42".into(),
        label: "Wave".into(),
    };
    let preset = SelectedPlaylist::PresetWave {
        id: "diversity:discover".into(),
        title: "Незнакомое".into(),
        seeds: vec!["diversity:discover".into()],
    };
    assert!(refresh_playlist_autoplay(&SelectedPlaylist::MyWave, true));
    assert!(refresh_playlist_autoplay(&wave, true));
    assert!(refresh_playlist_autoplay(&preset, true));
    assert!(!refresh_playlist_autoplay(&SelectedPlaylist::MyWave, false));
    assert!(!refresh_playlist_autoplay(&wave, false));
    assert!(!refresh_playlist_autoplay(&preset, false));
    assert!(!refresh_playlist_autoplay(&SelectedPlaylist::Liked, true));
    assert!(!refresh_playlist_autoplay(&SelectedPlaylist::Disliked, true));
    assert!(!refresh_playlist_autoplay(
        &SelectedPlaylist::User {
            uid: "1".into(),
            kind: "3".into(),
            title: "Road Trip".into(),
        },
        true
    ));
    assert!(!refresh_playlist_autoplay(
        &SelectedPlaylist::Chart {
            chart_type: "russia".into(),
            title: "Chart: Russia".into(),
        },
        true
    ));
}

#[test]
fn adding_to_selected_user_playlist_refreshes_it() {
    let selected = SelectedPlaylist::User {
        uid: "42".into(),
        kind: "7".into(),
        title: "Road Trip".into(),
    };
    assert!(add_targets_selected_playlist(Some(&selected), "42", "7"));
    assert!(!add_targets_selected_playlist(Some(&selected), "42", "8"));
    assert!(!add_targets_selected_playlist(Some(&selected), "43", "7"));
    assert!(!add_targets_selected_playlist(
        Some(&SelectedPlaylist::Liked),
        "42",
        "7"
    ));
    assert!(!add_targets_selected_playlist(None, "42", "7"));
}

#[test]
fn reselecting_active_playlist_reloads_in_place() {
    let liked = SelectedPlaylist::Liked;
    let other = SelectedPlaylist::Disliked;
    assert!(reselect_reloads_playlist(Some(&liked), &liked, true));
    assert!(!reselect_reloads_playlist(Some(&liked), &liked, false));
    assert!(!reselect_reloads_playlist(Some(&liked), &other, true));
    assert!(!reselect_reloads_playlist(None, &liked, true));
    assert!(reselect_reloads_playlist(
        Some(&SelectedPlaylist::MyWave),
        &SelectedPlaylist::MyWave,
        true
    ));
}

#[test]
fn external_queue_titles_describe_loaded_chart_or_mcp_playlist() {
    assert_eq!(
        external_queue_title(
            Some("chart"),
            Some("Apple Music Top Songs — US"),
            Language::English
        )
        .as_deref(),
        Some("Apple Music Top Songs — US")
    );
    assert_eq!(
        external_queue_title(Some("song-list"), None, Language::English).as_deref(),
        Some("MCP playlist")
    );
    assert_eq!(
        external_queue_title(Some("song-list"), Some("Road Trip"), Language::English).as_deref(),
        Some("MCP playlist: Road Trip")
    );
    assert_eq!(
        external_queue_title(Some("song-list"), None, Language::Russian).as_deref(),
        Some("Плейлист MCP")
    );
    assert_eq!(
        external_queue_title(Some("mywave"), None, Language::English),
        None
    );
    assert_eq!(
        external_queue_title(Some("chart"), None, Language::English),
        None
    );
}

#[test]
fn playlist_filter_matches_case_insensitively() {
    assert!(playlist_matches("Road Trip", ""));
    assert!(playlist_matches("Road Trip", "road"));
    assert!(playlist_matches("Road Trip", "trip"));
    assert!(!playlist_matches("Road Trip", "jazz"));
    assert!(playlist_matches("Любимое", "люб"));
}

#[test]
fn artist_wave_label_uses_artist_name() {
    assert_eq!(
        wave_by_artist_label("Radiohead", Language::English),
        "Wave by the Radiohead"
    );
    assert_eq!(
        wave_by_artist_label("Radiohead", Language::Russian),
        "Волна по исполнителю Radiohead"
    );
}

#[test]
fn track_display_uses_artist_only_when_present() {
    let local = Track::local(PathBuf::from("/music/song.flac"), "Song", 1000);
    assert_eq!(track_display(&local, Language::English), "Song");
    let yandex = Track::yandex(
        "1",
        "Song",
        vec!["Artist".into()],
        None,
        None,
        None,
        1000,
        None,
    );
    assert_eq!(track_display(&yandex, Language::English), "Song — Artist");
}

#[test]
fn parses_timed_lrc_with_multiple_timestamps_and_metadata() {
    let parsed = parse_lyrics(
        "[ar:Artist]\n[ti:Song]\n[00:01.00]First line\n[00:05.50][00:09.00]Second line\n[Chorus]\n[01:02:03.250]Late",
    );
    assert!(parsed.timed);
    assert_eq!(
        parsed.lines,
        vec![
            LyricLine {
                time_ms: 1_000,
                text: "First line".into()
            },
            LyricLine {
                time_ms: 5_500,
                text: "Second line".into()
            },
            LyricLine {
                time_ms: 9_000,
                text: "Second line".into()
            },
            LyricLine {
                time_ms: 3_723_250,
                text: "Late".into()
            },
        ]
    );
}

#[test]
fn falls_back_to_plain_lyrics_without_timestamps() {
    let parsed = parse_lyrics("[ar:Artist]\nLine one\n[Chorus]\nLine two");
    assert!(!parsed.timed);
    assert_eq!(
        parsed
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec!["Line one", "[Chorus]", "Line two"]
    );
}

#[test]
fn estimates_timing_for_plain_lyrics_from_duration() {
    let parsed = parse_lyrics("One\n[Verse 1]\nTwo\n[Chorus]\nThree");
    let timed = with_estimated_timing(&parsed, 12_000);
    assert!(timed.timed);
    assert_eq!(
        timed
            .lines
            .iter()
            .map(|line| (line.time_ms, line.text.as_str()))
            .collect::<Vec<_>>(),
        vec![(0, "One"), (4_000, "Two"), (8_000, "Three")]
    );
    assert_eq!(lyric_line_index(&timed.lines, 4_500), Some(1));
    assert_eq!(lyric_line_index(&timed.lines, 11_000), Some(2));
}

#[test]
fn keeps_plain_lyrics_when_duration_unknown_or_already_timed() {
    let plain = parse_lyrics("One\nTwo");
    assert!(!with_estimated_timing(&plain, 0).timed);
    let timed = parse_lyrics("[00:01.00]One\n[00:03.00]Two");
    assert_eq!(with_estimated_timing(&timed, 10_000), timed);
}

#[test]
fn selects_current_lyric_line_by_position() {
    let lines = parse_lyrics("[00:01.00]One\n[00:05.50]Two\n[00:09.00]Three").lines;
    assert_eq!(lyric_line_index(&lines, 0), Some(0));
    assert_eq!(lyric_line_index(&lines, 1_000), Some(0));
    assert_eq!(lyric_line_index(&lines, 5_499), Some(0));
    assert_eq!(lyric_line_index(&lines, 5_500), Some(1));
    assert_eq!(lyric_line_index(&lines, 9_000), Some(2));
    assert_eq!(lyric_line_index(&lines, 60_000), Some(2));
    assert_eq!(lyric_line_index(&[], 1_000), None);
}

#[test]
fn underlines_only_the_upcoming_lyric_line() {
    let lines = parse_lyrics("[00:01.00]One\n[00:05.50]Two\n[00:09.00]Three").lines;
    assert_eq!(upcoming_lyric_line(&lines, 0).map(|(i, _)| i), Some(0));
    assert!((upcoming_lyric_line(&lines, 500).unwrap().1 - 0.5).abs() < 0.01);
    assert_eq!(upcoming_lyric_line(&lines, 1_000).map(|(i, _)| i), Some(1));
    assert!((upcoming_lyric_line(&lines, 3_250).unwrap().1 - 0.5).abs() < 0.01);
    assert_eq!(upcoming_lyric_line(&lines, 5_500).map(|(i, _)| i), Some(2));
    assert!(upcoming_lyric_line(&lines, 8_999).unwrap().1 < 0.01);
    assert_eq!(upcoming_lyric_line(&lines, 9_000), None);
    assert_eq!(upcoming_lyric_line(&lines, 60_000), None);
    assert_eq!(upcoming_lyric_line(&[], 0), None);
}

#[test]
fn lyric_font_size_grows_for_shorter_lines() {
    let width = 276.0;
    let short = lyric_font_size("Hi", width, LYRICS_FONT_MAX, LYRICS_FONT_MIN);
    let medium = lyric_font_size(
        "Never gonna give you up",
        width,
        LYRICS_FONT_MAX,
        LYRICS_FONT_MIN,
    );
    let long = lyric_font_size(
        "A very long lyric line that keeps going and going forever",
        width,
        LYRICS_FONT_MAX,
        LYRICS_FONT_MIN,
    );
    assert!(short > medium);
    assert!(medium > long);
    assert!(short <= LYRICS_FONT_MAX);
    assert!(long >= LYRICS_FONT_MIN);
}

#[test]
fn queue_follow_scrolls_down_one_row_when_next_song_leaves_view() {
    let step = 25.0;
    let height = 21.0;
    assert_eq!(
        queue_follow_scroll_offset(2, step, height, 0.0, 100.0, 500.0),
        None
    );
    let target = queue_follow_scroll_offset(4, step, height, 0.0, 100.0, 500.0)
        .expect("row just below the view scrolls into view");
    assert_eq!(target, 21.0);
    assert_eq!(
        queue_follow_scroll_offset(4, step, height, target, 100.0, 500.0),
        None
    );
    let next = queue_follow_scroll_offset(5, step, height, target, 100.0, 500.0)
        .expect("following row scrolls again");
    assert_eq!(next, 46.0);
    assert_eq!(
        queue_follow_scroll_offset(0, step, height, 50.0, 100.0, 500.0),
        Some(0.0)
    );
}

#[test]
fn current_track_matches_by_id() {
    let track = Track::yandex(
        "42",
        "Song",
        vec!["Artist".into()],
        None,
        None,
        None,
        1000,
        None,
    );
    let other = Track::yandex("43", "Other", Vec::new(), None, None, None, 1000, None);
    assert!(is_current_track(Some(&track), &track));
    assert!(!is_current_track(Some(&other), &track));
    assert!(!is_current_track(None, &track));
}

#[test]
fn shift_click_selects_range_from_anchor() {
    let mut selection = SongSelectionState::default();
    let scope = SelectionScope::Queue;
    selection.primary_click(&scope, 3, false, false);
    assert!(!selection.is_selected(&scope, 3));
    selection.primary_click(&scope, 1, true, false);
    assert!(selection.is_selected(&scope, 1));
    assert!(selection.is_selected(&scope, 2));
    assert!(selection.is_selected(&scope, 3));
    assert!(!selection.is_selected(&scope, 0));
    assert!(!selection.is_selected(&scope, 4));
}

#[test]
fn right_click_keeps_selection_or_selects_single_row() {
    let mut selection = SongSelectionState::default();
    let scope = SelectionScope::History;
    selection.primary_click(&scope, 2, true, false);
    selection.primary_click(&scope, 4, true, false);
    assert_eq!(selection.right_click(&scope, 3), vec![2, 3, 4]);
    assert_eq!(selection.right_click(&scope, 0), vec![0]);
    assert!(!selection.is_selected(&scope, 3));
    assert!(selection.is_selected(&scope, 0));
}

#[test]
fn selection_does_not_span_scopes() {
    let mut selection = SongSelectionState::default();
    let queue = SelectionScope::Queue;
    let search = SelectionScope::SearchSongs;
    selection.primary_click(&queue, 1, true, false);
    selection.primary_click(&search, 3, true, false);
    assert!(!selection.is_selected(&queue, 1));
    assert!(selection.is_selected(&search, 3));
}

#[test]
fn ctrl_click_toggles_selection_and_keeps_other_rows() {
    let mut selection = SongSelectionState::default();
    let scope = SelectionScope::Queue;
    selection.primary_click(&scope, 2, false, true);
    selection.primary_click(&scope, 5, false, true);
    assert!(selection.is_selected(&scope, 2));
    assert!(selection.is_selected(&scope, 5));
    selection.primary_click(&scope, 2, false, true);
    assert!(!selection.is_selected(&scope, 2));
    assert!(selection.is_selected(&scope, 5));
    let search = SelectionScope::SearchSongs;
    selection.primary_click(&search, 1, false, true);
    assert!(!selection.is_selected(&scope, 5));
    assert!(selection.is_selected(&search, 1));
}

#[test]
fn shift_click_without_anchor_selects_single_row() {
    let mut selection = SongSelectionState::default();
    let scope = SelectionScope::SearchSongs;
    selection.primary_click(&scope, 3, true, false);
    assert!(selection.is_selected(&scope, 3));
    assert!(!selection.is_selected(&scope, 2));
    assert!(!selection.is_selected(&scope, 4));
}

#[test]
fn select_positions_replaces_selection_in_scope() {
    let mut selection = SongSelectionState::default();
    let queue = SelectionScope::Queue;
    let search = SelectionScope::SearchSongs;
    selection.primary_click(&queue, 1, false, false);
    selection.select_positions(&search, 2, [0, 2, 3]);
    assert!(!selection.is_selected(&queue, 1));
    assert!(selection.is_selected(&search, 0));
    assert!(!selection.is_selected(&search, 1));
    assert!(selection.is_selected(&search, 2));
    assert!(selection.is_selected(&search, 3));
    assert_eq!(selection.anchor, Some(2));
}
