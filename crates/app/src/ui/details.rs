//! The details of a game next to its video: how it went, what was bought and
//! the scoreboard.

use std::time::{Duration, Instant};

use super::list::role;
use super::{Action, App, DT, INK, clock};
use crate::game::{Details, Player};
use crate::gfx::{Align, Color, Font, Rect};

const WIDTH: f32 = 340.0;
/// Before asking again for a picture that did not arrive.
const ICON_RETRY: Duration = Duration::from_secs(5 * 60);
/// Below this the video would be too small next to them.
const ROOM: f32 = 880.0;
/// Colours of each side in charts, told apart also by colour-blind people.
const OURS: Color = Color(0.24, 0.61, 0.91, 1.0);
const THEIRS: Color = Color(0.94, 0.32, 0.35, 1.0);
/// Things bought within this many seconds were bought on the same trip.
const TRIP: f64 = 25.0;

fn thousands(n: f64) -> String {
    match n.abs() {
        a if a >= 10_000.0 => format!("{:.1} k", n / 1000.0).replace('.', ","),
        _ => format!("{n:.0}"),
    }
}

/// Which moment is closest to `time`.
fn closest(points: &[[f64; 3]], time: f64) -> Option<&[f64; 3]> {
    let distance = |p: &[f64; 3]| (p[0] - time).abs();
    points
        .iter()
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

/// Indices of what was bought on each trip to the shop.
fn trips(times: &[f64]) -> Vec<std::ops::Range<usize>> {
    let mut trips: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, time) in times.iter().enumerate() {
        match trips.last_mut() {
            Some(last) if time - times[last.end - 1] < TRIP => last.end = i + 1,
            _ => trips.push(i..i + 1),
        }
    }
    trips
}

impl App {
    fn game_details(&self) -> Option<&Details> {
        let game = self.items[self.selected?].game.as_ref()?;
        Some(&game.details).filter(|d| !d.players.is_empty())
    }

    pub(super) fn has_details(&self) -> bool {
        self.game_details().is_some()
    }

    /// A picture from Riot, or its place while it loads.
    fn draw_icon(&mut self, name: &str, r: Rect, radius: f32) {
        self.gfx.round(r, radius, INK.alpha(0.08));
        match self.icons.get(name) {
            Some((Some(picture), _)) => self.gfx.image(picture, r, radius, 1.0),
            Some((None, asked)) if asked.elapsed() < ICON_RETRY => {}
            _ => {
                self.icons.insert(name.to_owned(), (None, Instant::now()));
                self.workers.request_icon(name);
            }
        }
    }

    /// Draws the details if they are open. Returns the part of `area` left
    /// for the video, if any.
    pub(super) fn draw_panel(&mut self, area: Rect, actions: &mut Vec<Action>) -> Option<Rect> {
        let details = self.game_details().filter(|_| self.config.panel).cloned();
        let Some(details) = details else {
            return Some(area);
        };
        let beside = area.w >= ROOM;
        let width = if beside { WIDTH } else { area.w - 36.0 };
        let top = 60.0;
        let panel = Rect::new(area.right() - width - 18.0, top, width, area.h - top - 18.0);
        self.gfx.round(panel, 14.0, Color::BLACK.alpha(0.24));
        self.panel_area = Some(panel);

        let content = self.anims.get(&CONTENT).copied().unwrap_or(0.0);
        let limit = (content - panel.h).max(0.0);
        self.panel_scroll_to = self.panel_scroll_to.clamp(0.0, limit);
        let left = self.panel_scroll_to - self.panel_scroll;
        self.panel_scroll += left * (1.0 - (-18.0 * self.anims[&DT]).exp());
        if left.abs() > 0.3 {
            self.animating = true;
        } else {
            self.panel_scroll = self.panel_scroll_to;
        }
        self.gfx.push_clip(panel);
        self.clip = Some(panel);
        let x = panel.x + 16.0;
        let w = panel.w - 32.0;
        let start = panel.y + 16.0 - self.panel_scroll;
        let mut y = self.draw_me(&details, x, start, w);
        y = self.draw_curves(&details, x, y, w, actions);
        y = self.draw_purchases(&details, x, y, w, actions);
        y = self.draw_scoreboard(&details, x, y, w);
        self.anims.insert(CONTENT, y - start + 24.0);
        self.clip = None;
        self.gfx.pop_clip();
        if limit > 0.0 {
            let bar = Rect::new(
                panel.right() - 6.0,
                panel.y + self.panel_scroll / content * panel.h,
                3.0,
                (panel.h / content * panel.h).max(30.0),
            );
            self.gfx.round(bar, 1.5, INK.alpha(0.2));
        }
        beside.then_some(Rect {
            w: area.w - width - 10.0,
            ..area
        })
    }

    fn part(&self, name: &str, x: f32, y: f32, w: f32) -> f32 {
        let r = Rect::new(x, y, w, 20.0);
        self.gfx.text(name, r, Font::Strong, Align::Left, INK);
        y + 28.0
    }

    /// The player's own numbers.
    fn draw_me(&mut self, details: &Details, x: f32, mut y: f32, w: f32) -> f32 {
        let minutes = (details.seconds / 60.0).max(1.0);
        let line = |y: f32| Rect::new(x, y, w, 20.0);
        let length = clock(details.seconds);
        let header = match details.queue.as_str() {
            "" => length,
            queue => format!("{queue}, {length}"),
        };
        self.gfx
            .text(&header, line(y), Font::Small, Align::Left, INK.alpha(0.6));
        y += 28.0;
        let Some(me) = details.me.and_then(|i| details.players.get(i)) else {
            return y;
        };
        let face = Rect::new(x, y, 48.0, 48.0);
        self.draw_icon(&format!("champion/{}", me.picture), face, 10.0);
        let name = Rect::new(face.right() + 12.0, y + 3.0, w - 130.0, 22.0);
        self.gfx
            .text(&me.champion, name, Font::Strong, Align::Left, INK);
        let rival = details
            .players
            .iter()
            .find(|p| !p.ally && !me.role.is_empty() && p.role == me.role);
        let against = match (role(&me.role), rival) {
            ("", _) => String::new(),
            (role, None) => role.to_owned(),
            (role, Some(rival)) => format!("{role} contra {}", rival.champion),
        };
        let below = Rect {
            y: name.y + 22.0,
            ..name
        };
        self.gfx
            .text(&against, below, Font::Small, Align::Left, INK.alpha(0.6));
        for (i, spell) in me.spells.iter().filter(|s| !s.is_empty()).enumerate() {
            let r = Rect::new(x + w - 26.0 - 30.0 * i as f32, y + 11.0, 26.0, 26.0);
            self.draw_icon(&format!("spell/{spell}"), r, 6.0);
        }
        y += 62.0;

        let ours = details.players.iter().filter(|p| p.ally);
        let team: u32 = ours.map(|p| p.score.0).sum();
        let mine = me.score.0 + me.score.2;
        let mut tiles = vec![
            (
                format!("{}", me.cs),
                format!("CS, {:.1}/min", me.cs as f64 / minutes).replace('.', ","),
            ),
            (format!("{}", me.vision), "Visión".into()),
        ];
        if team > 0 {
            let part = 100.0 * mine as f64 / team as f64;
            tiles.push((format!("{part:.0} %"), "Participación".into()));
        }
        if details.complete {
            tiles.push((thousands(me.gold as f64), "Oro".into()));
            tiles.push((thousands(me.damage as f64), "Daño".into()));
        }
        tiles.push((format!("{}", me.level), "Nivel".into()));
        let cell = w / 3.0;
        for (i, (value, label)) in tiles.iter().enumerate() {
            let at = (x + cell * (i % 3) as f32, y + 46.0 * (i / 3) as f32);
            let r = Rect::new(at.0, at.1, cell - 6.0, 20.0);
            self.gfx.text(value, r, Font::Strong, Align::Left, INK);
            let r = Rect {
                y: at.1 + 19.0,
                ..r
            };
            self.gfx
                .text(label, r, Font::Small, Align::Left, INK.alpha(0.55));
        }
        y += 46.0 * tiles.len().div_ceil(3) as f32;
        if !me.keystone.is_empty() {
            let text = format!("Runa principal: {}", me.keystone);
            self.gfx
                .text(&text, line(y), Font::Small, Align::Left, INK.alpha(0.7));
            y += 24.0;
        }
        y + 14.0
    }

    fn draw_curves(
        &mut self,
        details: &Details,
        x: f32,
        mut y: f32,
        w: f32,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let all = [
            ("CS", &details.cs),
            ("Oro", &details.gold),
            ("Experiencia", &details.xp),
        ];
        let curves: Vec<_> = all.into_iter().filter(|c| c.1.len() > 2).collect();
        if curves.is_empty() {
            return y;
        }
        let current = self.curve.min(curves.len() - 1);
        let (name, points) = curves[current];
        if curves.len() > 1 {
            let names: Vec<&str> = curves.iter().map(|c| c.0).collect();
            let r = Rect::new(x, y, w, 32.0);
            if let Some(i) = self.segments(140, r, &names, current) {
                actions.push(Action::Curve(i));
            }
            y += 42.0;
        } else {
            y = self.part(name, x, y, w);
        }
        let me = details.me.and_then(|i| details.players.get(i));
        let rival = me.and_then(|me| {
            let same = |p: &&Player| !p.ally && !me.role.is_empty() && p.role == me.role;
            details.players.iter().find(same)
        });
        // Teams are compared by their difference, and players side by side.
        let difference = name != "CS";
        let note = match (difference, rival) {
            (true, _) => format!("Ventaja de {} de tu equipo", name.to_lowercase()),
            _ => String::new(),
        };
        if difference {
            let r = Rect::new(x, y, w, 18.0);
            self.gfx
                .text(&note, r, Font::Small, Align::Left, INK.alpha(0.6));
        } else {
            let mut at = x;
            let names = [
                Some(("Tú", OURS)),
                rival.map(|r| (r.champion.as_str(), THEIRS)),
            ];
            for (name, color) in names.into_iter().flatten() {
                self.gfx
                    .round(Rect::new(at, y + 8.0, 12.0, 2.0), 1.0, color);
                let width = self.gfx.text_width(name, Font::Small) + 2.0;
                let r = Rect::new(at + 18.0, y, width, 18.0);
                self.gfx
                    .text(name, r, Font::Small, Align::Left, INK.alpha(0.7));
                at = r.right() + 16.0;
            }
        }
        y += 24.0;

        let plot = Rect::new(x, y, w, 110.0);
        let (first, last) = (points[0][0], points[points.len() - 1][0]);
        let place = |time: f64| plot.x + ((time - first) / (last - first).max(1.0)) as f32 * plot.w;
        let value = |p: &[f64; 3]| match difference {
            true => p[1] - p[2],
            false => p[1],
        };
        let theirs = |p: &[f64; 3]| if rival.is_some() { p[2] } else { 0.0 };
        let mut high = points.iter().map(value).fold(0.0, f64::max);
        let mut low = points.iter().map(value).fold(0.0, f64::min);
        if !difference {
            high = points.iter().map(theirs).fold(high, f64::max);
            low = 0.0;
        }
        let span = (high - low).max(1.0);
        let height = |v: f64| plot.bottom() - ((v - low) / span) as f32 * plot.h;
        let zero = height(0.0);
        self.gfx
            .fill(Rect::new(plot.x, zero, plot.w, 1.0), INK.alpha(0.22));
        let line = |value: &dyn Fn(&[f64; 3]) -> f64| -> Vec<(f32, f32)> {
            points
                .iter()
                .map(|p| (place(p[0]), height(value(p))))
                .collect()
        };
        let main = line(&value);
        if difference {
            let mut under = main.clone();
            under.push((place(last), zero));
            under.push((place(first), zero));
            let above = Rect::new(plot.x, plot.y - 4.0, plot.w, zero - plot.y + 4.0);
            let below = Rect::new(plot.x, zero, plot.w, plot.bottom() + 4.0 - zero);
            for (half, color) in [(above, OURS), (below, THEIRS)] {
                if half.h > 0.5 {
                    self.gfx.push_clip(half);
                    self.gfx.path(&under, true, 0.0, color.alpha(0.18));
                    self.gfx.path(&main, false, 2.0, color);
                    self.gfx.pop_clip();
                }
            }
        } else {
            if rival.is_some() {
                self.gfx.path(&line(&theirs), false, 2.0, THEIRS);
            }
            self.gfx.path(&main, false, 2.0, OURS);
        }
        let signed = |v: f64| match difference && v > 0.0 {
            true => format!("+{}", thousands(v)),
            false => thousands(v),
        };
        for (v, y) in [(high, plot.y - 9.0), (low, plot.bottom() - 9.0)] {
            if v != 0.0 {
                let r = Rect::new(plot.x + 2.0, y, 80.0, 18.0);
                self.gfx
                    .text(&signed(v), r, Font::Small, Align::Left, INK.alpha(0.5));
            }
        }
        let now = self.player.time();
        if (first..=last).contains(&now) {
            let head = Rect::new(place(now) - 0.5, plot.y, 1.0, plot.h);
            self.gfx.fill(head, INK.alpha(0.55));
        }

        if self.hot(plot.grow(4.0)) {
            let part = ((self.mouse.0 - plot.x) / plot.w).clamp(0.0, 1.0) as f64;
            if let Some(p) = closest(points, first + part * (last - first)) {
                let at = place(p[0]);
                self.gfx
                    .fill(Rect::new(at - 0.5, plot.y, 1.0, plot.h), INK.alpha(0.35));
                let mut dots = vec![(value(p), OURS)];
                if difference && value(p) < 0.0 {
                    dots[0].1 = THEIRS;
                } else if !difference && rival.is_some() {
                    dots.push((theirs(p), THEIRS));
                }
                for (v, color) in &dots {
                    self.gfx.circle((at, height(*v)), 6.0, SURFACE);
                    self.gfx.circle((at, height(*v)), 4.0, *color);
                }
                let time = clock(p[0] - details.offset);
                let text = match (difference, rival) {
                    (true, _) => format!("{time}  {}", signed(value(p))),
                    (_, Some(r)) => {
                        format!("{time}  Tú {}, {} {}", p[1], r.champion, p[2])
                    }
                    _ => format!("{time}  {}", p[1]),
                };
                self.draw_tip(&text, (at, plot.y - 4.0), plot);
                if self.pressed {
                    actions.push(Action::Seek(p[0], true));
                }
            }
        }
        plot.bottom() + 28.0
    }

    /// A short text above a point, kept within `area` sideways.
    fn draw_tip(&self, text: &str, (x, y): (f32, f32), area: Rect) {
        let width = self.gfx.text_width(text, Font::Small) + 18.0;
        let x = (x - width / 2.0).clamp(area.x, (area.right() - width).max(area.x));
        let tip = Rect::new(x, y - 25.0, width, 24.0);
        self.gfx.round(tip, 7.0, SURFACE);
        self.gfx.text(text, tip, Font::Small, Align::Center, INK);
    }

    /// What was bought and when. Pressing goes to that moment.
    fn draw_purchases(
        &mut self,
        details: &Details,
        x: f32,
        mut y: f32,
        w: f32,
        actions: &mut Vec<Action>,
    ) -> f32 {
        if details.purchases.is_empty() {
            return y;
        }
        y = self.part("Compras", x, y, w);
        const SIDE: f32 = 28.0;
        const GAP: f32 = 4.0;
        let times: Vec<f64> = details.purchases.iter().map(|p| p.time).collect();
        let (mut at, mut tip) = (x, None);
        for trip in trips(&times) {
            let bought = &details.purchases[trip];
            let fitting = ((w + GAP) / (SIDE + GAP)) as usize;
            let bought = &bought[..bought.len().min(fitting)];
            let width = bought.len() as f32 * (SIDE + GAP) - GAP;
            // Room for its time.
            let block = width.max(34.0);
            if at + block > x + w + 0.5 {
                (at, y) = (x, y + SIDE + 28.0);
            }
            for (i, purchase) in bought.iter().enumerate() {
                let r = Rect::new(at + i as f32 * (SIDE + GAP), y, SIDE, SIDE);
                self.draw_icon(&format!("item/{}", purchase.item), r, 6.0);
                if self.hot(r) {
                    self.gfx.outline(r, 6.0, 1.5, INK);
                    tip = Some((purchase.name.clone(), (r.center().0, r.y)));
                    if self.pressed {
                        actions.push(Action::Seek((purchase.time - 3.0).max(0.0), true));
                    }
                }
            }
            let time = clock(bought[0].time - details.offset);
            let r = Rect::new(at, y + SIDE + 2.0, block + 10.0, 18.0);
            self.gfx
                .text(&time, r, Font::Small, Align::Left, INK.alpha(0.55));
            at += block + 14.0;
        }
        if let Some((name, point)) = tip {
            self.draw_tip(&name, point, Rect::new(x, y, w, SIDE));
        }
        y + SIDE + 42.0
    }

    fn draw_scoreboard(&mut self, details: &Details, x: f32, mut y: f32, w: f32) -> f32 {
        const ROW: f32 = 46.0;
        for (ally, name) in [(true, "Tu equipo"), (false, "Equipo rival")] {
            let team = details.players.iter().enumerate();
            let team: Vec<_> = team.filter(|(_, p)| p.ally == ally).collect();
            if team.is_empty() {
                continue;
            }
            let kills: u32 = team.iter().map(|(_, p)| p.score.0).sum();
            y = self.part(&format!("{name}, {kills}"), x, y, w);
            for (index, player) in team {
                let row = Rect::new(x - 8.0, y, w + 16.0, ROW - 2.0);
                if details.me == Some(index) {
                    self.gfx.round(row, 8.0, INK.alpha(0.08));
                }
                let face = Rect::new(x, y + 6.0, 32.0, 32.0);
                self.draw_icon(&format!("champion/{}", player.picture), face, 7.0);
                let (k, d, a) = player.score;
                let score = format!("{k}/{d}/{a}");
                let width = self.gfx.text_width(&score, Font::Small) + 2.0;
                let right = x + w;
                let r = Rect::new(right - width, y + 3.0, width, 18.0);
                self.gfx.text(&score, r, Font::Small, Align::Left, INK);
                let name = match player.name.as_str() {
                    "" => &player.champion,
                    name => name,
                };
                let left = face.right() + 10.0;
                let at = Rect::new(left, y + 3.0, right - width - left - 8.0, 18.0);
                self.gfx
                    .text(name, at, Font::Small, Align::Left, INK.alpha(0.85));
                for (i, item) in player.items.iter().take(7).enumerate() {
                    let r = Rect::new(left + i as f32 * 19.0, y + 23.0, 17.0, 17.0);
                    self.draw_icon(&format!("item/{item}"), r, 4.0);
                }
                let mut more = format!("{} CS", player.cs);
                if details.complete {
                    more += &format!(", {} daño", thousands(player.damage as f64));
                }
                let width = self.gfx.text_width(&more, Font::Small) + 2.0;
                let r = Rect::new(right - width, y + 22.0, width, 18.0);
                self.gfx
                    .text(&more, r, Font::Small, Align::Left, INK.alpha(0.55));
                y += ROW;
            }
            y += 14.0;
        }
        y
    }
}

const SURFACE: Color = Color(0.07, 0.07, 0.09, 0.97);
/// Height of everything in the panel, for scrolling.
const CONTENT: u32 = 6;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_what_was_bought_together() {
        assert_eq!(trips(&[10.0, 12.0, 30.0, 200.0]), [0..3, 3..4]);
        assert!(trips(&[]).is_empty());
    }

    #[test]
    fn finds_the_closest_moment() {
        let points = [[0.0, 1.0, 1.0], [60.0, 2.0, 2.0]];
        assert_eq!(closest(&points, 31.0).unwrap()[1], 2.0);
        assert_eq!(closest(&points, -5.0).unwrap()[1], 1.0);
        assert_eq!(thousands(12_345.0), "12,3 k");
        assert_eq!(thousands(-950.0), "-950");
    }
}
