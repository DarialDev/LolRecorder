//! What can be done with a video: its menu, the questions that follow and
//! making copies to share.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use anyhow::Result;
use lolrec_engine::Export;

use super::{Action, App, CAPTION, Command, INK, icon};
use crate::game::Game;
use crate::gfx::{Align, Color, Font, Rect};
use crate::library::Job;
use crate::{clips, files};

/// What Discord accepts without paying, in bytes.
const DISCORD: u64 = 20_000_000;
/// Longer clips would look awful at that size, in seconds.
const LONGEST: f64 = 390.0;
const ROW: f32 = 36.0;

pub struct Menu {
    at: (f32, f32),
    entries: Vec<(&'static str, &'static str, Action)>,
}

#[derive(Clone, Debug)]
pub enum Dialog {
    Delete(PathBuf),
    Rename(PathBuf, String),
}

impl App {
    fn game_of(&self, path: &Path) -> Option<&Game> {
        let item = self.items.iter().find(|r| r.path == path)?;
        item.game.as_ref()
    }

    /// The buttons at the top right of a video. Returns where they start.
    pub(super) fn draw_strip(&mut self, area: Rect, path: &Path, actions: &mut Vec<Action>) -> f32 {
        let mut x = area.right() - CAPTION - 28.0;
        let mut button = |app: &mut Self, id, glyph| {
            let r = Rect::new(x - 18.0, 14.0, 36.0, 36.0);
            app.strip.push(r);
            x -= 40.0;
            app.icon_button(id, glyph, r.center(), 36.0).then_some(r)
        };
        if let Some(r) = button(self, 100, icon::MORE) {
            let at = (r.x, r.bottom() + 6.0);
            actions.push(Action::Menu(path.to_owned(), at));
        }
        if self.has_details() && button(self, 101, icon::DETAILS).is_some() {
            actions.push(Action::Panel);
        }
        x + 18.0
    }

    pub(super) fn open_menu(&mut self, path: PathBuf, at: (f32, f32)) {
        let mut entries = Vec::new();
        let mut add = |glyph, name, action| entries.push((glyph, name, action));
        let game = self.game_of(&path);
        if self.clips {
            let share = |max_bytes, vertical| Export {
                max_bytes,
                vertical,
            };
            let discord = Action::Share(path.clone(), share(Some(DISCORD), false));
            add(icon::SHARE, "Copiar para Discord", discord);
            let vertical = Action::Share(path.clone(), share(None, true));
            add(icon::PHONE, "Exportar en vertical", vertical);
            add(icon::COPY, "Copiar el archivo", Action::Copy(path.clone()));
        } else {
            let on = game.is_some_and(|g| g.favorite);
            let (glyph, name) = match on {
                true => (icon::STARRED, "Quitar de favoritas"),
                false => (icon::STAR, "Marcar como favorita"),
            };
            add(glyph, name, Action::Favorite(path.clone(), !on));
            if game.is_some_and(|g| !self.plays(g).is_empty()) {
                add(
                    icon::JOIN,
                    "Unir las jugadas",
                    Action::Montage(path.clone()),
                );
            }
        }
        let title = game.map_or(String::new(), |g| g.title.clone());
        let rename = Dialog::Rename(path.clone(), title);
        add(icon::RENAME, "Cambiar nombre", Action::Ask(rename));
        let reveal = Action::Window(Command::Reveal(path.clone()));
        add(icon::FOLDER, "Mostrar en la carpeta", reveal);
        add(icon::DELETE, "Borrar", Action::Ask(Dialog::Delete(path)));
        self.menu = Some(Menu { at, entries });
    }

    pub(super) fn draw_menu(&mut self, window: Rect, actions: &mut Vec<Action>) {
        let Some(menu) = &self.menu else { return };
        let entries = menu.entries.clone();
        let names = entries.iter().map(|e| self.gfx.text_width(e.1, Font::Body));
        let width = names.fold(0.0, f32::max) + 66.0;
        let height = entries.len() as f32 * ROW + 12.0;
        let x = menu.at.0.min(window.w - width - 10.0);
        let y = menu.at.1.min(window.h - height - 10.0);
        let area = Rect::new(x, y, width, height);
        self.gfx.shadow(area, 12.0, 0.8);
        self.gfx.round(area, 12.0, Color(0.085, 0.09, 0.12, 0.99));
        self.gfx.outline(area, 12.0, 1.0, INK.alpha(0.08));
        for (i, (glyph, name, action)) in entries.into_iter().enumerate() {
            let r = Rect::new(x + 6.0, y + 6.0 + i as f32 * ROW, width - 12.0, ROW);
            let hot = self.hot(r);
            if hot {
                self.gfx.round(r, 8.0, INK.alpha(0.1));
            }
            let at = Rect::new(r.x + 2.0, r.y, 34.0, ROW);
            self.gfx
                .text(glyph, at, Font::IconSmall, Align::Center, INK.alpha(0.8));
            let at = Rect::new(r.x + 38.0, r.y, r.w - 38.0, ROW);
            self.gfx.text(name, at, Font::Body, Align::Left, INK);
            if hot && self.pressed {
                actions.push(Action::Dismiss);
                actions.push(action);
            }
        }
        let outside = !area.contains(self.mouse);
        if outside && (self.pressed || self.right_pressed) {
            actions.push(Action::Dismiss);
        }
    }

    /// The text being typed in the question in front.
    pub(super) fn dialog_text(&self) -> Option<&String> {
        match &self.dialog {
            Some(Dialog::Rename(_, text)) => Some(text),
            _ => None,
        }
    }

    pub(super) fn dialog_text_mut(&mut self) -> Option<&mut String> {
        match &mut self.dialog {
            Some(Dialog::Rename(_, text)) => Some(text),
            _ => None,
        }
    }

    pub(super) fn draw_dialog(&mut self, window: Rect, actions: &mut Vec<Action>) {
        let Some(dialog) = self.dialog.clone() else {
            return;
        };
        self.gfx.fill(window, Color::BLACK.alpha(0.55));
        let (cx, cy) = window.center();
        let panel = Rect::new(cx - 200.0, cy - 90.0, 400.0, 180.0);
        self.gfx.shadow(panel, 16.0, 1.0);
        self.gfx.round(panel, 16.0, Color(0.085, 0.09, 0.12, 1.0));
        self.gfx.outline(panel, 16.0, 1.0, INK.alpha(0.08));
        let inner = Rect::new(panel.x + 28.0, panel.y + 22.0, panel.w - 56.0, 34.0);
        let below = Rect {
            y: inner.bottom() + 6.0,
            ..inner
        };
        let (title, accept) = match &dialog {
            Dialog::Delete(_) if self.clips => ("¿Borrar este clip?", "Borrar"),
            Dialog::Delete(_) => ("¿Borrar esta partida?", "Borrar"),
            Dialog::Rename(..) => ("Cambiar nombre", "Guardar"),
        };
        self.gfx.text(title, inner, Font::Title, Align::Left, INK);
        match &dialog {
            Dialog::Delete(_) => {
                let text = "Va a la Papelera de reciclaje.";
                self.gfx
                    .text(text, below, Font::Body, Align::Left, INK.alpha(0.7));
            }
            Dialog::Rename(_, text) => {
                self.gfx.round(below, 8.0, INK.alpha(0.09));
                let field = Rect::new(below.x + 10.0, below.y, below.w - 20.0, below.h);
                self.draw_typed(text, field, true);
            }
        }
        let width = self.gfx.text_width(accept, Font::Body) + 40.0;
        let y = panel.bottom() - 56.0;
        let yes = Rect::new(inner.right() - width, y, width, 34.0);
        let no = Rect::new(yes.x - 104.0, y, 94.0, 34.0);
        if self.pill(120, yes, accept, Font::Body, true) {
            actions.push(Action::Accept);
        }
        if self.pill(121, no, "Cancelar", Font::Body, false) {
            actions.push(Action::Dismiss);
        }
    }

    pub(super) fn accept(&mut self) {
        match self.dialog.take() {
            Some(Dialog::Rename(path, title)) => {
                self.annotate(&path, |g| g.title = title.trim().to_owned());
            }
            Some(Dialog::Delete(path)) => self.delete(path),
            None => {}
        }
    }

    /// Changes what is saved about a video.
    pub(super) fn annotate(&mut self, path: &Path, change: impl FnOnce(&mut Game)) {
        if Game::update(path, change).is_err() {
            self.say("No se pudo guardar el cambio", None);
        }
        self.refresh();
    }

    fn delete(&mut self, path: PathBuf) {
        if self.selected_path().as_ref() == Some(&path) {
            // Lets go of the file, moving on to the next one.
            let here = self.selected.unwrap_or(0);
            let others = (here + 1..self.items.len()).chain((0..here).rev());
            let next = others.into_iter().find(|i| self.found[*i]);
            match next {
                Some(next) => self.open(next),
                None => {
                    self.selected = None;
                    self.trim = None;
                    self.cover = None;
                    self.levels.clear();
                    self.player.close(&self.gfx);
                }
            }
        }
        self.workers.request(Job::Delete(path));
    }

    /// The pieces of a game worth joining.
    fn plays(&self, game: &Game) -> Vec<(f64, f64)> {
        clips::highlights(game, &self.config, &[])
    }

    pub(super) fn montage(&mut self, path: PathBuf) {
        let pieces = self.game_of(&path).map(|g| self.plays(g));
        self.workers.request(Job::Montage {
            video: path,
            folder: clips::folder(&self.folders[0]),
            pieces: pieces.unwrap_or_default(),
        });
    }

    pub(super) fn copy(&mut self, path: &Path) {
        match files::copy(self.gfx.hwnd, path) {
            Ok(()) => self.say("Archivo copiado", None),
            Err(_) => self.say("No se pudo copiar", None),
        }
    }

    pub(super) fn share(&mut self, path: PathBuf, options: Export) {
        if self.sharing.is_some() {
            return;
        }
        let seconds = self.details.get(&path).map_or(0.0, |d| d.seconds);
        if options.max_bytes.is_some() && seconds > LONGEST {
            return self.say("Dura demasiado para Discord", None);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let folder = clips::shared(&self.folders[0]);
        self.workers.share(path, folder, options, cancel.clone());
        self.sharing = Some((options, cancel));
        self.share_progress(0.0);
    }

    pub(super) fn share_progress(&mut self, part: f32) {
        let Some((options, _)) = &self.sharing else {
            return;
        };
        let what = match options.vertical {
            true => "Exportando en vertical",
            false => "Preparando para Discord",
        };
        let text = format!("{what}: {:.0} %", part * 100.0);
        self.say(&text, Some(("Cancelar", Action::CancelShare)));
        if let Some(toast) = &mut self.toast {
            toast.until = Instant::now() + Duration::from_secs(600);
        }
    }

    pub(super) fn shared(&mut self, result: Result<PathBuf>) {
        let Some((options, cancel)) = self.sharing.take() else {
            return;
        };
        match result {
            Ok(path) => {
                let copied = !options.vertical && files::copy(self.gfx.hwnd, &path).is_ok();
                let text = match copied {
                    true => "Listo. Pégalo en Discord con Ctrl+V.",
                    false => "Video exportado",
                };
                let see = Action::Window(Command::Reveal(path));
                self.say(text, Some(("Ver", see)));
            }
            Err(_) if cancel.load(Relaxed) => self.toast = None,
            Err(_) => self.say("No se pudo exportar", None),
        }
    }
}
