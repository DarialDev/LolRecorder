//! Searching the list of videos, and typing in general.

use super::{Action, App, HEADER, INK, SIDEBAR, icon};
use crate::files;
use crate::game::Game;
use crate::gfx::{Align, Color, Font, Rect};
use crate::library::{Moment, Recording};

/// Longest text worth typing.
const LONGEST: usize = 60;

/// The name of a role in Riot's data, for people.
pub fn role(role: &str) -> &'static str {
    match role {
        "TOP" => "Superior",
        "JUNGLE" => "Jungla",
        "MIDDLE" => "Medio",
        "BOTTOM" => "Inferior",
        "UTILITY" => "Soporte",
        _ => "",
    }
}

/// Lowercase and without accents, to compare.
fn plain(text: &str) -> String {
    let letters = text.chars().flat_map(char::to_lowercase);
    letters
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            c => c,
        })
        .collect()
}

/// Everything a video can be found by.
fn words(item: &Recording, today: &Moment) -> String {
    let mut words = vec![item.name.clone()];
    if let Some(start) = item.start {
        words.push(start.day_label(today));
    }
    if let Some(game) = &item.game {
        let about = |g: &Game| {
            let rival = g.opponent().map_or("", |p| &p.champion);
            let role = role(g.me().map_or("", |p| &p.role));
            let result = match g.won {
                Some(true) => "victoria",
                Some(false) => "derrota",
                None => "",
            };
            let star = if g.favorite { "favorita" } else { "" };
            [
                &g.title,
                &g.champion,
                rival,
                role,
                &g.details.queue,
                result,
                star,
            ]
            .join(" ")
        };
        words.push(about(game));
    }
    plain(&words.join(" "))
}

impl App {
    /// Finds the videos that have every word being searched.
    pub(super) fn filter(&mut self) {
        let wanted = plain(&self.search);
        let wanted: Vec<&str> = wanted.split_whitespace().collect();
        let today = Moment::now();
        let fits = |item: &Recording| {
            wanted.is_empty() || {
                let words = words(item, &today);
                wanted.iter().all(|w| words.contains(w))
            }
        };
        self.found = self.items.iter().map(fits).collect();
        self.dirty = true;
    }

    /// Whether letters are text and not shortcuts.
    pub fn typing(&self) -> bool {
        self.dialog_text().is_some() || self.searching && self.dialog.is_none()
    }

    pub fn typed(&mut self, letter: char) {
        if !self.typing() {
            return;
        }
        let hwnd = self.gfx.hwnd;
        let searching = self.dialog.is_none();
        let text = match searching {
            true => &mut self.search,
            false => match self.dialog_text_mut() {
                Some(text) => text,
                None => return,
            },
        };
        match letter {
            '\u{8}' => _ = text.pop(),
            // Control and backspace: a whole word.
            '\u{7f}' => {
                let kept = text.trim_end().rfind(' ').map_or(0, |i| i + 1);
                text.truncate(kept);
            }
            // Control and V.
            '\u{16}' => {
                let copied = files::copied_text(hwnd).unwrap_or_default();
                text.extend(copied.chars().filter(|c| !c.is_control()));
            }
            c if !c.is_control() => text.push(c),
            _ => return,
        }
        if let Some((end, _)) = text.char_indices().nth(LONGEST) {
            text.truncate(end);
        }
        if searching {
            self.filter();
            self.scroll_to = 0.0;
        }
        self.dirty = true;
    }

    /// Text being typed: its end is always in view, with the caret.
    pub(super) fn draw_typed(&self, text: &str, r: Rect, caret: bool) {
        let width = self.gfx.text_width(text, Font::Body);
        let from = (r.w - 4.0 - width).min(0.0);
        self.gfx.push_clip(r);
        let at = Rect::new(r.x + from, r.y, width + 4.0, r.h);
        self.gfx.text(text, at, Font::Body, Align::Left, INK);
        if caret {
            let x = r.x + from + width + 1.0;
            let line = Rect::new(x, r.center().1 - 8.0, 1.5, 16.0);
            self.gfx.fill(line, INK);
        }
        self.gfx.pop_clip();
    }

    pub(super) fn draw_search(&mut self, actions: &mut Vec<Action>) {
        let r = Rect::new(14.0, HEADER - 4.0, SIDEBAR - 28.0, 32.0);
        let hot = self.hot(r);
        let lit = hot || self.searching;
        let t = self.ease(130, lit as u32 as f32, 16.0);
        self.gfx.round(r, 9.0, INK.alpha(0.06 + 0.05 * t));
        let glyph = Rect::new(r.x + 4.0, r.y, 28.0, r.h);
        self.gfx.text(
            icon::SEARCH,
            glyph,
            Font::IconSmall,
            Align::Center,
            INK.alpha(0.6),
        );
        let text = Rect::new(r.x + 34.0, r.y, r.w - 66.0, r.h);
        if self.search.is_empty() && !self.searching {
            let hint = "Campeón, rol, resultado…";
            self.gfx
                .text(hint, text, Font::Body, Align::Left, INK.alpha(0.45));
        } else {
            self.draw_typed(&self.search, text, self.searching);
        }
        let clear = (r.right() - 16.0, r.center().1);
        let has_text = !self.search.is_empty();
        if has_text && self.small_button(131, icon::CANCEL, clear) {
            actions.push(Action::ClearSearch);
        } else if self.pressed && !self.covered && hot != self.searching {
            actions.push(Action::Searching(hot));
        }
    }

    pub(super) fn small_button(&mut self, id: u32, glyph: &str, center: (f32, f32)) -> bool {
        let r = Rect::new(center.0 - 12.0, center.1 - 12.0, 24.0, 24.0);
        let hot = self.hot(r);
        let t = self.ease(id, hot as u32 as f32, 16.0);
        self.gfx.round(r, 12.0, INK.alpha(0.12 * t));
        let color: Color = INK.alpha(0.6 + 0.4 * t);
        self.gfx
            .text(glyph, r, Font::IconSmall, Align::Center, color);
        hot && self.pressed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_without_accents() {
        assert_eq!(plain("Ñandú MIÉRCOLES Dúo"), "ñandu miercoles duo");
        assert_eq!(role("MIDDLE"), "Medio");
    }
}
