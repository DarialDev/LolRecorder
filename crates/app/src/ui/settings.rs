//! The settings screen, shown in place of the player.

use lolrec_engine::{CEILING, Device, Meter, Microphone, Sound, microphones, playing};

use super::{Action, App, BLUE, DT, Drag, HEADER, INK, RED, icon};
use crate::client::QUEUES;
use crate::config::{
    CLIP_SECONDS, Config, DAYS, FPS, HEIGHTS, KEEPS, KEYS, Keep, MAX_APPS, MAX_VOLUME, MBPS, PLAYS,
    Play, SOUNDS, SPACE,
};
use crate::gfx::{Align, Color, Font, Rect};
use crate::recorder;
use crate::storage::{self, GB};

const DARK: Color = Color(0.07, 0.07, 0.09, 1.0);
const ROW: f32 = 40.0;

const TABS: [&str; 6] = [
    "General",
    "Video",
    "Audio",
    "Clips",
    "Espacio",
    "Actualizaciones",
];
const VIDEO: usize = 1;
const AUDIO: usize = 2;
const CLIPS: usize = 3;
const SPACE_TAB: usize = 4;
const UPDATES: usize = 5;

/// State of the screen while it is open.
pub struct Settings {
    microphones: Vec<Device>,
    default_microphone: Option<Device>,
    /// Programs that are using the speakers, by executable.
    programs: Vec<String>,
    /// Runs while a microphone is chosen, along with that choice's id.
    meter: Option<(String, Meter)>,
    /// Shown level, which falls gently.
    level: f32,
    pub scroll: f32,
    pub scroll_to: f32,
}

impl Settings {
    pub fn open() -> Self {
        let (microphones, default_microphone) = microphones().unwrap_or_default();
        Self {
            microphones,
            default_microphone,
            programs: playing()
                .unwrap_or_default()
                .into_iter()
                .filter(|p| *p != recorder::game())
                .collect(),
            meter: None,
            level: 0.0,
            scroll: 0.0,
            scroll_to: 0.0,
        }
    }

    /// Level of the chosen microphone, listening to it if not doing so yet.
    fn listen(&mut self, chosen: Option<&Device>, dt: f32) -> f32 {
        let id = chosen.map(|d| &d.id);
        if self.meter.as_ref().map(|m| &m.0) != id {
            self.meter = id.map(|id| {
                let microphone = match id.is_empty() {
                    true => Microphone::Default,
                    false => Microphone::Device(id.clone()),
                };
                (id.clone(), Meter::start(microphone))
            });
        }
        let peak = self.meter.as_ref().map_or(0.0, |m| m.1.take_peak());
        self.level = peak.max(self.level * (-2.0 * dt).exp());
        self.level
    }
}

/// Position of a level on the meter, which spans 60 dB.
fn on_meter(level: f32) -> f32 {
    (1.0 + 20.0 * level.max(1e-6).log10() / 60.0).clamp(0.0, 1.0)
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let part = |a: f32, b: f32| a + (b - a) * t;
    Color(
        part(a.0, b.0),
        part(a.1, b.1),
        part(a.2, b.2),
        part(a.3, b.3),
    )
}

/// Adds something to a list or takes it out.
fn toggle<T: PartialEq>(all: &mut Vec<T>, one: T) {
    match all.iter().position(|a| *a == one) {
        Some(at) => _ = all.remove(at),
        None => all.push(one),
    }
}

impl App {
    /// Where the button that leaves the settings goes.
    pub(super) fn back_button(area: Rect) -> (f32, f32) {
        (area.x + 36.0, 36.0)
    }

    fn change(&self, actions: &mut Vec<Action>, change: &dyn Fn(&mut Config)) {
        let mut new = self.config.clone();
        change(&mut new);
        actions.push(Action::Configure(new));
    }

    pub(super) fn draw_settings(&mut self, area: Rect, actions: &mut Vec<Action>) {
        let Some(settings) = &mut self.settings else {
            return;
        };
        let top = HEADER + 56.0;
        let view = Rect::new(area.x, top, area.w, area.h - top);
        let content = self.anims.get(&CONTENT).copied().unwrap_or(0.0);
        let limit = (content - view.h).max(0.0);
        settings.scroll_to = settings.scroll_to.clamp(0.0, limit);
        let left = settings.scroll_to - settings.scroll;
        settings.scroll += left * (1.0 - (-18.0 * self.anims[&DT]).exp());
        if left.abs() > 0.3 {
            self.animating = true;
        } else {
            settings.scroll = settings.scroll_to;
        }
        let scroll = settings.scroll;
        if self.tab != AUDIO {
            // Listens only while its level is on screen.
            settings.meter = None;
        }

        if self.icon_button(200, icon::LEAVE, Self::back_button(area), 36.0) {
            actions.push(Action::Settings);
        }
        let title = Rect::new(area.x + 62.0, 14.0, 300.0, 44.0);
        self.gfx
            .text("Ajustes", title, Font::Title, Align::Left, INK);
        let x = area.x + 28.0;
        let w = (area.w - 56.0).min(560.0);
        self.draw_tabs(x - 12.0, HEADER + 2.0, actions);

        self.gfx.push_clip(view);
        self.clip = Some(view);
        let mut y = view.y + 6.0 - scroll;
        if self.recorder.current().is_some() && [VIDEO, AUDIO].contains(&self.tab) {
            let note = "Los cambios se aplican en la próxima partida.";
            let r = Rect::new(x, y, w, 20.0);
            self.gfx
                .text(note, r, Font::Small, Align::Left, INK.alpha(0.75));
            y += 34.0;
        }
        y = match self.tab {
            VIDEO => self.draw_video_settings(x, y, w, actions),
            AUDIO => self.draw_audio_settings(x, y, w, actions),
            CLIPS => self.draw_clip_settings(x, y, w, actions),
            SPACE_TAB => self.draw_space_settings(x, y, w, actions),
            UPDATES => self.draw_update_settings(x, y, w, actions),
            _ => self.draw_general_settings(x, y, w, actions),
        };
        y += 24.0;
        self.anims.insert(CONTENT, y + scroll - view.y);
        self.clip = None;
        self.gfx.pop_clip();

        if limit > 0.0 {
            let bar = Rect::new(
                area.right() - 8.0,
                view.y + scroll / content * view.h,
                3.0,
                (view.h / content * view.h).max(30.0),
            );
            self.gfx.round(bar, 1.5, INK.alpha(0.25));
        }
    }

    fn draw_tabs(&mut self, x: f32, y: f32, actions: &mut Vec<Action>) {
        let mut places = Vec::new();
        let mut at = x;
        for name in TABS {
            let width = self.gfx.text_width(name, Font::Body) + 24.0;
            places.push(Rect::new(at, y, width, 34.0));
            at += width + 2.0;
        }
        let current = places[self.tab.min(TABS.len() - 1)];
        let left = self.ease(205, current.x, 20.0);
        let width = self.ease(206, current.w, 20.0);
        let mark = Rect::new(left, y, width, 34.0);
        self.gfx.round(mark, 17.0, INK.alpha(0.14));
        for (i, (name, r)) in TABS.iter().zip(places).enumerate() {
            let on = i == self.tab;
            let hot = self.hot(r);
            let t = self.ease(180 + i as u32, (hot || on) as u32 as f32, 16.0);
            let color = INK.alpha(0.62 + 0.38 * t);
            self.gfx.text(name, r, Font::Body, Align::Center, color);
            if hot && self.pressed && !on {
                actions.push(Action::Tab(i));
            }
        }
    }

    fn draw_general_settings(
        &mut self,
        x: f32,
        mut y: f32,
        w: f32,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let config = self.config.clone();
        let about = match config.keep {
            Keep::Game => "Los clips los haces tú.",
            Keep::Both => "Además de la partida, un clip de cada jugada.",
            Keep::Clips => "Al terminar se borra la partida y quedan sus jugadas.",
        };
        y = self.heading(x, y, w, "Qué se guarda", about);
        let r = Rect::new(x, y, w, 38.0);
        let current = KEEPS.iter().position(|k| k.0 == config.keep);
        let names = ["Partida completa", "Partida y clips", "Solo clips"];
        if let Some(i) = self.segments(430, r, &names, current.unwrap_or(0)) {
            self.change(actions, &|c| c.keep = KEEPS[i].0);
        }
        y += 66.0;
        if config.keep != Keep::Game {
            let about = match config.plays.is_empty() {
                true => "Solo se guardan los momentos que marques.",
                false => "También se guardan los momentos que marques.",
            };
            y = self.heading(x, y, w, "Jugadas para los clips", about);
            let names = PLAYS.map(|p| (p.2, config.plays.contains(&p.0)));
            let (bottom, clicked) = self.chips(440, x, y, w, &names);
            if let Some(i) = clicked {
                self.change(actions, &|c| toggle(&mut c.plays, PLAYS[i].0));
            }
            y = bottom + 28.0;
            if config.plays.contains(&Play::Kills) {
                y = self.heading(
                    x,
                    y,
                    w,
                    "Asesinatos seguidos",
                    "Desde cuántos se guarda un clip.",
                );
                let r = Rect::new(x, y, w, 38.0);
                let names = ["Uno", "Doble", "Triple", "Cuádruple", "Penta"];
                if let Some(i) = self.segments(434, r, &names, config.min_kills as usize - 1) {
                    self.change(actions, &|c| c.min_kills = i as u32 + 1);
                }
                y += 66.0;
            }
        }

        y = self.heading(
            x,
            y,
            w,
            "Partidas que se graban solas",
            "Las demás se pueden grabar con el botón Grabar.",
        );
        let names = QUEUES.map(|q| (q.2, !config.skipped.contains(&q.0)));
        let (bottom, clicked) = self.chips(450, x, y, w, &names);
        if let Some(i) = clicked {
            self.change(actions, &|c| toggle(&mut c.skipped, QUEUES[i].0));
        }
        y = bottom + 28.0;

        y = self.heading(
            x,
            y,
            w,
            "Al cerrar la ventana",
            "En segundo plano sigue grabando, desde los íconos ocultos.",
        );
        let r = Rect::new(x, y, w, 38.0);
        let names = ["Seguir en segundo plano", "Salir"];
        if let Some(i) = self.segments(290, r, &names, !config.background as usize) {
            self.change(actions, &|c| {
                c.background = i == 0;
                // It has to be running to notice the game.
                c.with_client &= c.background;
            });
        }
        y += 66.0;

        y = self.heading(
            x,
            y,
            w,
            "Abrir con League of Legends",
            "Espera en segundo plano desde que se inicia Windows.",
        );
        let r = Rect::new(x, y, w, 38.0);
        if let Some(i) = self.segments(295, r, &["Sí", "No"], !config.with_client as usize) {
            self.change(actions, &|c| {
                c.with_client = i == 0;
                c.background |= c.with_client;
            });
        }
        y += 66.0;
        y
    }

    fn draw_video_settings(
        &mut self,
        x: f32,
        mut y: f32,
        w: f32,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let config = self.config.clone();
        y = self.heading(
            x,
            y,
            w,
            "Resolución",
            "Si el juego usa una menor, se graba en esa.",
        );
        let current = HEIGHTS.iter().position(|h| *h == config.max_height);
        let names = ["Original", "1440p", "1080p", "720p"];
        let r = Rect::new(x, y, w, 38.0);
        if let Some(i) = self.segments(210, r, &names, current.unwrap_or(0)) {
            self.change(actions, &|c| c.max_height = HEIGHTS[i]);
        }
        y += 66.0;

        y = self.heading(x, y, w, "FPS", "");
        let current = FPS.iter().position(|f| *f == config.fps);
        let r = Rect::new(x, y, w, 38.0);
        if let Some(i) = self.segments(220, r, &["30", "60", "120"], current.unwrap_or(1)) {
            self.change(actions, &|c| c.fps = FPS[i]);
        }
        y += 66.0;

        y = self.heading(
            x,
            y,
            w,
            "Formato",
            "H.264 ocupa más, pero se abre en cualquier programa.",
        );
        let r = Rect::new(x, y, w, 38.0);
        if let Some(i) = self.segments(460, r, &["HEVC", "H.264"], config.h264 as usize) {
            self.change(actions, &|c| c.h264 = i == 1);
        }
        y += 66.0;

        let about = match config.mbps {
            None => "Calidad constante. El tamaño del archivo varía.".to_owned(),
            Some(mbps) => {
                let size = format!("{:.1}", mbps as f32 * 0.21).replace('.', ",");
                format!("{mbps} Mbps, {size} GB cada 30 min aprox.")
            }
        };
        y = self.heading(x, y, w, "Bitrate", &about);
        let r = Rect::new(x, y, w, 38.0);
        let names = ["Automático", "Fijo"];
        if let Some(i) = self.segments(230, r, &names, config.mbps.is_some() as usize) {
            self.change(actions, &|c| {
                c.mbps = (i == 1).then(|| c.mbps.unwrap_or(30))
            });
        }
        y += 38.0;
        if let Some(mbps) = config.mbps {
            let slider = Rect::new(x + 8.0, y + 10.0, w - 16.0, 32.0);
            let span = (MBPS.1 - MBPS.0) as f32;
            let (at, moved) =
                self.slider(240, Drag::Setting, slider, (mbps - MBPS.0) as f32 / span);
            let value = MBPS.0 + (at * span).round() as u32;
            if moved && value != mbps {
                self.change(actions, &|c| c.mbps = Some(value));
            }
            y += 42.0;
        }
        y += 28.0;
        y
    }

    fn draw_audio_settings(
        &mut self,
        x: f32,
        mut y: f32,
        w: f32,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let config = self.config.clone();
        let Some(settings) = &mut self.settings else {
            return y;
        };
        let default_name = settings.default_microphone.as_ref().map(|d| d.name.clone());
        let mut devices = settings.microphones.clone();
        let mut programs = settings.programs.clone();
        let level = settings.listen(config.microphone.as_ref(), self.anims[&DT]);
        y = self.heading(
            x,
            y,
            w,
            "Sonido",
            "Todo Windows incluye las llamadas y la música.",
        );
        let current = SOUNDS.iter().position(|s| *s == config.sound);
        let names = ["Solo el juego", "Todo Windows", "Sin sonido"];
        let r = Rect::new(x, y, w, 38.0);
        if let Some(i) = self.segments(250, r, &names, current.unwrap_or(0)) {
            self.change(actions, &|c| c.sound = SOUNDS[i]);
        }
        y += 66.0;

        // The chosen ones stay even when they are closed.
        for app in &config.apps {
            if !programs.iter().any(|p| p.eq_ignore_ascii_case(app)) {
                programs.push(app.clone());
            }
        }
        if config.sound != Sound::System {
            let about = match programs.is_empty() {
                true => "Para elegir uno, déjalo abierto con sonido y vuelve a Ajustes.".to_owned(),
                false => format!("Se graban junto con el juego. Hasta {MAX_APPS}."),
            };
            y = self.heading(x, y, w, "Otros programas con sonido", &about);
            let chosen = |p: &String| config.apps.contains(p);
            let names: Vec<(&str, bool)> = programs
                .iter()
                .map(|p| (p.trim_end_matches(".exe"), chosen(p)))
                .collect();
            let (bottom, clicked) = self.chips(480, x, y, w, &names);
            if let Some(i) = clicked {
                let app = &programs[i];
                if chosen(app) || config.apps.len() < MAX_APPS {
                    self.change(actions, &|c| toggle(&mut c.apps, app.clone()));
                }
            }
            y = match programs.is_empty() {
                true => y + 6.0,
                false => bottom + 28.0,
            };
        }

        y = self.heading(x, y, w, "Micrófono", "Tu voz, junto con el sonido.");
        // An unplugged choice stays visible, so it is clear what is selected.
        if let Some(chosen) = &config.microphone
            && !chosen.id.is_empty()
            && !devices.iter().any(|d| d.id == chosen.id)
        {
            devices.push(Device {
                id: chosen.id.clone(),
                name: format!("{} (desconectado)", chosen.name),
            });
        }
        let default = match default_name {
            Some(name) => format!("Predeterminado: {name}"),
            None => "Predeterminado (ninguno conectado)".to_owned(),
        };
        let choices = [(None, "Ninguno".to_owned()), (Some(String::new()), default)];
        let choices = choices
            .into_iter()
            .chain(devices.into_iter().map(|d| (Some(d.id), d.name)));
        for (i, (id, name)) in choices.enumerate() {
            let selected = config.microphone.as_ref().map(|m| &m.id) == id.as_ref();
            let r = Rect::new(x, y, w, ROW - 4.0);
            if self.choice(300 + 2 * i as u32, r, &name, selected) {
                let device = id.map(|id| Device {
                    id,
                    name: name.clone(),
                });
                self.change(actions, &|c| c.microphone = device.clone());
            }
            y += ROW;
        }
        if config.microphone.is_some() {
            y += 18.0;
            let volume = config.microphone_volume;
            y = self.heading(
                x,
                y,
                w,
                &format!("Volumen del micrófono: {volume} %"),
                "Al hablar, la barra debería llegar a la zona clara.",
            );
            self.draw_meter(Rect::new(x, y, w, 12.0), level * volume as f32 / 100.0);
            let slider = Rect::new(x + 8.0, y + 20.0, w - 16.0, 32.0);
            // Even steps to the ear: the middle is around 250 %.
            let at = (volume as f32 / MAX_VOLUME as f32).sqrt();
            let (at, moved) = self.slider(260, Drag::Microphone, slider, at);
            let value = (at * at * MAX_VOLUME as f32 / 10.0).round() as u32 * 10;
            if moved && value != volume {
                self.change(actions, &|c| c.microphone_volume = value);
            }
            y += 80.0;
            y = self.heading(
                x,
                y,
                w,
                "Reducir ruido del micrófono",
                "Quita el ventilador, el teclado y otros ruidos de fondo.",
            );
            let r = Rect::new(x, y, w, 38.0);
            if let Some(i) = self.segments(465, r, &["Sí", "No"], !config.denoise as usize) {
                self.change(actions, &|c| c.denoise = i == 0);
            }
            y += 38.0;
        }
        y += 28.0;
        y = self.heading(
            x,
            y,
            w,
            "Pistas de audio",
            "Separadas sirven para editar el video en otro programa.",
        );
        let r = Rect::new(x, y, w, 38.0);
        let names = ["Una sola", "Una por cada sonido"];
        if let Some(i) = self.segments(470, r, &names, config.separate_tracks as usize) {
            self.change(actions, &|c| c.separate_tracks = i == 1);
        }
        y += 38.0;
        y += 28.0;
        y
    }

    fn draw_clip_settings(&mut self, x: f32, mut y: f32, w: f32, actions: &mut Vec<Action>) -> f32 {
        let config = self.config.clone();
        let rows = [
            (
                "Marcar un momento",
                "Durante la partida, deja un marcador en la línea de tiempo.",
                config.mark_key,
            ),
            (
                "Guardar un clip",
                "Guarda lo que acaba de pasar. Aparece al terminar la partida.",
                config.clip_key,
            ),
        ];
        let mut names: Vec<String> = KEYS.map(|k| format!("F{k}")).collect();
        names.push("Ninguna".into());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        for (n, (title, about, key)) in rows.into_iter().enumerate() {
            let about = match key {
                Some(key) if self.busy_keys[n] => {
                    format!("Otro programa ya usa F{key}. Elige otra tecla.")
                }
                _ => about.to_owned(),
            };
            y = self.heading(x, y, w, title, &about);
            let r = Rect::new(x, y, w, 38.0);
            let current = key.map_or(names.len() - 1, |k| (k - KEYS.start()) as usize);
            if let Some(i) = self.segments(400 + 10 * n as u32, r, &names, current) {
                let new = KEYS.clone().nth(i);
                self.change(actions, &|c| {
                    let (this, other) = match n {
                        0 => (&mut c.mark_key, &mut c.clip_key),
                        _ => (&mut c.clip_key, &mut c.mark_key),
                    };
                    // One key cannot do both: they trade places.
                    if new.is_some() && *other == new {
                        *other = *this;
                    }
                    *this = new;
                });
            }
            y += 66.0;
        }
        if config.clip_key.is_some() {
            y = self.heading(x, y, w, "Duración del clip", "");
            let current = CLIP_SECONDS.iter().position(|s| *s == config.clip_seconds);
            let names = ["15 s", "30 s", "1 min", "2 min"];
            let r = Rect::new(x, y, w, 38.0);
            if let Some(i) = self.segments(420, r, &names, current.unwrap_or(1)) {
                self.change(actions, &|c| c.clip_seconds = CLIP_SECONDS[i]);
            }
            y += 66.0;
        }
        y
    }

    fn draw_space_settings(
        &mut self,
        x: f32,
        mut y: f32,
        w: f32,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let config = self.config.clone();
        let about = self.space_summary(config.max_space);
        y = self.heading(x, y, w, "Espacio para grabaciones", &about);
        let r = Rect::new(x, y, w, 38.0);
        let names = ["Sin límite", "Limitar"];
        if let Some(i) = self.segments(275, r, &names, config.max_space.is_some() as usize) {
            self.change(actions, &|c| {
                c.max_space = (i == 1).then(|| c.max_space.unwrap_or(100))
            });
        }
        y += 38.0;
        if let Some(space) = config.max_space {
            let slider = Rect::new(x + 8.0, y + 10.0, w - 16.0, 32.0);
            let span = (SPACE.1 - SPACE.0) as f32;
            let at = (space - SPACE.0) as f32 / span;
            let (at, moved) = self.slider(285, Drag::Space, slider, at);
            let value = SPACE.0 + (at * span / 10.0).round() as u32 * 10;
            if moved && value != space {
                self.change(actions, &|c| c.max_space = Some(value));
            }
            y += 42.0;
        }
        y += 28.0;
        y = self.heading(
            x,
            y,
            w,
            "Borrar las partidas viejas",
            "Se borran al terminar una partida. Las favoritas y los clips se quedan.",
        );
        let r = Rect::new(x, y, w, 38.0);
        let names = ["Nunca", "A los 7 días", "A los 14 días", "A los 30 días"];
        let current = DAYS.iter().position(|d| *d == config.max_days);
        if let Some(i) = self.segments(500, r, &names, current.unwrap_or(0)) {
            self.change(actions, &|c| c.max_days = DAYS[i]);
        }
        y += 66.0;
        y
    }

    fn draw_update_settings(
        &mut self,
        x: f32,
        mut y: f32,
        w: f32,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let config = self.config.clone();
        let about = self.update_summary();
        y = self.heading(x, y, w, "Buscar actualizaciones", &about);
        let r = Rect::new(x, y, w, 38.0);
        let names = ["Automáticamente", "Manualmente"];
        if let Some(i) = self.segments(270, r, &names, !config.updates as usize) {
            self.change(actions, &|c| c.updates = i == 0);
        }
        y += 50.0;
        if let Some((name, action)) = self.update_step() {
            let width = self.gfx.text_width(name, Font::Body) + 36.0;
            if self.button(280, Rect::new(x, y, width, 34.0), name) {
                actions.push(action);
            }
        }
        y += 58.0;
        y = self.draw_notes(x, y, w);
        y
    }

    fn space_summary(&self, limit: Option<u32>) -> String {
        let used = storage::total(&self.saved) as f64 / GB as f64;
        let used = format!("{used:.1} GB en uso").replace('.', ",");
        let Some(limit) = limit else {
            return used;
        };
        // The next game takes up space too, so more may have to go.
        let next = match storage::excess(&self.saved, limit as u64 * GB).len() {
            0 => "Al llegar al límite se borran las partidas más viejas.".to_owned(),
            1 => "Con la próxima partida se borra al menos la más vieja.".to_owned(),
            n => format!("Con la próxima partida se borran al menos las {n} más viejas."),
        };
        format!("Máximo {limit} GB, {used}. {next}")
    }

    fn heading(&self, x: f32, y: f32, w: f32, title: &str, detail: &str) -> f32 {
        let at = |y: f32| Rect::new(x, y, w, 20.0);
        self.gfx.text(title, at(y), Font::Strong, Align::Left, INK);
        if detail.is_empty() {
            return y + 29.0;
        }
        self.gfx.text(
            detail,
            at(y + 21.0),
            Font::Small,
            Align::Left,
            INK.alpha(0.62),
        );
        y + 50.0
    }

    /// Any number of choices, over as many lines as they need. Returns where
    /// they end and the one just clicked.
    fn chips(
        &mut self,
        id: u32,
        x: f32,
        mut y: f32,
        w: f32,
        names: &[(&str, bool)],
    ) -> (f32, Option<usize>) {
        let (mut at, mut clicked) = (x, None);
        for (i, (name, on)) in names.iter().enumerate() {
            let width = self.gfx.text_width(name, Font::Body) + 30.0;
            if at > x && at + width > x + w {
                (at, y) = (x, y + 42.0);
            }
            let r = Rect::new(at, y, width, 34.0);
            let hot = self.hot(r);
            let t = self.ease(id + i as u32, *on as u32 as f32, 16.0);
            let back = 0.09 + 0.05 * hot as u32 as f32;
            self.gfx.round(r, 17.0, INK.alpha(back + (0.94 - back) * t));
            let color = mix(INK.alpha(0.75), DARK, t);
            self.gfx.text(name, r, Font::Body, Align::Center, color);
            if hot && self.pressed {
                clicked = Some(i);
            }
            at += width + 8.0;
        }
        (y + 34.0, clicked)
    }

    /// One choice out of a few. Returns the one just clicked.
    pub(super) fn segments(
        &mut self,
        id: u32,
        r: Rect,
        names: &[&str],
        current: usize,
    ) -> Option<usize> {
        let cell = r.w / names.len() as f32;
        let at = self.ease(id, current as f32, 18.0);
        self.gfx.round(r, 11.0, INK.alpha(0.09));
        let pill = Rect::new(r.x + 3.0 + at * cell, r.y + 3.0, cell - 6.0, r.h - 6.0);
        self.gfx.round(pill, 8.5, INK.alpha(0.94));
        let mut clicked = None;
        for (i, name) in names.iter().enumerate() {
            let part = Rect::new(r.x + i as f32 * cell, r.y, cell, r.h);
            let hot = self.hot(part);
            let glow = self.ease(id + 1 + i as u32, hot as u32 as f32, 16.0);
            let under = (1.0 - (at - i as f32).abs()).clamp(0.0, 1.0);
            let color = mix(INK.alpha(0.72 + 0.28 * glow), DARK, under);
            self.gfx.text(name, part, Font::Body, Align::Center, color);
            if hot && self.pressed && i != current {
                clicked = Some(i);
            }
        }
        clicked
    }

    /// What will be recorded: `level` already includes the volume.
    fn draw_meter(&mut self, r: Rect, level: f32) {
        let place = |level: f32| r.x + r.w * on_meter(level);
        self.gfx.round(r, 6.0, INK.alpha(0.09));
        // Peaks of clear speech, from -18 dB up to the limiter.
        let (from, to) = (place(0.125), place(CEILING));
        let good = Rect::new(from, r.y, to - from, r.h);
        self.gfx.fill(good, INK.alpha(0.16));
        let filled = Rect {
            w: place(level.min(CEILING)) - r.x,
            ..r
        };
        if filled.w > 2.0 {
            // Red: the limiter is holding it back.
            let color = if level > CEILING { RED } else { BLUE };
            self.gfx.round(filled, 6.0, color);
        }
        self.animating = true;
    }

    fn slider(&mut self, id: u32, drag: Drag, r: Rect, value: f32) -> (f32, bool) {
        let hot = self.hot(r.grow(8.0));
        if hot && self.pressed {
            self.drag = Some(drag);
        }
        let active = self.drag == Some(drag);
        let value = if active {
            ((self.mouse.0 - r.x) / r.w).clamp(0.0, 1.0)
        } else {
            value
        };
        let t = self.ease(id, (hot || active) as u32 as f32, 16.0);
        let middle = r.center().1;
        let track = Rect::new(r.x, middle - 2.0, r.w, 4.0);
        self.gfx.round(track, 2.0, INK.alpha(0.2));
        let filled = Rect {
            w: r.w * value,
            ..track
        };
        self.gfx.round(filled, 2.0, INK);
        self.gfx
            .circle((r.x + r.w * value, middle), 8.0 + 1.5 * t, INK);
        (value, active)
    }

    fn choice(&mut self, id: u32, r: Rect, name: &str, selected: bool) -> bool {
        let hot = self.hot(r);
        let glow = self.ease(id, hot as u32 as f32, 16.0);
        let on = self.ease(id + 1, selected as u32 as f32, 16.0);
        self.gfx.round(r, 9.0, INK.alpha(0.06 * glow + 0.09 * on));
        let center = (r.x + 19.0, r.center().1);
        let ring = Rect::new(center.0 - 7.5, center.1 - 7.5, 15.0, 15.0);
        self.gfx
            .outline(ring, 7.5, 1.5, INK.alpha(0.45 + 0.55 * on));
        self.gfx.circle(center, 4.0 * on, INK);
        let text = Rect::new(r.x + 38.0, r.y, r.w - 48.0, r.h);
        let color = INK.alpha(0.78 + 0.22 * on.max(glow));
        self.gfx.text(name, text, Font::Body, Align::Left, color);
        hot && self.pressed && !selected
    }
}

/// Height of everything on the screen, for scrolling.
const CONTENT: u32 = 2;
