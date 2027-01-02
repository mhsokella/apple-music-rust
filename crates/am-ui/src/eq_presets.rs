//! The equalizers the user saved: ten bands, or the filters of Professional.
//! Each kind has its own list, and loading one can be undone.

use am_audio::tone::{Curve, Gains};
use am_config::{AudioConfig, EqualizerPreset};
use am_core::equalizer::{Point, Profile, SavedBands, SavedFilters, MOST_POINTS, MOST_PRESETS};
use rust_glass::icon::Icon;

use crate::lang::{fill, tr};
use crate::song_sound::SoundMsg;
use crate::track_sync::EQUALIZERS;
use crate::{local_editor, App, Message, Task};

/// Letters of a name, at most.
const LONGEST: usize = 40;
/// How many times loading can be undone.
const MOST_UNDOS: usize = 20;

/// The two lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bands,
    /// The ones of Professional.
    Filters,
}

#[derive(Debug, Clone)]
pub enum PresetMsg {
    /// One that comes with the app. It leaves the preamp alone.
    BuiltIn(Gains),
    LateNight,
    Load(Kind, String),
    /// Keeps what is heard now. An existing name needs `replace`.
    Save {
        kind: Kind,
        name: String,
        replace: bool,
    },
    Rename {
        kind: Kind,
        from: String,
        to: String,
        replace: bool,
    },
    Delete(Kind, String),
    /// Turns the ten bands into the filters of Professional.
    CopyBands,
    Undo(Kind),
    Export,
    /// Whether the file was written, unless none was chosen.
    Exported(Option<Result<(), String>>),
}

/// Why a preset can't have a name, or can't be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    NoName,
    /// Another preset of the same list has it.
    Taken,
    /// It is the name of one that comes with the app.
    BuiltIn,
    Full,
    /// There is a mode or nothing at all where the values should be.
    NothingToSave,
}

impl Refusal {
    pub(crate) fn text(self) -> String {
        match self {
            Self::NoName => tr("Choose a different name.").into(),
            Self::Taken => tr("There is already a preset with this name.").into(),
            Self::BuiltIn => tr("A built-in preset has this name. Choose another.").into(),
            Self::Full => fill(
                "You can keep {0} presets here. Delete one to save another.",
                &[&MOST_PRESETS],
            ),
            Self::NothingToSave => tr("There is nothing to save here.").into(),
        }
    }
}

/// What loading took the place of.
#[derive(Debug, Clone, PartialEq)]
struct Before {
    on: bool,
    expert: bool,
    mode: EqualizerPreset,
    preamp: f32,
    values: Values,
}

/// Only those of the kind that was loaded: the others may change meanwhile.
#[derive(Debug, Clone, PartialEq)]
enum Values {
    Bands(Gains),
    Filters(Vec<Point>),
}

impl Before {
    fn of(audio: &AudioConfig, kind: Kind) -> Self {
        Self {
            on: audio.equalizer_on,
            expert: audio.equalizer_expert,
            mode: audio.equalizer_preset,
            preamp: audio.preamp,
            values: match kind {
                Kind::Bands => Values::Bands(audio.equalizer),
                Kind::Filters => Values::Filters(audio.equalizer_points.clone()),
            },
        }
    }

    fn restore(self, audio: &mut AudioConfig) {
        audio.equalizer_on = self.on;
        audio.equalizer_expert = self.expert;
        audio.equalizer_preset = self.mode;
        audio.preamp = self.preamp;
        match self.values {
            Values::Bands(gains) => audio.equalizer = gains,
            Values::Filters(points) => audio.equalizer_points = points,
        }
    }
}

/// What is remembered while the app is open, for each [`Kind`].
#[derive(Default)]
pub(crate) struct Presets {
    /// The last one loaded or saved: two can have the same values.
    last: [String; 2],
    undo: [Vec<Before>; 2],
}

impl Presets {
    pub(crate) fn can_undo(&self, kind: Kind) -> bool {
        !self.undo[kind as usize].is_empty()
    }

    /// The name of the last one, if it is still there: a change to it is
    /// probably saved over it.
    pub(crate) fn last<'a>(&self, audio: &'a AudioConfig, kind: Kind) -> Option<&'a str> {
        let last = &self.last[kind as usize];
        names(audio, kind).into_iter().find(|name| name == last)
    }

    /// The saved preset with the values of now.
    pub(crate) fn current<'a>(&self, audio: &'a AudioConfig, kind: Kind) -> Option<&'a str> {
        let same: Vec<&str> = match kind {
            Kind::Bands if audio.equalizer_preset == EqualizerPreset::LateNight => Vec::new(),
            Kind::Bands => {
                let all = audio.band_presets.iter();
                all.filter(|own| own.gains == audio.equalizer && own.preamp == audio.preamp)
                    .map(|own| own.name.as_str())
                    .collect()
            }
            Kind::Filters => {
                let all = audio.filter_presets.iter();
                all.filter(|own| own.points == audio.equalizer_points && own.preamp == audio.preamp)
                    .map(|own| own.name.as_str())
                    .collect()
            }
        };
        let last = same.iter().find(|name| **name == self.last[kind as usize]);
        last.or(same.first()).copied()
    }
}

/// The saved presets of one kind, in their order.
pub(crate) fn names(audio: &AudioConfig, kind: Kind) -> Vec<&str> {
    match kind {
        Kind::Bands => audio.band_presets.iter().map(|p| p.name.as_str()).collect(),
        Kind::Filters => {
            let all = audio.filter_presets.iter();
            all.map(|p| p.name.as_str()).collect()
        }
    }
}

/// Whether there is something that can be saved.
pub(crate) fn can_save(audio: &AudioConfig, kind: Kind) -> bool {
    match kind {
        // A mode that works on the sound, not gains.
        Kind::Bands => audio.equalizer_preset != EqualizerPreset::LateNight,
        Kind::Filters => !audio.equalizer_points.is_empty(),
    }
}

/// A name without the spaces around it, and not too long.
fn tidy(name: &str) -> String {
    let name: String = name.trim().chars().take(LONGEST).collect();
    name.trim_end().into()
}

fn same(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// Whether a preset can be called `name`. `renamed` is the one that has
/// another name now.
pub(crate) fn check(
    audio: &AudioConfig,
    kind: Kind,
    name: &str,
    renamed: Option<&str>,
) -> Result<(), Refusal> {
    let name = tidy(name);
    if name.is_empty() {
        return Err(Refusal::NoName);
    }
    if kind == Kind::Bands {
        // The ones that come with the app are shown in the same menu.
        let known = EQUALIZERS.iter().filter(|entry| !entry.1.is_empty());
        let mut known = known.map(|entry| entry.0).chain(["Late Night"]);
        if known.any(|known| same(known, &name) || same(tr(known), &name)) {
            return Err(Refusal::BuiltIn);
        }
    }
    let all = names(audio, kind);
    if all
        .iter()
        .any(|known| same(known, &name) && renamed != Some(*known))
    {
        return Err(Refusal::Taken);
    }
    if renamed.is_none() && all.len() >= MOST_PRESETS {
        return Err(Refusal::Full);
    }
    Ok(())
}

/// A preset of either list.
trait Named {
    fn name(&self) -> &str;
    fn call(&mut self, name: &str);
}

impl Named for SavedBands {
    fn name(&self) -> &str {
        &self.name
    }

    fn call(&mut self, name: &str) {
        self.name = name.into();
    }
}

impl Named for SavedFilters {
    fn name(&self) -> &str {
        &self.name
    }

    fn call(&mut self, name: &str) {
        self.name = name.into();
    }
}

/// Puts `new` in the place of the one with its name, or at the end.
fn put<T: Named>(all: &mut Vec<T>, new: T) {
    match all.iter_mut().find(|own| same(own.name(), new.name())) {
        Some(own) => *own = new,
        None => all.push(new),
    }
}

/// Gives a preset the name `to`, in the place of another that has it.
fn rename<T: Named>(all: &mut Vec<T>, from: &str, to: &str) {
    if !all.iter().any(|own| own.name() == from) {
        return;
    }
    all.retain(|own| own.name() == from || !same(own.name(), to));
    if let Some(own) = all.iter_mut().find(|own| own.name() == from) {
        own.call(to);
    }
}

fn delete<T: Named>(all: &mut Vec<T>, name: &str) {
    all.retain(|own| own.name() != name);
}

/// A file name every system accepts.
fn file_name(name: &str) -> String {
    let allowed = |c: char| {
        if c.is_control() || "<>:\"/\\|?*".contains(c) {
            '_'
        } else {
            c
        }
    };
    let name: String = name.chars().map(allowed).collect();
    format!("{}.txt", name.trim_start_matches('.'))
}

/// The filters of now as the text other programs read.
fn exported(audio: &AudioConfig) -> String {
    let profile = Profile {
        preamp: audio.preamp,
        points: audio.equalizer_points.clone(),
        skipped: 0,
    };
    profile.write()
}

impl App {
    /// Uses these filters in Professional. What they take the place of comes
    /// back with [`PresetMsg::Undo`].
    pub(crate) fn apply_filters(&mut self, preamp: f32, points: Vec<Point>) {
        self.load(Kind::Filters, |audio| {
            audio.preamp = sane_preamp(preamp);
            audio.equalizer_points = sane_points(points);
            audio.equalizer_preset = EqualizerPreset::None;
            audio.equalizer_expert = true;
        });
    }

    /// Saves these filters as a preset of Professional, whatever is heard now.
    /// Without `replace` a preset that has the name already is left alone.
    pub(crate) fn save_filters(
        &mut self,
        name: &str,
        preamp: f32,
        points: Vec<Point>,
        replace: bool,
    ) -> Result<(), Refusal> {
        let audio = &mut self.services.config.lock().audio;
        allowed(check(audio, Kind::Filters, name, None), replace)?;
        let new = SavedFilters {
            name: tidy(name),
            preamp: sane_preamp(preamp),
            points: sane_points(points),
        };
        put(&mut audio.filter_presets, new);
        Ok(())
    }

    fn save_bands(&mut self, name: &str, replace: bool) -> Result<(), Refusal> {
        let audio = &mut self.services.config.lock().audio;
        allowed(check(audio, Kind::Bands, name, None), replace)?;
        let new = SavedBands {
            name: tidy(name),
            preamp: audio.preamp,
            gains: audio.equalizer,
        };
        put(&mut audio.band_presets, new);
        Ok(())
    }

    /// Changes the equalizer and turns it on. What it was can come back.
    fn load(&mut self, kind: Kind, change: impl FnOnce(&mut AudioConfig)) {
        let before = self.config().audio;
        {
            let audio = &mut self.services.config.lock().audio;
            change(audio);
            audio.equalizer_on = true;
        }
        self.remember(kind, &before);
        self.services.engine.set_tone(self.tone());
    }

    /// Keeps what the equalizer was `before`, if it is no longer that.
    fn remember(&mut self, kind: Kind, before: &AudioConfig) {
        let before = Before::of(before, kind);
        if before == Before::of(&self.services.config.lock().audio, kind) {
            return;
        }
        let undo = &mut self.sound.presets.undo[kind as usize];
        if undo.len() == MOST_UNDOS {
            undo.remove(0);
        }
        undo.push(before);
    }

    /// The bands as the app itself changes them, with a way back.
    fn load_built_in(&mut self, message: SoundMsg) -> Result<(), Refusal> {
        let before = self.config().audio;
        drop(self.update_sound(message));
        self.remember(Kind::Bands, &before);
        Ok(())
    }

    fn load_preset(&mut self, kind: Kind, name: String) {
        let audio = self.config().audio;
        match kind {
            Kind::Bands => {
                let Some(own) = audio.band_presets.into_iter().find(|p| p.name == name) else {
                    return;
                };
                self.load(kind, |audio| {
                    audio.preamp = sane_preamp(own.preamp);
                    audio.equalizer = own.gains;
                    audio.equalizer_preset = EqualizerPreset::None;
                    audio.equalizer_expert = false;
                });
            }
            Kind::Filters => {
                let Some(own) = audio.filter_presets.into_iter().find(|p| p.name == name) else {
                    return;
                };
                self.apply_filters(own.preamp, own.points);
            }
        }
        self.sound.presets.last[kind as usize] = name;
    }

    fn save_preset(&mut self, kind: Kind, name: &str, replace: bool) -> Result<(), Refusal> {
        let audio = self.config().audio;
        if !can_save(&audio, kind) {
            return Err(Refusal::NothingToSave);
        }
        match kind {
            Kind::Bands => self.save_bands(name, replace)?,
            Kind::Filters => {
                self.save_filters(name, audio.preamp, audio.equalizer_points, replace)?
            }
        }
        self.sound.presets.last[kind as usize] = tidy(name);
        Ok(())
    }

    fn rename_preset(
        &mut self,
        kind: Kind,
        from: &str,
        to: &str,
        replace: bool,
    ) -> Result<(), Refusal> {
        let name = tidy(to);
        {
            let audio = &mut self.services.config.lock().audio;
            allowed(check(audio, kind, to, Some(from)), replace)?;
            match kind {
                Kind::Bands => rename(&mut audio.band_presets, from, &name),
                Kind::Filters => rename(&mut audio.filter_presets, from, &name),
            }
        }
        let last = &mut self.sound.presets.last[kind as usize];
        if last == from {
            *last = name;
        }
        Ok(())
    }

    pub(crate) fn update_presets(&mut self, message: PresetMsg) -> Task<Message> {
        let done = match message {
            PresetMsg::BuiltIn(gains) => self.load_built_in(SoundMsg::Equalizer(gains)),
            PresetMsg::LateNight => self.load_built_in(SoundMsg::LateNight),
            PresetMsg::Load(kind, name) => {
                self.load_preset(kind, name);
                Ok(())
            }
            PresetMsg::Save {
                kind,
                name,
                replace,
            } => self.save_preset(kind, &name, replace),
            PresetMsg::Rename {
                kind,
                from,
                to,
                replace,
            } => self.rename_preset(kind, &from, &to, replace),
            PresetMsg::Delete(kind, name) => {
                let audio = &mut self.services.config.lock().audio;
                match kind {
                    Kind::Bands => delete(&mut audio.band_presets, &name),
                    Kind::Filters => delete(&mut audio.filter_presets, &name),
                }
                Ok(())
            }
            PresetMsg::CopyBands => {
                let audio = self.config().audio;
                // Filters can't do what this mode does.
                if audio.equalizer_preset != EqualizerPreset::LateNight {
                    let points = Curve::Bands(audio.equalizer).as_points();
                    self.apply_filters(audio.preamp, points);
                }
                Ok(())
            }
            PresetMsg::Undo(kind) => {
                if let Some(before) = self.sound.presets.undo[kind as usize].pop() {
                    before.restore(&mut self.services.config.lock().audio);
                    self.services.engine.set_tone(self.tone());
                }
                Ok(())
            }
            PresetMsg::Export => {
                let audio = self.config().audio;
                let name = self.sound.presets.current(&audio, Kind::Filters);
                let name = file_name(name.unwrap_or(tr("Equalizer")));
                let text = exported(&audio);
                let write = async move {
                    let title = tr("Export Profile");
                    let path = local_editor::save(title, name, "txt").await?;
                    Some(std::fs::write(path, text).map_err(|error| error.to_string()))
                };
                return Task::perform(write, |done| {
                    Message::Sound(SoundMsg::Preset(PresetMsg::Exported(done)))
                });
            }
            PresetMsg::Exported(done) => {
                match done {
                    Some(Ok(())) => self.notify(Icon::Check, tr("Profile exported")),
                    Some(Err(error)) => {
                        self.notify(Icon::Warning, fill("Profile not exported: {0}", &[&error]));
                    }
                    None => {}
                }
                Ok(())
            }
        };
        if let Err(refusal) = done {
            self.notify(Icon::Warning, refusal.text());
        }
        Task::none()
    }
}

/// A name that is taken is allowed when it was asked whether to replace it.
fn allowed(checked: Result<(), Refusal>, replace: bool) -> Result<(), Refusal> {
    match checked {
        Err(Refusal::Taken) if replace => Ok(()),
        checked => checked,
    }
}

fn sane_preamp(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(-Point::GAIN, Point::GAIN)
    } else {
        0.0
    }
}

fn sane_points(points: Vec<Point>) -> Vec<Point> {
    let all = points.into_iter().take(MOST_POINTS);
    all.map(Point::sane).collect()
}

#[cfg(test)]
mod tests;
