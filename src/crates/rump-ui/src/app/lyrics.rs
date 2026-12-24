use super::*;

impl RumpApp {
    pub(super) fn poll_lyrics(&mut self) {
        let Some((track_id, rx)) = self.lyrics_pending.as_ref() else {
            return;
        };
        let reply = match rx.try_recv() {
            Ok(reply) => Some(Ok(reply)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err(tr(self.language(), "lyrics worker stopped").to_string()))
            }
        };
        let Some(reply) = reply else {
            return;
        };
        let track_id = track_id.clone();
        self.lyrics_pending = None;
        let text = match reply {
            Ok(Ok(value)) => value
                .get("lyrics")
                .and_then(Value::as_str)
                .map(String::from),
            Ok(Err(_)) | Err(_) => None,
        };
        self.lyrics_track_id = Some(track_id);
        self.lyrics_parsed = parse_lyrics(text.as_deref().unwrap_or(""));
        self.lyrics_anim = LyricsAnimation::default();
        self.lyrics_window_active = None;
    }

    pub(super) fn ensure_lyrics(&mut self) {
        let Some(track_id) = self.snapshot.track.as_ref().map(|track| track.id.clone()) else {
            self.lyrics_parsed = ParsedLyrics::default();
            self.lyrics_track_id = None;
            self.lyrics_pending = None;
            self.lyrics_anim = LyricsAnimation::default();
            self.lyrics_window_active = None;
            return;
        };
        if !self.show_lyrics && !self.show_lyrics_window {
            return;
        }
        if self.lyrics_track_id.as_deref() == Some(track_id.as_str())
            || self
                .lyrics_pending
                .as_ref()
                .is_some_and(|(pending, _)| pending == &track_id)
        {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.lyrics_pending = Some((track_id, rx));
        self.lyrics_parsed = ParsedLyrics::default();
        self.lyrics_track_id = None;
        self.lyrics_anim = LyricsAnimation::default();
        self.lyrics_window_active = None;
        let _ = self.command_tx.send(UiCommand {
            action: "lyrics".to_string(),
            params: json!({}),
            reply: Some(tx),
        });
    }

    pub(super) fn lyrics_window(&mut self, ctx: &egui::Context) {
        if !self.show_lyrics_window {
            return;
        }
        let viewport_id = egui::ViewportId::from_hash_of("rump_lyrics_viewport");
        let builder = egui::ViewportBuilder::default()
            .with_title(tr(self.language(), "Rump Lyrics"))
            .with_app_id("rump-lyrics")
            .with_icon(Arc::new(crate::brand::window_icon()))
            .with_inner_size([420.0, 560.0])
            .with_min_inner_size([260.0, 220.0]);
        let close_requested = ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
            let close_requested = ui.input(|input| input.viewport().close_requested());
            match class {
                egui::ViewportClass::EmbeddedWindow => {
                    egui::Frame::new()
                        .inner_margin(10.0)
                        .show(ui, |ui| self.lyrics_window_ui(ui));
                }
                _ => {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(PANEL_BG).inner_margin(0))
                        .show(ui, |ui| self.lyrics_window_ui(ui));
                }
            }
            close_requested
        });
        if close_requested {
            self.show_lyrics_window = false;
            self.persist_windows();
            self.lyrics_window_active = None;
            if !self.show_lyrics {
                self.lyrics_parsed = ParsedLyrics::default();
                self.lyrics_track_id = None;
                self.lyrics_pending = None;
                self.lyrics_anim = LyricsAnimation::default();
                self.lyrics_window_active = None;
            }
        }
    }

    pub(super) fn lyrics_window_ui(&mut self, ui: &mut egui::Ui) {
        let language = self.language();
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let available = ui.available_size();
        let scale = ((available.x / 420.0) * (available.y / 560.0))
            .max(0.0)
            .sqrt()
            .clamp(0.8, 2.5);
        let margin = |x: f32, y: f32| {
            egui::Margin::symmetric((x * scale).round() as i8, (y * scale).round() as i8)
        };
        let track = self.snapshot.track.clone();
        egui::Frame::new()
            .inner_margin(margin(14.0, 10.0))
            .show(ui, |ui| match &track {
                Some(track) => {
                    ui.label(
                        egui::RichText::new(&track.title)
                            .strong()
                            .size(14.0 * scale)
                            .color(TEXT_COLOR),
                    );
                    let artist = super::text::artist_line(track, language);
                    if !artist.is_empty() {
                        ui.add_space(2.0 * scale);
                        ui.label(
                            egui::RichText::new(artist)
                                .size(11.0 * scale)
                                .color(MUTED_COLOR),
                        );
                    }
                }
                None => {
                    ui.label(
                        egui::RichText::new(tr(language, "No track playing"))
                            .size(12.0 * scale)
                            .color(MUTED_COLOR),
                    );
                }
            });
        ui.separator();

        let parsed = self.lyrics_parsed.clone();
        if parsed.lines.is_empty() {
            let message = if self.lyrics_pending.is_some() {
                tr(language, "Loading lyrics...")
            } else {
                tr(language, "No lyrics for this track")
            };
            egui::Frame::new()
                .inner_margin(margin(14.0, 14.0))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(message)
                            .size(12.0 * scale)
                            .color(MUTED_COLOR),
                    );
                });
            self.lyrics_window_active = None;
            return;
        }

        let parsed = with_estimated_timing(&parsed, self.snapshot.duration_ms);
        let position_ms = self.effective_position_ms();
        let active = if parsed.timed {
            lyric_line_index(&parsed.lines, position_ms)
        } else {
            None
        };
        let upcoming = if parsed.timed {
            upcoming_lyric_line(&parsed.lines, position_ms)
        } else {
            None
        };
        let scale_id = egui::Id::unique("rump_lyrics_window_scale");
        let scale_changed = ui
            .ctx()
            .data(|data| data.get_temp::<f32>(scale_id))
            .is_some_and(|previous| (previous - scale).abs() > 0.02);
        ui.ctx().data_mut(|data| data.insert_temp(scale_id, scale));
        let scroll_to_active =
            active.is_some() && (active != self.lyrics_window_active || scale_changed);
        egui::ScrollArea::vertical()
            .id_salt("lyrics_window_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(margin(12.0, 10.0))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(0.0, 3.0 * scale);
                        for (index, line) in parsed.lines.iter().enumerate() {
                            let is_active = Some(index) == active;
                            let underline = upcoming
                                .filter(|(upcoming_index, _)| *upcoming_index == index)
                                .map(|(_, remaining)| remaining);
                            let row = egui::Frame::new()
                                .fill(if is_active {
                                    ACCENT
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .corner_radius(egui::CornerRadius::same(
                                    (4.0 * scale).round().clamp(0.0, 12.0) as u8,
                                ))
                                .inner_margin(margin(9.0, 5.0))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    let size = (if is_active { 14.5 } else { 12.5 }) * scale;
                                    let color = if is_active {
                                        ROW_SELECTED_TEXT
                                    } else {
                                        TEXT_COLOR
                                    };
                                    let label_rect = ui
                                        .vertical_centered(|ui| {
                                            let mut job = egui::text::LayoutJob::simple(
                                                line.text.clone(),
                                                egui::FontId::proportional(size),
                                                color,
                                                ui.available_width(),
                                            );
                                            job.halign = egui::Align::Center;
                                            ui.add(egui::Label::new(job).selectable(true)).rect
                                        })
                                        .inner;
                                    if let Some(remaining) = underline {
                                        paint_lyric_underline(
                                            ui.painter(),
                                            label_rect.left(),
                                            label_rect.bottom(),
                                            label_rect.width(),
                                            remaining,
                                            scale,
                                        );
                                    }
                                });
                            if is_active && scroll_to_active {
                                ui.scroll_to_rect(row.response.rect, Some(egui::Align::Center));
                            }
                        }
                    });
            });
        self.lyrics_window_active = active;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LyricLine {
    pub(super) time_ms: u64,
    pub(super) text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ParsedLyrics {
    pub(super) timed: bool,
    pub(super) lines: Vec<LyricLine>,
}

pub(super) const LYRICS_SCROLL_DURATION: Duration = Duration::from_millis(320);

pub(super) const LYRICS_FONT_MAX: f32 = 26.0;

pub(super) const LYRICS_FONT_MIN: f32 = 11.0;

pub(super) const LYRICS_NEXT_FONT_RATIO: f32 = 0.8;

pub(super) const LYRICS_NEXT_FONT_MIN: f32 = 9.5;

pub(super) const LYRICS_LINE_HEIGHT_EM: f32 = 1.3;

pub(super) const LYRICS_PANEL_MARGIN: f32 = 8.0;

pub(super) const LYRICS_PANEL_PADDING: egui::Vec2 = egui::vec2(14.0, 8.0);

pub(super) const LYRICS_ACTION_SIZE: f32 = 18.0;

pub(super) const LYRICS_ACTION_GAP: f32 = 8.0;

pub(super) const LYRICS_ACTION_WIDTH: f32 = LYRICS_ACTION_SIZE + LYRICS_ACTION_GAP;

#[derive(Debug, Clone, Default)]
pub(super) struct LyricsAnimation {
    pub(super) last_index: Option<usize>,
    pub(super) transition: Option<LyricsTransition>,
}

#[derive(Debug, Clone)]
pub(super) struct LyricsTransition {
    pub(super) from: usize,
    pub(super) to: usize,
    pub(super) started_at: Instant,
}

/// Splits LRC/plain lyrics into timed rows (multiple timestamps per line expanded).
pub(super) fn parse_lyrics(text: &str) -> ParsedLyrics {
    let text = text.trim_start_matches('\u{feff}');
    let mut timed = Vec::new();
    let mut plain = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let content = &rest[1..end];
            if let Some(time_ms) = parse_lrc_timestamp(content) {
                timestamps.push(time_ms);
                rest = rest[end + 1..].trim_start();
            } else if is_lyrics_metadata_tag(content) {
                rest = rest[end + 1..].trim_start();
            } else {
                break;
            }
        }
        let line = rest.trim();
        if line.is_empty() {
            continue;
        }
        if timestamps.is_empty() {
            plain.push(line.to_string());
        } else {
            for time_ms in timestamps {
                timed.push(LyricLine {
                    time_ms,
                    text: line.to_string(),
                });
            }
        }
    }
    if !timed.is_empty() {
        timed.sort_by_key(|line| line.time_ms);
        return ParsedLyrics {
            timed: true,
            lines: timed,
        };
    }
    ParsedLyrics {
        timed: false,
        lines: plain
            .into_iter()
            .map(|text| LyricLine { time_ms: 0, text })
            .collect(),
    }
}

pub(super) fn parse_lrc_timestamp(content: &str) -> Option<u64> {
    let parts: Vec<&str> = content.trim().split(':').collect();
    let (hours, minutes, seconds_part) = match parts.as_slice() {
        [minutes, seconds] => (0u64, minutes.parse::<u64>().ok()?, *seconds),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            *seconds,
        ),
        _ => return None,
    };
    let (seconds_part, fraction) = seconds_part
        .split_once('.')
        .or_else(|| seconds_part.split_once(','))
        .unwrap_or((seconds_part, ""));
    let seconds = seconds_part.parse::<u64>().ok()?;
    let millis = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().ok()? * 100,
        2 => fraction.parse::<u64>().ok()? * 10,
        _ => fraction.get(..3)?.parse::<u64>().ok()?,
    };
    Some(hours * 3_600_000 + minutes * 60_000 + seconds * 1000 + millis)
}

pub(super) fn is_lyrics_metadata_tag(content: &str) -> bool {
    let lower = content.trim().to_ascii_lowercase();
    let Some((key, _)) = lower.split_once(':') else {
        return false;
    };
    matches!(
        key.trim(),
        "ar" | "al" | "ti" | "by" | "offset" | "re" | "ve" | "length" | "au" | "lyricist"
    )
}

/// Gives plain (untimed) lyrics a coarse timeline spread over the track
/// duration so the overlay and lyrics window can still follow the song.
pub(super) fn with_estimated_timing(parsed: &ParsedLyrics, duration_ms: u64) -> ParsedLyrics {
    if parsed.timed || duration_ms == 0 || parsed.lines.is_empty() {
        return parsed.clone();
    }
    let lyric_lines: Vec<&LyricLine> = parsed
        .lines
        .iter()
        .filter(|line| !is_section_header(&line.text))
        .collect();
    let source = if lyric_lines.is_empty() {
        parsed.lines.iter().collect::<Vec<_>>()
    } else {
        lyric_lines
    };
    let count = source.len() as u64;
    let lines = source
        .into_iter()
        .enumerate()
        .map(|(index, line)| LyricLine {
            time_ms: duration_ms.saturating_mul(index as u64) / count,
            text: line.text.clone(),
        })
        .collect();
    ParsedLyrics { timed: true, lines }
}

pub(super) fn is_section_header(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.len() > 2 && trimmed.starts_with('[') && trimmed.ends_with(']')
}

pub(super) fn lyric_line_index(lines: &[LyricLine], position_ms: u64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let next = lines.partition_point(|line| line.time_ms <= position_ms);
    Some(next.saturating_sub(1))
}

/// Returns the line that is about to become current and how much of its
/// waiting interval is still left (1.0 at the start, 0.0 when it starts).
pub(super) fn upcoming_lyric_line(lines: &[LyricLine], position_ms: u64) -> Option<(usize, f32)> {
    let first = lines.first()?;
    if position_ms < first.time_ms {
        let remaining = (first.time_ms - position_ms) as f32 / first.time_ms.max(1) as f32;
        return Some((0, remaining.clamp(0.0, 1.0)));
    }
    let current = lyric_line_index(lines, position_ms)?;
    let next_index = current + 1;
    let next = lines.get(next_index)?;
    let start = lines[current].time_ms;
    let span = next.time_ms.saturating_sub(start).max(1);
    let remaining = next.time_ms.saturating_sub(position_ms) as f32 / span as f32;
    Some((next_index, remaining.clamp(0.0, 1.0)))
}

pub(super) fn paint_lyric_underline(
    painter: &egui::Painter,
    left: f32,
    bottom: f32,
    full_width: f32,
    remaining: f32,
    scale: f32,
) {
    let width = full_width * remaining.clamp(0.0, 1.0);
    if width <= 0.5 {
        return;
    }
    let thickness = 2.0_f32 * scale;
    let offset = 2.0_f32 * scale;
    let rect = egui::Rect::from_min_size(
        egui::pos2(left, bottom + offset),
        egui::vec2(width, thickness),
    );
    painter.rect_filled(rect, thickness / 2.0, LCD_GREEN);
}

pub(super) fn paint_lyrics_panel(clip: &egui::Painter, panel: egui::Rect, scale: f32) {
    for (expand, radius, alpha) in [(6.0, 12.0, 22u8), (4.0, 10.0, 32), (2.0, 8.0, 44)] {
        clip.rect_filled(
            panel.expand(expand * scale),
            radius * scale,
            Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
        );
    }
    clip.rect_filled(
        panel,
        6.0 * scale,
        Color32::from_rgba_unmultiplied(9, 24, 17, 232),
    );
    clip.rect_stroke(
        panel,
        6.0 * scale,
        egui::Stroke::new(
            scale.max(1.0),
            Color32::from_rgba_unmultiplied(96, 206, 140, 110),
        ),
        egui::StrokeKind::Inside,
    );
}

/// Draws the lyrics panel over the visualizer: timed lyrics show the current
/// line plus the next one on a frosted backdrop. Returns the panel rect when drawn.
pub(super) fn paint_lyrics_overlay(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    inner: egui::Rect,
    parsed: &ParsedLyrics,
    position_ms: u64,
    anim: &mut LyricsAnimation,
    scale: f32,
) -> Option<egui::Rect> {
    if inner.width() < 24.0 || inner.height() < 16.0 || parsed.lines.is_empty() {
        return None;
    }
    if parsed.timed {
        return paint_timed_lyrics(painter, inner, parsed, position_ms, anim, scale);
    }
    let text = parsed
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    paint_plain_lyrics(ui, painter, inner, &text, scale)
}

/// Small button in the trailing gutter of the lyrics panel that opens the
/// full lyrics window.
pub(super) fn lyrics_full_button_ui(
    ui: &mut egui::Ui,
    panel: egui::Rect,
    scale: f32,
    language: Language,
) -> bool {
    let content = panel.shrink2(LYRICS_PANEL_PADDING * scale);
    let size = LYRICS_ACTION_SIZE * scale;
    let top = (content.center().y - size / 2.0)
        .clamp(content.top(), (content.bottom() - size).max(content.top()));
    let rect = egui::Rect::from_min_size(
        egui::pos2(content.right() - size, top),
        egui::vec2(size, size),
    );
    let response = ui.interact(
        rect,
        ui.scope_id().with("lyrics_full_button"),
        egui::Sense::click(),
    );
    let hovered = response.hovered();
    let pressed = response.is_pointer_button_down_on();
    let fill = if pressed {
        Color32::from_rgba_unmultiplied(24, 84, 54, 250)
    } else if hovered {
        ACCENT
    } else {
        Color32::from_rgba_unmultiplied(38, 58, 47, 225)
    };
    let border_alpha = if hovered { 200 } else { 110 };
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0 * scale, fill);
    painter.rect_stroke(
        rect,
        4.0 * scale,
        egui::Stroke::new(
            scale.max(1.0),
            Color32::from_rgba_unmultiplied(96, 206, 140, border_alpha),
        ),
        egui::StrokeKind::Inside,
    );
    let c = rect.center();
    let d = size * 0.24;
    let stroke = egui::Stroke::new((1.4 * scale).max(1.2), LCD_TITLE);
    let a = c + egui::vec2(-d, d);
    let b = c + egui::vec2(d, -d);
    painter.line_segment([a, b], stroke);
    painter.line_segment([b, b + egui::vec2(-d * 0.75, 0.0)], stroke);
    painter.line_segment([b, b + egui::vec2(0.0, d * 0.75)], stroke);
    painter.line_segment([a, a + egui::vec2(d * 0.75, 0.0)], stroke);
    painter.line_segment([a, a + egui::vec2(0.0, -d * 0.75)], stroke);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tr(language, "Open full lyrics"))
        .clicked()
}

pub(super) fn lyric_color(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(236, 255, 242, alpha)
}

/// Largest font size for a lyric line, driven by its length: short lines grow
/// toward `max_size`, long lines shrink so they stay on one line.
pub(super) fn lyric_font_size(
    text: &str,
    available_width: f32,
    max_size: f32,
    min_size: f32,
) -> f32 {
    let min_size = min_size.min(max_size);
    let chars = text.chars().count().max(1) as f32;
    let by_length = max_size - (chars - 1.0) * 0.32;
    let by_width = available_width / (chars * 0.52);
    by_length.min(by_width).clamp(min_size, max_size)
}

pub(super) fn lyric_bold_offset(font_size: f32) -> f32 {
    (font_size * 0.045).max(0.4)
}

/// Paints a lyric galley twice with a small offset to thicken the strokes
/// (egui ships without a bold proportional face).
pub(super) fn paint_lyric_galley(
    painter: &egui::Painter,
    top_left: egui::Pos2,
    galley: &Arc<egui::Galley>,
    color: Color32,
    font_size: f32,
) {
    let delta = egui::vec2(lyric_bold_offset(font_size) * 0.5, 0.0);
    painter.galley(top_left - delta, galley.clone(), color);
    painter.galley(top_left + delta, galley.clone(), color);
}

pub(super) fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

pub(super) fn lerp_f32(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

pub(super) fn paint_timed_lyrics(
    painter: &egui::Painter,
    inner: egui::Rect,
    parsed: &ParsedLyrics,
    position_ms: u64,
    anim: &mut LyricsAnimation,
    scale: f32,
) -> Option<egui::Rect> {
    let Some(index) = lyric_line_index(&parsed.lines, position_ms) else {
        anim.last_index = None;
        anim.transition = None;
        return None;
    };
    if anim.last_index != Some(index) {
        if let Some(last) = anim.last_index
            && index == last + 1
        {
            anim.transition = Some(LyricsTransition {
                from: last,
                to: index,
                started_at: Instant::now(),
            });
        } else {
            anim.transition = None;
        }
        anim.last_index = Some(index);
    }
    let now = Instant::now();
    let active = anim.transition.clone();
    let transition = active.and_then(|tr| {
        if tr.to != index || tr.from >= index {
            anim.transition = None;
            return None;
        }
        let elapsed = now.saturating_duration_since(tr.started_at);
        if elapsed >= LYRICS_SCROLL_DURATION {
            anim.transition = None;
            None
        } else {
            Some((
                tr.from,
                elapsed.as_secs_f32() / LYRICS_SCROLL_DURATION.as_secs_f32(),
            ))
        }
    });
    let current_text = &parsed.lines[index].text;
    let next_line = parsed.lines.get(index + 1);
    let upcoming = upcoming_lyric_line(&parsed.lines, position_ms);
    let row_gap = 3.0_f32 * scale;
    let bounds = inner.shrink2(egui::vec2(
        LYRICS_PANEL_MARGIN * scale,
        LYRICS_PANEL_MARGIN * scale,
    ));
    let padding = LYRICS_PANEL_PADDING * scale;
    let action_width = LYRICS_ACTION_WIDTH * scale;
    let min_panel = egui::vec2(24.0, 18.0) * scale;
    let max_size = bounds.size();
    let content_max = egui::vec2(
        (max_size.x - padding.x * 2.0 - action_width).max(24.0 * scale),
        (max_size.y - padding.y * 2.0).max(18.0 * scale),
    );
    let lines_in_panel = if next_line.is_some() {
        1.0 + LYRICS_NEXT_FONT_RATIO
    } else {
        1.0
    };
    let height_cap = ((content_max.y - if next_line.is_some() { row_gap } else { 0.0 })
        / (LYRICS_LINE_HEIGHT_EM * lines_in_panel))
        .max(6.0 * scale);
    let current_max = (LYRICS_FONT_MAX * scale).min(height_cap);
    let current_min = LYRICS_FONT_MIN * scale;
    let next_min = LYRICS_NEXT_FONT_MIN * scale;
    let current_font = lyric_font_size(current_text, content_max.x, current_max, current_min);
    let next_font = next_line.map(|line| {
        let desired = (current_font * LYRICS_NEXT_FONT_RATIO).max(next_min);
        lyric_font_size(&line.text, content_max.x, desired, next_min)
    });
    let wrap_width = content_max.x;
    let current_color = lyric_color(255);
    let next_color = lyric_color(155);
    let layout_line = |text: &str, size: f32, color: Color32| {
        let job = egui::text::LayoutJob::simple(
            text.to_string(),
            egui::FontId::proportional(size),
            color,
            wrap_width,
        );
        painter.layout_job(job)
    };
    let current_galley = layout_line(current_text, current_font, current_color);
    let next_galley = next_line
        .zip(next_font)
        .map(|(line, font)| layout_line(&line.text, font, next_color));
    let current_size = current_galley.size();
    let next_size = next_galley.as_ref().map(|galley| galley.size());
    let animated = transition
        .zip(transition.and_then(|(from, _)| parsed.lines.get(from)))
        .map(|((_, raw), prev_line)| {
            let progress = ease_out_cubic(raw);
            let prev_color = lyric_color((255.0 * (1.0 - progress)).round() as u8);
            let prev_font =
                lyric_font_size(&prev_line.text, content_max.x, current_max, current_min);
            let prev_galley = layout_line(&prev_line.text, prev_font, prev_color);
            (progress, prev_galley, prev_font)
        });
    let end_width = current_size.x.max(next_size.map_or(0.0, |size| size.x));
    let end_height = current_size.y + next_size.map_or(0.0, |size| row_gap + size.y);
    let (content_width, content_height) = match &animated {
        Some((progress, prev_galley, _)) => {
            let prev_size = prev_galley.size();
            let start_width = prev_size.x.max(current_size.x);
            let start_height = prev_size.y + row_gap + current_size.y;
            (
                lerp_f32(start_width, end_width, *progress),
                lerp_f32(start_height, end_height, *progress),
            )
        }
        None => (end_width, end_height),
    };
    let panel_size = egui::vec2(
        (content_width + padding.x * 2.0 + action_width)
            .min(max_size.x)
            .max(min_panel.x),
        (content_height + padding.y * 2.0)
            .min(max_size.y)
            .max(min_panel.y),
    );
    let panel = egui::Rect::from_min_size(
        egui::pos2(bounds.center().x - panel_size.x / 2.0, bounds.top()),
        panel_size,
    );
    let clip = painter.with_clip_rect(inner);
    paint_lyrics_panel(&clip, panel, scale);
    let content_rect = panel.shrink2(padding);
    let text_rect = egui::Rect::from_min_max(
        content_rect.min,
        egui::pos2(content_rect.right() - action_width, content_rect.bottom()),
    );
    let text_clip = painter.with_clip_rect(inner.intersect(text_rect));
    let underline_clip = painter.with_clip_rect(inner.intersect(panel));
    let center_x = text_rect.center().x;
    let top_y = text_rect.top();
    if let Some((progress, prev_galley, prev_font)) = animated {
        let prev_size = prev_galley.size();
        let delta = prev_size.y + row_gap;
        let prev_color = lyric_color((255.0 * (1.0 - progress)).round() as u8);
        let incoming_color = lyric_color((155.0 + 100.0 * progress).round() as u8);
        let incoming_galley = layout_line(current_text, current_font, incoming_color);
        let incoming_y = top_y + (1.0 - progress) * delta;
        paint_lyric_galley(
            &text_clip,
            egui::pos2(center_x - prev_size.x / 2.0, top_y - progress * delta),
            &prev_galley,
            prev_color,
            prev_font,
        );
        paint_lyric_galley(
            &text_clip,
            egui::pos2(center_x - current_size.x / 2.0, incoming_y),
            &incoming_galley,
            incoming_color,
            current_font,
        );
        if let (Some(next_line), Some(next_font), Some(next_size)) =
            (next_line, next_font, next_size)
        {
            let next_anim_color = lyric_color((155.0 * progress).round() as u8);
            let entering = layout_line(&next_line.text, next_font, next_anim_color);
            let entering_y = incoming_y + current_size.y + row_gap;
            let entering_x = center_x - next_size.x / 2.0;
            paint_lyric_galley(
                &text_clip,
                egui::pos2(entering_x, entering_y),
                &entering,
                next_anim_color,
                next_font,
            );
            if let Some((upcoming_index, remaining)) = upcoming
                && upcoming_index == index + 1
            {
                paint_lyric_underline(
                    &underline_clip,
                    entering_x,
                    entering_y + next_size.y,
                    next_size.x,
                    remaining,
                    scale,
                );
            }
        }
        return Some(panel);
    }
    let current_x = center_x - current_size.x / 2.0;
    paint_lyric_galley(
        &text_clip,
        egui::pos2(current_x, top_y),
        &current_galley,
        current_color,
        current_font,
    );
    if let Some((upcoming_index, remaining)) = upcoming
        && upcoming_index == index
    {
        paint_lyric_underline(
            &underline_clip,
            current_x,
            top_y + current_size.y,
            current_size.x,
            remaining,
            scale,
        );
    }
    if let (Some(next_galley), Some(next_font), Some(next_size)) =
        (next_galley, next_font, next_size)
        && top_y + current_size.y + row_gap < text_rect.bottom()
    {
        let next_y = top_y + current_size.y + row_gap;
        let next_x = center_x - next_size.x / 2.0;
        paint_lyric_galley(
            &text_clip,
            egui::pos2(next_x, next_y),
            &next_galley,
            next_color,
            next_font,
        );
        if let Some((upcoming_index, remaining)) = upcoming
            && upcoming_index == index + 1
        {
            paint_lyric_underline(
                &underline_clip,
                next_x,
                next_y + next_size.y,
                next_size.x,
                remaining,
                scale,
            );
        }
    }
    Some(panel)
}

pub(super) fn paint_plain_lyrics(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    inner: egui::Rect,
    text: &str,
    scale: f32,
) -> Option<egui::Rect> {
    let text_color = lyric_color(255);
    let bounds = inner.shrink2(egui::vec2(
        LYRICS_PANEL_MARGIN * scale,
        LYRICS_PANEL_MARGIN * scale,
    ));
    let padding = LYRICS_PANEL_PADDING * scale;
    let action_width = LYRICS_ACTION_WIDTH * scale;
    let min_panel = egui::vec2(24.0, 18.0) * scale;
    let max_size = bounds.size();
    let wrap_width = (max_size.x - padding.x * 2.0 - action_width).max(24.0 * scale);
    let longest = text
        .lines()
        .max_by_key(|line| line.chars().count())
        .unwrap_or(text);
    let font_size = lyric_font_size(
        longest,
        wrap_width,
        LYRICS_FONT_MAX * scale,
        LYRICS_FONT_MIN * scale,
    );
    let font = egui::FontId::proportional(font_size);
    let job = egui::text::LayoutJob::simple(text.to_string(), font, text_color, wrap_width);
    let galley = painter.layout_job(job);
    let galley_size = galley.size();
    let desired = galley_size + padding * 2.0 + egui::vec2(action_width, 0.0);
    let panel_size = egui::vec2(
        desired.x.min(max_size.x).max(min_panel.x),
        desired.y.min(max_size.y).max(min_panel.y),
    );
    let panel = egui::Rect::from_min_size(
        egui::pos2(bounds.center().x - panel_size.x / 2.0, bounds.top()),
        panel_size,
    );
    let clip = painter.with_clip_rect(inner);
    paint_lyrics_panel(&clip, panel, scale);
    let content_rect = panel.shrink2(padding);
    let text_rect = egui::Rect::from_min_max(
        content_rect.min,
        egui::pos2(content_rect.right() - action_width, content_rect.bottom()),
    );
    let text_clip = painter.with_clip_rect(inner.intersect(text_rect));
    if galley_size.y <= text_rect.height() + 0.5 && galley_size.x <= text_rect.width() + 0.5 {
        let pos = egui::pos2(text_rect.center().x - galley_size.x / 2.0, text_rect.top());
        paint_lyric_galley(&text_clip, pos, &galley, text_color, font_size);
    } else {
        ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
            ui.set_clip_rect(text_rect);
            egui::ScrollArea::vertical()
                .id_salt("viz_lyrics_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let row_width = ui.available_width();
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(row_width, galley_size.y),
                        egui::Sense::hover(),
                    );
                    let pos = egui::pos2(rect.center().x - galley_size.x / 2.0, rect.top());
                    paint_lyric_galley(ui.painter(), pos, &galley, text_color, font_size);
                });
        });
    }
    Some(panel)
}
