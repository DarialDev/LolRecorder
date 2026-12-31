//! The events of a game along its timeline.

use anyhow::Result;

use super::{Action, App, BLUE, GOLD, INK, RED, clock};
use crate::game::{Kind, Mark};
use crate::gfx::{Align, Color, Font, Gfx, Picture, Rect};

macro_rules! picture {
    ($name:literal) => {
        include_str!(concat!("../../icons/", $name, ".svg"))
    };
}

const PICTURES: [(Kind, &str); 12] = [
    (Kind::Kill, picture!("kill")),
    (Kind::Death, picture!("death")),
    (Kind::Assist, picture!("assist")),
    (Kind::Dragon, picture!("dragon")),
    (Kind::Baron, picture!("baron")),
    (Kind::Herald, picture!("herald")),
    (Kind::Grub, picture!("grub")),
    (Kind::Atakhan, picture!("atakhan")),
    (Kind::Turret, picture!("turret")),
    (Kind::Inhibitor, picture!("inhibitor")),
    (Kind::Ace, picture!("ace")),
    (Kind::Bookmark, picture!("bookmark")),
];

pub fn load(gfx: &Gfx) -> Result<Vec<Picture>> {
    PICTURES.iter().map(|p| gfx.load_picture(p.1)).collect()
}

fn color(mark: &Mark) -> Color {
    match mark.kind {
        Kind::Kill | Kind::Assist => BLUE,
        Kind::Death => RED,
        Kind::Bookmark => INK,
        _ if mark.ally => GOLD,
        _ => RED,
    }
}

fn size(mark: &Mark) -> f32 {
    match mark.kind {
        // Longer streaks stand out more.
        Kind::Kill => 17.0 + 2.0 * mark.streak.saturating_sub(1).min(4) as f32,
        Kind::Assist | Kind::Death | Kind::Turret => 16.0,
        _ => 18.0,
    }
}

/// Who keeps its picture when there is no room for all.
fn rank(mark: &Mark) -> u32 {
    match mark.kind {
        Kind::Bookmark => 20,
        Kind::Baron | Kind::Dragon | Kind::Herald | Kind::Atakhan => 14,
        // Deaths teach more than single kills, but not than double ones.
        Kind::Death => 12,
        Kind::Kill if mark.streak > 1 => 11 + mark.streak,
        Kind::Kill => 10,
        Kind::Ace | Kind::Inhibitor => 9,
        Kind::Turret | Kind::Grub => 5,
        Kind::Assist => 1,
    }
}

/// Marks of one kind that are too close to tell apart.
struct Group {
    /// Indices in order of time; never empty.
    members: Vec<usize>,
    x: f32,
    size: f32,
    rank: u32,
}

/// Farthest apart that two neighbours are joined, and that a group may span.
const JOIN: f32 = 26.0;
const SPAN: f32 = 64.0;

/// `at` holds the marks' positions.
fn group(marks: &[Mark], at: &[f32]) -> Vec<Group> {
    let mut order: Vec<usize> = (0..marks.len()).collect();
    order.sort_by(|a, b| at[*a].total_cmp(&at[*b]));
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in order {
        let joins = |g: &&mut Vec<usize>| {
            let (first, last) = (g[0], g[g.len() - 1]);
            marks[first].kind == marks[i].kind
                && marks[first].ally == marks[i].ally
                && at[i] - at[last] < JOIN
                && at[i] - at[first] < SPAN
        };
        match groups.iter_mut().rev().find(joins) {
            Some(group) => group.push(i),
            None => groups.push(vec![i]),
        }
    }
    let finish = |members: Vec<usize>| Group {
        x: members.iter().map(|i| at[*i]).sum::<f32>() / members.len() as f32,
        size: members.iter().map(|i| size(&marks[*i])).fold(0.0, f32::max),
        rank: members.iter().map(|i| rank(&marks[*i])).max().unwrap_or(0),
        members,
    };
    groups.into_iter().map(finish).collect()
}

/// Chooses which groups get a picture, most important first, so that none
/// overlap.
fn choose(groups: &[Group]) -> Vec<bool> {
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse((groups[*i].rank, groups[*i].members.len())));
    let mut shown = vec![false; groups.len()];
    // The count sticks out to the right of the picture.
    let right = |g: &Group| g.x + g.size / 2.0 + if g.members.len() > 1 { 7.0 } else { 0.0 };
    let left = |g: &Group| g.x - g.size / 2.0;
    for i in order {
        let (a, room) = (&groups[i], 4.0);
        shown[i] = (0..groups.len()).all(|j| {
            let b = &groups[j];
            !shown[j] || right(a) + room <= left(b) || right(b) + room <= left(a)
        });
    }
    shown
}

impl App {
    fn draw_picture(&self, mark: &Mark, at: (f32, f32), size: f32, color: Color) {
        let index = PICTURES.iter().position(|p| p.0 == mark.kind);
        if let Some(picture) = index.and_then(|i| self.pictures.get(i)) {
            self.gfx.picture(picture, at, size, color);
        }
    }

    /// Pictures in a row, and under them a dot for each group without room.
    pub(super) fn draw_marks(&mut self, r: Rect, actions: &mut Vec<Action>) {
        let duration = self.player.duration();
        let marks = self.marks();
        if duration <= 0.0 || marks.is_empty() {
            return;
        }
        let at: Vec<f32> = marks
            .iter()
            .map(|m| self.place(m.time.min(duration), r))
            .collect();
        let mut groups = group(marks, &at);
        // While cutting a clip only part of the video is on screen.
        groups.retain(|g| (r.x - 1.0..=r.right() + 1.0).contains(&g.x));
        let shown = choose(&groups);
        let (row, dots) = (r.y + 12.0, r.bottom() - 4.0);

        let open = if let Some((first, _)) = self.popover.filter(|_| self.on_popover()) {
            groups.iter().position(|g| g.members[0] == first)
        } else if self.hot(r.grow(3.0)) {
            // Between a picture and a dot, the pointer's height decides.
            let on_pictures = self.mouse.1 < dots - 4.0;
            let distance = |i: usize| (groups[i].x - self.mouse.0).abs();
            (0..groups.len())
                .filter(|i| distance(*i) < 12.0)
                .min_by(|a, b| {
                    let key = |i: usize| (shown[i] != on_pictures, distance(i));
                    let (a, b) = (key(*a), key(*b));
                    a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
                })
        } else {
            None
        };
        for (i, group) in groups.iter().enumerate() {
            let hot = open == Some(i);
            let mark = &marks[group.members[0]];
            let count = group.members.len();
            let color = color(mark).alpha(if hot { 1.0 } else { 0.9 });
            if shown[i] {
                let size = group.size + if hot { 3.0 } else { 0.0 };
                self.draw_picture(mark, (group.x, row), size, color);
                if count > 1 {
                    let center = (group.x + group.size / 2.0 + 1.0, row - 7.0);
                    self.gfx.circle(center, 7.0, Color(0.08, 0.085, 0.11, 0.95));
                    let badge = Rect::new(center.0 - 10.0, center.1 - 8.0, 20.0, 15.0);
                    let text = count.to_string();
                    self.gfx.text(&text, badge, Font::Badge, Align::Center, INK);
                }
            } else {
                let radius = if count > 1 { 2.8 } else { 2.0 };
                let radius = if hot { 3.6 } else { radius };
                self.gfx.circle((group.x, dots), radius, color);
            }
        }
        if let Some(group) = open.map(|i| &groups[i]) {
            self.next_popover = Some(self.draw_events(r, group, &at, actions));
        }
    }

    /// The events of one group as a list above it. Returns its first mark and
    /// the area taken.
    fn draw_events(
        &self,
        r: Rect,
        group: &Group,
        at: &[f32],
        actions: &mut Vec<Action>,
    ) -> (usize, Rect) {
        const ROW: f32 = 28.0;
        let fitting = ((r.y - 24.0) / ROW).max(1.0) as usize;
        let events: Vec<(usize, &Mark, String, String)> = group
            .members
            .iter()
            .take(fitting)
            .map(|i| {
                let mark = &self.marks()[*i];
                (*i, mark, clock(mark.time), mark.label())
            })
            .collect();
        let (mut time_width, mut label_width) = (0f32, 0f32);
        for (_, _, time, label) in &events {
            time_width = time_width.max(self.gfx.text_width(time, Font::Small));
            label_width = label_width.max(self.gfx.text_width(label, Font::Small));
        }
        let width = 36.0 + time_width + 10.0 + label_width + 16.0;
        let height = events.len() as f32 * ROW + 8.0;
        let x = (group.x - width / 2.0).clamp(r.x, (r.right() - width).max(r.x));
        // Reaches down to the marks, so the pointer can move onto it.
        let area = Rect::new(x, r.y - 3.0 - height, width, height);
        self.gfx.shadow(area, 10.0, 0.6);
        self.gfx.round(area, 10.0, Color(0.08, 0.085, 0.11, 0.97));
        self.gfx.outline(area, 10.0, 1.0, INK.alpha(0.08));

        let inside = area.contains(self.mouse);
        for (n, (i, mark, time, label)) in events.iter().enumerate() {
            let line = Rect::new(x + 4.0, area.y + 4.0 + n as f32 * ROW, width - 8.0, ROW);
            let hot = inside && line.contains(self.mouse);
            if hot {
                self.gfx.round(line, 7.0, INK.alpha(0.1));
            }
            // Where on the timeline: all of them, or just the one pointed at.
            let on_screen = (r.x - 1.0..=r.right() + 1.0).contains(&at[*i]);
            if on_screen && (hot || !inside) {
                let stem = Rect::new(at[*i] - 0.5, r.bottom() + 3.0, 1.0, 60.0);
                self.gfx.fill(stem, INK.alpha(0.8));
            }
            let middle = line.center().1;
            self.draw_picture(mark, (line.x + 15.0, middle), 15.0, color(mark));
            let text = Rect::new(line.x + 32.0, line.y, time_width + 2.0, ROW);
            self.gfx
                .text(time, text, Font::Small, Align::Left, INK.alpha(0.62));
            let text = Rect::new(text.right() + 8.0, line.y, width, ROW);
            self.gfx.text(label, text, Font::Small, Align::Left, INK);
            // Pressing the picture itself goes to the first of the group.
            if self.pressed && (hot || !inside && n == 0) {
                actions.push(Action::Seek(mark.lead_in(), true));
            }
        }
        (group.members[0], area)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(kind: Kind) -> Mark {
        Mark {
            time: 0.0,
            kind,
            ally: true,
            detail: String::new(),
            streak: 0,
        }
    }

    #[test]
    fn groups_close_marks_of_the_same_kind() {
        let kinds = [Kind::Kill, Kind::Death, Kind::Kill, Kind::Kill, Kind::Kill];
        let marks = kinds.map(mark);
        let groups = group(&marks, &[100.0, 105.0, 120.0, 140.0, 300.0]);
        let members: Vec<_> = groups.iter().map(|g| g.members.clone()).collect();
        assert_eq!(members, [vec![0, 2, 3], vec![1], vec![4]]);
        assert_eq!(groups[0].x, 120.0);
        // A steady stream does not end up as a single huge group.
        let marks = vec![mark(Kind::Assist); 20];
        let at: Vec<f32> = (0..20).map(|i| i as f32 * 20.0).collect();
        assert!(group(&marks, &at).iter().all(|g| g.members.len() <= 4));
    }

    #[test]
    fn important_marks_keep_their_picture() {
        let marks = [Kind::Assist, Kind::Kill, Kind::Death, Kind::Assist].map(mark);
        let shown = choose(&group(&marks, &[95.0, 100.0, 110.0, 300.0]));
        assert_eq!(shown, [false, false, true, true]);
    }
}
