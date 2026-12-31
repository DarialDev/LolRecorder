//! Choosing a piece of the video on the timeline and saving it as a clip.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use lolrec_engine::Source;

use super::{Action, App, Drag, HEADER, INK, icon};
use crate::clips;
use crate::gfx::{Align, Color, Font, Rect};
use crate::library::Job;

/// Shortest clip, in seconds.
const SHORTEST: f64 = 1.0;
/// Least time shown on each side of the piece.
const MARGIN: f64 = 20.0;

/// The piece being chosen.
pub struct Trim {
    pub start: f64,
    pub end: f64,
    /// When the video allows a clip to start.
    starts: Vec<f64>,
    /// Last time seen during playback, to stop at the end of the piece.
    seen: f64,
}

/// A short message over the video.
pub struct Toast {
    text: String,
    /// What can be done about it.
    button: Option<(&'static str, Action)>,
    pub until: Instant,
}

/// The part of the video to show around a piece of it.
fn around(start: f64, end: f64, duration: f64) -> (f64, f64) {
    let margin = ((end - start) * 0.5).max(MARGIN);
    ((start - margin).max(0.0), (end + margin).min(duration))
}

/// The last possible start up to `time`.
fn snap(starts: &[f64], time: f64) -> f64 {
    let after = starts.partition_point(|s| *s <= time + 0.001);
    starts[..after].last().copied().unwrap_or(0.0)
}

impl App {
    /// Offers a piece around what is on screen.
    pub(super) fn start_trim(&mut self) {
        let duration = self.player.duration();
        let Some(path) = self.selected_path().filter(|_| duration > SHORTEST) else {
            return;
        };
        let starts = match Source::open(&path) {
            Ok(source) => source.starts(),
            Err(_) => return self.say("Este video no se puede cortar", None),
        };
        self.started = true;
        self.popover = None;
        let now = self.player.time();
        let start = snap(&starts, now - 10.0);
        let end = (now + 20.0).min(duration);
        self.trim = Some(Trim {
            start: start.min(snap(&starts, end - SHORTEST)),
            end,
            starts,
            seen: now,
        });
        self.window = around(start, end, duration);
    }

    pub(super) fn save_clip(&mut self) {
        if let (Some(trim), Some(video)) = (self.trim.take(), self.selected_path()) {
            self.workers.request(Job::Clip {
                video,
                folder: clips::folder(&self.folders[0]),
                piece: (trim.start, trim.end),
            });
        }
    }

    pub(super) fn clip_saved(&mut self, saved: Result<PathBuf>) {
        match saved {
            Ok(path) => {
                if self.clips {
                    self.refresh();
                }
                self.say("Clip guardado", Some(("Ver", Action::ShowClip(path))));
            }
            Err(_) => self.say("No se pudo guardar el clip", None),
        }
    }

    pub(super) fn say(&mut self, text: &str, button: Option<(&'static str, Action)>) {
        self.toast = Some(Toast {
            text: text.into(),
            button,
            until: Instant::now() + Duration::from_secs(6),
        });
        self.dirty = true;
    }

    /// Puts one end of the piece at `time`. Returns where it ended up.
    pub(super) fn move_end(&mut self, end: Drag, time: f64) -> f64 {
        let duration = self.player.duration();
        let Some(trim) = &mut self.trim else {
            return time;
        };
        if end == Drag::Start {
            trim.start = snap(&trim.starts, time.min(trim.end - SHORTEST));
            trim.start
        } else {
            trim.end = time.max(trim.start + SHORTEST).min(duration);
            trim.end
        }
    }

    /// Makes room again around a piece that was changed.
    pub(super) fn fit_trim(&mut self) {
        if let Some(trim) = &self.trim {
            self.window = around(trim.start, trim.end, self.player.duration());
        }
    }

    /// With the keyboard: one end goes where the video is.
    pub(super) fn trim_here(&mut self, end: Drag) {
        let now = self.player.time();
        // The other end moves along when it would be on the wrong side.
        if let Some(trim) = &mut self.trim {
            let duration = self.player.duration();
            if end == Drag::Start && now > trim.end - SHORTEST {
                trim.end = (now + 20.0).min(duration);
            } else if end == Drag::End && now < trim.start + SHORTEST {
                trim.start = snap(&trim.starts, now - 20.0);
            }
        }
        self.move_end(end, now);
        self.fit_trim();
    }

    /// Plays or pauses. At the end of a piece it starts over.
    pub(super) fn toggle(&mut self) {
        if let Some(trim) = &mut self.trim
            && !self.player.playing()
            && (self.player.time() - trim.end).abs() < 0.15
        {
            trim.seen = trim.start;
            self.player.seek(trim.start, true);
        }
        self.player.toggle();
    }

    /// Stops playback at the end of the piece.
    pub(super) fn watch_trim(&mut self) {
        let Some(trim) = &mut self.trim else { return };
        let now = self.player.time();
        // Anything longer is a jump, not playback.
        let crossed = trim.seen < trim.end && now >= trim.end && now - trim.seen < 1.0;
        trim.seen = now;
        if crossed && self.player.playing() && self.drag.is_none() {
            self.player.toggle();
            self.player.seek(trim.end, true);
        }
    }

    /// The end of the piece under the mouse.
    pub(super) fn end_at(&self, r: Rect) -> Option<Drag> {
        let trim = self.trim.as_ref()?;
        if !self.hot(r.grow(10.0)) {
            return None;
        }
        let distance = |time: f64| (self.place(time, r) - self.mouse.0).abs();
        let (start, end) = (distance(trim.start), distance(trim.end));
        let nearest = if start < end { Drag::Start } else { Drag::End };
        (start.min(end) < 10.0).then_some(nearest)
    }

    /// The frame around the piece, on top of the timeline.
    pub(super) fn draw_piece(&mut self, r: Rect) {
        let Some((start, end)) = self.trim.as_ref().map(|t| (t.start, t.end)) else {
            return;
        };
        let over = self.end_at(r);
        let (left, right) = (self.place(start, r), self.place(end, r));
        let piece = Rect::new(left, r.y, right - left, r.h);
        self.gfx.round(piece, 6.0, INK.alpha(0.08));
        self.gfx.outline(piece, 6.0, 1.5, INK.alpha(0.5));
        for (id, end, x) in [(90, Drag::Start, left), (91, Drag::End, right)] {
            let hot = self.drag == Some(end) || self.drag.is_none() && over == Some(end);
            let t = self.ease(id, hot as u32 as f32, 16.0);
            let width = 6.0 + 2.0 * t;
            let bar = Rect::new(x - width / 2.0, r.y - 2.0, width, r.h + 4.0);
            self.gfx.round(bar, width / 2.0, INK);
            let grip = Rect::new(x - 0.75, r.center().1 - 7.0, 1.5, 14.0);
            self.gfx.fill(grip, Color(0.07, 0.07, 0.09, 0.8));
        }
    }

    /// What replaces the buttons on the right while choosing a piece.
    pub(super) fn draw_trim_controls(&mut self, r: Rect, actions: &mut Vec<Action>) {
        let middle = r.center().1;
        let name = "Guardar";
        let width = self.gfx.text_width(name, Font::Body) + 36.0;
        let save = Rect::new(r.right() - width, middle - 18.0, width, 36.0);
        if self.pill(92, save, name, Font::Body, true) {
            actions.push(Action::SaveClip);
        }
        if self.icon_button(93, icon::CANCEL, (save.x - 28.0, middle), 38.0) {
            actions.push(Action::Trim);
        }
    }

    /// Whether there is a message, which has to go away on its own.
    pub fn talking(&self) -> bool {
        self.toast.is_some()
    }

    pub(super) fn on_toast(&self) -> bool {
        self.toast_area.is_some_and(|r| r.contains(self.mouse))
    }

    /// A message at the top of the video, with a way to the clip.
    pub(super) fn draw_toast(&mut self, video: Rect, actions: &mut Vec<Action>) {
        self.toast_area = None;
        if self
            .toast
            .as_ref()
            .is_some_and(|t| t.until < Instant::now())
        {
            self.toast = None;
        }
        let Some(toast) = &self.toast else { return };
        let (text, offered) = (toast.text.clone(), toast.button.clone());
        let text_width = self.gfx.text_width(&text, Font::Body) + 2.0;
        let see_width = match offered {
            Some((name, _)) => self.gfx.text_width(name, Font::Strong) + 28.0,
            None => 0.0,
        };
        let width = 36.0 + text_width + see_width;
        let area = Rect::new(video.center().0 - width / 2.0, video.y + 16.0, width, 42.0);
        self.gfx.shadow(area, 21.0, 0.6);
        self.gfx.round(area, 21.0, Color(0.08, 0.085, 0.11, 0.97));
        self.gfx.outline(area, 21.0, 1.0, INK.alpha(0.08));
        let at = Rect::new(area.x + 18.0, area.y, text_width, area.h);
        self.gfx.text(&text, at, Font::Body, Align::Left, INK);
        if let Some((name, action)) = offered {
            let button = Rect::new(at.right() + 8.0, area.y + 6.0, see_width, 30.0);
            let hot = button.contains(self.mouse) && !self.covered;
            let t = self.ease(94, hot as u32 as f32, 16.0);
            self.gfx.round(button, 15.0, INK.alpha(0.12 + 0.1 * t));
            self.gfx
                .text(name, button, Font::Strong, Align::Center, INK);
            if hot && self.pressed {
                actions.push(action);
            }
        }
        self.toast_area = Some(area);
    }

    // ---- The two lists ----

    /// Where the names of the lists go.
    pub(super) fn list_names(&self) -> [(&'static str, Rect); 2] {
        let mut x = 20.0;
        ["Partidas", "Clips"].map(|name| {
            let width = self.gfx.text_width(name, Font::Title) + 2.0;
            let r = Rect::new(x, 14.0, width, HEADER - 24.0);
            x = r.right() + 16.0;
            (name, r)
        })
    }

    pub(super) fn draw_list_names(&mut self, actions: &mut Vec<Action>) {
        for (i, (name, r)) in self.list_names().into_iter().enumerate() {
            let current = self.clips == (i == 1);
            let hot = self.hot(r);
            let lit = match (current, hot) {
                (true, _) => 1.0,
                (false, true) => 0.5,
                (false, false) => 0.0,
            };
            let t = self.ease(95 + i as u32, lit, 16.0);
            let color = INK.alpha(0.42 + 0.58 * t);
            self.gfx.text(name, r, Font::Title, Align::Left, color);
            if hot && self.pressed && !current {
                actions.push(Action::SwitchList);
            }
        }
    }

    /// Changes between games and clips, back to what was open there.
    pub(super) fn switch_list(&mut self) {
        let here = self.selected_path();
        let there = std::mem::replace(&mut self.other_list, here);
        self.clips = !self.clips;
        self.search.clear();
        self.searching = false;
        self.selected = None;
        self.trim = None;
        self.toast = None;
        self.refresh();
        (self.scroll, self.scroll_to) = (0.0, 0.0);
        let index = there.and_then(|p| self.items.iter().position(|r| r.path == p));
        if self.items.is_empty() {
            self.cover = None;
            self.levels.clear();
            self.player.close(&self.gfx);
        } else {
            let index = index.unwrap_or(0);
            self.open(index);
            self.reveal_row(index);
        }
    }

    pub(super) fn show_clip(&mut self, path: PathBuf) {
        self.toast = None;
        if !self.clips {
            self.other_list = Some(path);
            let game = self.selected_path();
            self.switch_list();
            self.other_list = game;
        } else if let Some(index) = self.items.iter().position(|r| r.path == path) {
            self.open(index);
            self.reveal_row(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_where_the_video_allows() {
        let starts = [0.0, 2.0, 4.0];
        for (time, expected) in [
            (-3.0, 0.0),
            (1.9, 0.0),
            (2.0, 2.0),
            (3.9995, 4.0),
            (9.0, 4.0),
        ] {
            assert_eq!(snap(&starts, time), expected, "{time}");
        }
        assert_eq!(snap(&[], 5.0), 0.0);
    }

    #[test]
    fn leaves_room_around_the_piece() {
        assert_eq!(around(100.0, 130.0, 1800.0), (80.0, 150.0));
        assert_eq!(around(100.0, 200.0, 1800.0), (50.0, 250.0));
        assert_eq!(around(5.0, 35.0, 40.0), (0.0, 40.0));
    }
}
