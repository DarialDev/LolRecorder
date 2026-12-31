//! Offers new versions: a card in the sidebar and a part of the settings.

use std::time::{Duration, Instant};

use super::{Action, App, BLUE, Command, FOOTER, INK, SIDEBAR};
use crate::changelog;
use crate::gfx::{Align, Color, Font, Rect};
use crate::update::{CURRENT, Stage, open_page};

const CARD: f32 = 58.0;
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);

impl App {
    /// Asks on opening and then daily, if the user wants that.
    pub fn look_for_updates(&mut self) {
        let due = self.last_check.is_none_or(|t| t.elapsed() > EVERY);
        if due && self.config.updates {
            self.last_check = Some(Instant::now());
            self.updater.check();
        }
    }

    /// Returns whether to install right away: the user already asked for it.
    pub fn update_changed(&mut self) -> bool {
        self.dirty = true;
        matches!(self.updater.stage(), Stage::Ready(_)) && !self.recording()
    }

    /// Returns whether the installer is waiting for this program to close.
    pub fn install(&mut self) -> bool {
        self.dirty = true;
        !self.recording() && self.updater.install().is_ok()
    }

    pub(super) fn update(&mut self) {
        match self.updater.stage() {
            Stage::Ready(_) => self.commands.push(Command::Install),
            _ if self.updater.installed => self.updater.download(),
            _ => open_page(),
        }
    }

    pub(super) fn update_summary(&self) -> String {
        let new = self.updater.version();
        match self.updater.stage() {
            Stage::Unknown => format!("Versión {CURRENT}"),
            Stage::Checking => "Buscando...".into(),
            Stage::Latest => format!("Versión {CURRENT}, al día"),
            Stage::CheckFailed => {
                format!("Versión {CURRENT}. No se pudo buscar en GitHub.")
            }
            Stage::Available => format!("Versión {CURRENT}. Hay una nueva: {new}"),
            Stage::Downloading(done) => {
                format!("Descargando {new} ({:.0} %)", done * 100.0)
            }
            Stage::DownloadFailed => format!("Falló la descarga de {new}"),
            Stage::Ready(_) => format!("{new} lista para instalar"),
        }
    }

    /// What the user can do now: the button's name and its effect.
    pub(super) fn update_step(&self) -> Option<(&'static str, Action)> {
        match self.updater.stage() {
            Stage::Unknown | Stage::Latest | Stage::CheckFailed => {
                Some(("Buscar ahora", Action::CheckUpdates))
            }
            Stage::Available if self.updater.installed => Some(("Actualizar", Action::Update)),
            Stage::Available => Some(("Descargar", Action::Update)),
            Stage::DownloadFailed => Some(("Reintentar", Action::Update)),
            Stage::Ready(_) if !self.recording() => Some(("Instalar", Action::Update)),
            Stage::Checking | Stage::Downloading(_) | Stage::Ready(_) => None,
        }
    }

    /// The new version's changes or, without one, those of this version.
    pub(super) fn draw_notes(&self, x: f32, y: f32, w: f32) -> f32 {
        let (title, lines) = if self.has_update() {
            let title = format!("Novedades de la {}", self.updater.version());
            (title, self.updater.notes())
        } else {
            let lines = changelog::of(CURRENT).map_or(Vec::new(), |e| e.lines);
            (format!("Novedades de la {CURRENT}"), lines)
        };
        if lines.is_empty() {
            return y;
        }
        let r = Rect::new(x, y, w, 20.0);
        self.gfx.text(&title, r, Font::Strong, Align::Left, INK);
        self.draw_points(&lines, x, y + 30.0, w)
    }

    /// Returns where the list ends.
    fn draw_points(&self, lines: &[String], x: f32, mut y: f32, w: f32) -> f32 {
        for line in lines {
            self.gfx.circle((x + 4.0, y + 10.0), 2.0, INK.alpha(0.6));
            let ink = Some(INK.alpha(0.82));
            y += self
                .gfx
                .paragraph(line, (x + 16.0, y), w - 16.0, Font::Body, ink)
                + 8.0;
        }
        y
    }

    /// Looks up what changed since the user last opened the program.
    pub(super) fn find_news(&mut self, first_time: bool) {
        let seen = match &self.config.seen {
            Some(version) => version.as_str(),
            // The first version did not keep track.
            None if !first_time => "0.1.0",
            None => CURRENT,
        };
        self.news = changelog::since(seen);
        if self.news.is_empty() {
            self.dismiss_news();
        }
    }

    pub(super) fn dismiss_news(&mut self) {
        self.news.clear();
        if self.config.seen.as_deref() != Some(CURRENT) {
            self.config.seen = Some(CURRENT.to_owned());
            _ = self.config.save();
        }
    }

    /// The changes, over everything else, after an update.
    pub(super) fn draw_news(&mut self, window: Rect, actions: &mut Vec<Action>) {
        self.gfx.fill(window, Color::BLACK.alpha(0.55));
        let w = 500.0;
        let inner = w - 64.0;
        // As many versions as fit; the rest is on GitHub.
        let room = window.h - 60.0 - 150.0;
        let measure = |line: &String| {
            let at = (0.0, 0.0);
            self.gfx.paragraph(line, at, inner - 16.0, Font::Body, None) + 8.0
        };
        let (mut entries, mut height) = (Vec::new(), 0.0);
        for entry in &self.news {
            let h = 44.0 + entry.lines.iter().map(measure).sum::<f32>();
            if !entries.is_empty() && height + h > room {
                break;
            }
            height += h;
            entries.push(entry.clone());
        }
        let h = height + 150.0;
        let (cx, cy) = window.center();
        let panel = Rect::new(cx - w / 2.0, cy - h / 2.0, w, h);
        self.gfx.shadow(panel, 16.0, 1.0);
        self.gfx.round(panel, 16.0, Color(0.085, 0.09, 0.12, 1.0));
        self.gfx.outline(panel, 16.0, 1.0, INK.alpha(0.08));
        let x = panel.x + 32.0;
        let title = Rect::new(x, panel.y + 24.0, inner, 36.0);
        self.gfx
            .text("Novedades", title, Font::Title, Align::Left, INK);
        let mut y = panel.y + 74.0;
        for entry in &entries {
            let r = Rect::new(x, y, inner, 20.0);
            let version = format!("Versión {}", entry.version);
            self.gfx
                .text(&version, r, Font::Small, Align::Left, INK.alpha(0.55));
            y = self.draw_points(&entry.lines, x, y + 30.0, inner) + 14.0;
        }
        let r = Rect::new(
            panel.right() - 32.0 - 100.0,
            panel.bottom() - 58.0,
            100.0,
            34.0,
        );
        if self.pill(81, r, "Listo", Font::Body, true) {
            actions.push(Action::DismissNews);
        }
    }

    fn has_update(&self) -> bool {
        !self.updater.version().is_empty()
    }

    /// Height of what is below the list of games.
    pub(super) fn footer(&self) -> f32 {
        FOOTER + if self.has_update() { CARD + 10.0 } else { 0.0 }
    }

    pub(super) fn draw_update(&mut self, h: f32, actions: &mut Vec<Action>) {
        if !self.has_update() {
            return;
        }
        let card = Rect::new(12.0, h - FOOTER - CARD - 8.0, SIDEBAR - 24.0, CARD);
        self.gfx.round(card, 12.0, BLUE.alpha(0.13));
        let stage = self.updater.stage();
        let detail = match stage {
            Stage::Downloading(done) => format!("Descargando {:.0} %", done * 100.0),
            Stage::DownloadFailed => "Falló la descarga".into(),
            Stage::Ready(_) if self.recording() => "Se instala después de la partida".into(),
            Stage::Ready(_) => "Lista para instalar".into(),
            _ => "Disponible".into(),
        };
        let line = |y: f32| Rect::new(card.x + 14.0, card.y + y, card.w - 28.0, 20.0);
        let title = format!("Versión {}", self.updater.version());
        self.gfx
            .text(&title, line(9.0), Font::Strong, Align::Left, INK);
        self.gfx.text(
            &detail,
            line(29.0),
            Font::Small,
            Align::Left,
            INK.alpha(0.7),
        );
        if let Stage::Downloading(done) = stage {
            let done = self.ease(82, done, 8.0);
            let track = Rect::new(card.x + 14.0, card.bottom() - 6.0, card.w - 28.0, 3.0);
            self.gfx.round(track, 1.5, INK.alpha(0.15));
            let filled = Rect {
                w: track.w * done,
                ..track
            };
            self.gfx.round(filled, 1.5, BLUE);
        }
        if let Some((name, action)) = self.update_step() {
            let width = self.gfx.text_width(name, Font::Small) + 26.0;
            let r = Rect::new(card.right() - width - 12.0, card.y + 14.0, width, 30.0);
            if self.pill(80, r, name, Font::Small, true) {
                actions.push(action);
            }
        }
    }

    pub(super) fn button(&mut self, id: u32, r: Rect, name: &str) -> bool {
        self.pill(id, r, name, Font::Body, false)
    }

    pub(super) fn pill(&mut self, id: u32, r: Rect, name: &str, font: Font, bright: bool) -> bool {
        let hot = self.hot(r);
        let t = self.ease(id, hot as u32 as f32, 16.0);
        let (back, front) = if bright {
            (INK.alpha(0.88 + 0.12 * t), Color(0.07, 0.07, 0.09, 1.0))
        } else {
            (INK.alpha(0.12 + 0.1 * t), INK)
        };
        self.gfx.round(r, r.h / 2.0, back);
        self.gfx.text(name, r, font, Align::Center, front);
        hot && self.pressed
    }
}
