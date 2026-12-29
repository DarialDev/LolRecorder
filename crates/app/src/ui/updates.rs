//! Offers new versions: a card in the sidebar and a part of the settings.

use std::time::{Duration, Instant};

use super::{Action, App, BLUE, Command, FOOTER, INK, SIDEBAR};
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

    fn pill(&mut self, id: u32, r: Rect, name: &str, font: Font, bright: bool) -> bool {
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
