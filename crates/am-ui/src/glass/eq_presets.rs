//! The saved equalizers in Settings: the menu to choose one, and the questions
//! about their names.

use am_audio::tone::Curve;
use am_config::{AudioConfig, EqualizerPreset};
use rust_glass::input::Key;
use rust_glass::prelude::*;

use super::settings::{button, row};
use super::{form, GlassApp};
use crate::eq_presets::{can_save, check, names, Kind, PresetMsg, Refusal};
use crate::lang::{fill, tr};
use crate::song_sound::SoundMsg;
use crate::{App, Message};

const MENU: f32 = 190.0;
const SAVE: f32 = 96.0;
const MORE: f32 = 34.0;
const GAP: f32 = 8.0;

/// What is being asked, kept by the context under [`question`].
#[derive(Clone)]
struct Question {
    kind: Kind,
    ask: Ask,
    /// What is in the field.
    name: String,
    /// The field did not get the keyboard yet.
    fresh: bool,
}

#[derive(Clone)]
enum Ask {
    /// The name for what is heard now, or the new one of the preset it holds.
    Name(Option<String>),
    /// The name is of another preset.
    Replace(Option<String>),
    Delete,
    CopyBands,
}

fn question() -> Id {
    Id::new("equalizer-preset-question")
}

fn ask(ctx: &mut Context, kind: Kind, ask: Ask, name: &str) {
    let question_now = Question {
        kind,
        ask,
        name: name.into(),
        fresh: true,
    };
    ctx.set(question(), Some(question_now));
}

impl GlassApp {
    fn preset(&self, message: PresetMsg) {
        self.send(Message::Sound(SoundMsg::Preset(message)));
    }

    /// The menu of the presets, what can be done with them, and the way back
    /// after loading one.
    pub(super) fn preset_rows(&mut self, ui: &mut Ui, app: &App, audio: &AudioConfig, kind: Kind) {
        let presets = &app.sound.presets;
        let late_night =
            kind == Kind::Bands && audio.equalizer_preset == EqualizerPreset::LateNight;
        let own = presets.current(audio, kind);
        let known = match kind {
            Kind::Bands => super::equalizer::presets(),
            Kind::Filters => Vec::new(),
        };
        let built_in = known.iter().position(|(_, gains, mode)| match own {
            Some(_) => false,
            None if late_night => *mode,
            None => !mode && *gains == audio.equalizer,
        });
        let label = own
            .or(built_in.map(|index| tr(known[index].0)))
            .unwrap_or(tr("Custom"));
        let text = match kind {
            Kind::Bands if late_night => tr("Late Night is a mode of its own, and can't be saved."),
            Kind::Bands => tr("Save the bands and the preamp to find them here again."),
            Kind::Filters => tr("Save the filters and the preamp to find them here again."),
        };
        let wide = MENU + SAVE + MORE + GAP * 2.0;
        row(ui, tr("Preset"), text, wide, |ui, width| {
            let start = ui.next_pos();
            let menu = width - SAVE - MORE - GAP * 2.0;
            let mut chosen = None;
            ui.in_rect("menu", rect(start.x, start.y, menu, 32.0), |ui| {
                chosen = self.preset_menu(ui, label, audio, kind, own, &known, built_in);
            });
            if let Some(message) = chosen {
                self.preset(message);
            }
            let at = rect(start.x + menu + GAP, start.y, SAVE, 32.0);
            let save = ui.in_rect("save", at, |ui| {
                ui.add_enabled(can_save(audio, kind), |ui| {
                    ui.add(Button::new(tr("Save")).width(SAVE)).clicked()
                })
            });
            if save {
                let name = presets.last(audio, kind).unwrap_or_default();
                ask(ui.ctx, kind, Ask::Name(None), name);
            }
            let at = rect(start.x + width - MORE, start.y, MORE, 32.0);
            ui.in_rect("more", at, |ui| {
                ui.add_enabled(own.is_some(), |ui| {
                    let name = own.unwrap_or_default();
                    let mut chosen = None;
                    let more = MenuButton::new("").icon(Icon::Ellipsis).show(ui, |ui| {
                        if ui
                            .add(MenuItem::new(tr("Rename")).icon(Icon::Pencil))
                            .clicked()
                        {
                            chosen = Some(Ask::Name(Some(name.into())));
                        }
                        let delete = MenuItem::new(tr("Delete")).icon(Icon::Trash);
                        if ui.add(delete.destructive()).clicked() {
                            chosen = Some(Ask::Delete);
                        }
                    });
                    ui.ctx.access_label(more.id, tr("Rename or delete"));
                    if let Some(chosen) = chosen {
                        ui.ctx.set_popup(more.id, false);
                        ask(ui.ctx, kind, chosen, name);
                    }
                });
            });
        });
        if presets.can_undo(kind) {
            let text = tr("Brings back the equalizer from before the last preset or profile.");
            if button(ui, tr("Previous Equalizer"), text, tr("Undo")) {
                self.preset(PresetMsg::Undo(kind));
            }
        }
    }

    /// The saved presets first, then the ones that come with the app.
    #[allow(clippy::too_many_arguments)]
    fn preset_menu(
        &self,
        ui: &mut Ui,
        label: &str,
        audio: &AudioConfig,
        kind: Kind,
        own: Option<&str>,
        known: &[(&'static str, am_audio::tone::Gains, bool)],
        built_in: Option<usize>,
    ) -> Option<PresetMsg> {
        let mut chosen = None;
        let width = ui.available_width();
        // A menu doesn't scroll by itself, and this one can be long.
        let tall = (ui.ctx.screen.height() - 60.0).max(120.0);
        let menu = MenuButton::new(label)
            .chevron()
            .min_width(width)
            .menu_width(width.max(230.0))
            .show(ui, |ui| {
                let list = ScrollArea::new().id("equalizer-presets").max_height(tall);
                list.show(ui, |ui| {
                    let saved = names(audio, kind);
                    if saved.is_empty() && known.is_empty() {
                        ui.secondary(tr("No saved presets yet"));
                    }
                    for name in &saved {
                        let id = ui.make_id(("saved", *name));
                        let item = MenuItem::new(name).checked(own == Some(*name));
                        if ui.scope_id(id, |ui| ui.add(item)).0.clicked() {
                            chosen = Some(PresetMsg::Load(kind, (*name).into()));
                        }
                    }
                    if !saved.is_empty() && !known.is_empty() {
                        ui.separator();
                    }
                    for (index, (name, gains, mode)) in known.iter().enumerate() {
                        let id = ui.make_id(("built-in", *name));
                        let item = MenuItem::new(tr(name)).checked(built_in == Some(index));
                        if ui.scope_id(id, |ui| ui.add(item)).0.clicked() {
                            chosen = Some(if *mode {
                                PresetMsg::LateNight
                            } else {
                                PresetMsg::BuiltIn(*gains)
                            });
                        }
                    }
                });
            });
        let name = format!("{}, {label}", tr("Preset"));
        ui.ctx.access_label(menu.id, name);
        if chosen.is_some() {
            ui.ctx.set_popup(menu.id, false);
        }
        chosen
    }

    pub(super) fn copy_row(&mut self, ui: &mut Ui, audio: &AudioConfig) {
        // Filters can't do what this mode does.
        if audio.equalizer_preset == EqualizerPreset::LateNight {
            return;
        }
        let text = tr("Turns the ten bands into filters that sound the same.");
        if button(ui, tr("Copy to Professional"), text, tr("Copy")) {
            let there = &audio.equalizer_points;
            if there.is_empty() || *there == Curve::Bands(audio.equalizer).as_points() {
                self.preset(PresetMsg::CopyBands);
            } else {
                ask(ui.ctx, Kind::Bands, Ask::CopyBands, "");
            }
        }
    }

    /// Elsewhere there is Copy.
    pub(super) fn export_row(&mut self, ui: &mut Ui) {
        if !crate::local_editor::SAVES {
            return;
        }
        let text = tr("Saves the preamp and the filters as a text file, which Import can read.");
        if button(ui, tr("Export Profile"), text, tr("Export")) {
            self.preset(PresetMsg::Export);
        }
    }

    /// Returns true while a question is open, so global shortcuts stay inactive.
    pub(super) fn draw_preset_question(&mut self, ctx: &mut Context, app: &App) -> bool {
        let Some(mut now) = ctx.get::<Option<Question>>(question()) else {
            return false;
        };
        let next = match now.ask.clone() {
            Ask::Name(from) => self.ask_preset_name(ctx, app, &mut now, from),
            Ask::Replace(from) => {
                let title = fill("Replace “{0}”?", &[&now.name.trim()]);
                let text = tr("There is already a preset with this name.");
                let id = Id::new("replace-equalizer-preset");
                match form::confirm(ctx, id, &title, text, tr("Replace")) {
                    Some(true) => {
                        self.name_preset(&now, from, true);
                        None
                    }
                    // Back to the name.
                    Some(false) => Some(Question {
                        ask: Ask::Name(from),
                        fresh: true,
                        ..now
                    }),
                    None => Some(now),
                }
            }
            Ask::Delete => {
                let title = fill("Delete “{0}”?", &[&now.name]);
                let text = tr("The equalizer stays as it is now.");
                let id = Id::new("delete-equalizer-preset");
                let answer = form::confirm(ctx, id, &title, text, tr("Delete"));
                if answer == Some(true) {
                    self.preset(PresetMsg::Delete(now.kind, now.name.clone()));
                }
                answer.is_none().then_some(now)
            }
            Ask::CopyBands => {
                let title = tr("Replace the filters?");
                let text = tr("The bands take the place of the filters in Professional.");
                let id = Id::new("copy-equalizer-bands");
                let answer = form::confirm(ctx, id, title, text, tr("Replace"));
                if answer == Some(true) {
                    self.preset(PresetMsg::CopyBands);
                }
                answer.is_none().then_some(now)
            }
        };
        let open = next.is_some();
        ctx.set(question(), next);
        open
    }

    fn name_preset(&self, now: &Question, from: Option<String>, replace: bool) {
        let (kind, name) = (now.kind, now.name.clone());
        self.preset(match from {
            None => PresetMsg::Save {
                kind,
                name,
                replace,
            },
            Some(from) => PresetMsg::Rename {
                kind,
                from,
                to: name,
                replace,
            },
        });
    }

    /// The window with the field. Returns what to ask next, if anything.
    fn ask_preset_name(
        &mut self,
        ctx: &mut Context,
        app: &App,
        now: &mut Question,
        from: Option<String>,
    ) -> Option<Question> {
        let audio = app.config().audio;
        let (title, action) = match from {
            None => (tr("Save Preset"), tr("Save")),
            Some(_) => (tr("Rename Preset"), tr("Rename")),
        };
        let mut open = true;
        let (mut accepted, mut cancelled) = (false, false);
        let mut checked = Ok(());
        let width = 360.0_f32.min(ctx.screen.width() - 24.0);
        modal(
            ctx,
            Id::new("name-equalizer-preset"),
            &mut open,
            width,
            |ui| {
                ui.subheading(title);
                let field = form::field(ui, "", &mut now.name, tr("Name"));
                ui.ctx.access_label(field.id, tr("Name"));
                // The menu it was opened from keeps the focus until it is gone.
                now.fresh &= !field.focused;
                if now.fresh {
                    TextEdit::select_all(ui.ctx, field.id);
                }
                self.text_editing |= field.focused;
                let entered = field.focused && ui.ctx.input.take_key(Key::Enter);
                checked = check(&audio, now.kind, &now.name, from.as_deref());
                // A name that is taken is asked about afterwards.
                let ready = matches!(checked, Ok(()) | Err(Refusal::Taken))
                    && from.as_deref() != Some(now.name.trim());
                match checked {
                    Err(Refusal::NoName) | Ok(()) => {}
                    Err(refusal) => {
                        ui.secondary(&refusal.text());
                    }
                }
                ui.space(4.0);
                let width = ui.available_width();
                let pressed = ui.add_enabled(ready, |ui| {
                    let button = Button::new(action).kind(ButtonKind::Prominent).width(width);
                    ui.add(button).clicked()
                });
                accepted = ready && (pressed || entered);
                if ui.add(Button::new(tr("Cancel")).width(width)).clicked() {
                    cancelled = true;
                }
            },
        );
        if !accepted {
            return (open && !cancelled).then(|| now.clone());
        }
        if checked == Err(Refusal::Taken) {
            return Some(Question {
                ask: Ask::Replace(from),
                ..now.clone()
            });
        }
        self.name_preset(now, from, false);
        None
    }
}

#[cfg(test)]
mod tests;
