//! The equalizer of the Settings page: ten bands to drag up and down, or
//! filters to move freely on their curve.

use am_audio::tone::{preset, Curve, Gains, BANDS, FREQUENCIES, MOST};
use am_core::equalizer::{Point, PointKind, Profile, MOST_POINTS};
use rust_glass::input::Key;
use rust_glass::prelude::*;

use super::settings::{choice, group, row, switch};
use super::GlassApp;
use crate::eq_presets::Kind;
use crate::lang::{fill, tr};
use crate::song_sound::SoundMsg;
use crate::track_sync::EQUALIZERS;
use crate::{widgets, Message};

const HEIGHT: f32 = 212.0;
const KNOB: f32 = 16.0;
/// The curve of the filters, and the gain at its top.
const GRAPH: f32 = 264.0;
const TOP: f32 = 18.0;
/// The curve is drawn for this many samples a second.
const RATE: u32 = 48_000;
/// A press that moves less than this, in points of the screen, only chooses a filter.
const SLOP: f32 = 4.0;

/// "64" and "16k".
fn hertz(frequency: f32) -> String {
    if frequency < 1_000.0 {
        format!("{frequency:.0}")
    } else {
        format!("{:.0}k", frequency / 1_000.0)
    }
}

/// "+3" and "−4.5".
fn decibels(gain: f32) -> String {
    let size = (gain.abs() * 10.0).round() / 10.0;
    let sign = match gain {
        _ if size == 0.0 => "",
        gain if gain < 0.0 => "−",
        _ => "+",
    };
    format!("{sign}{size}")
}

/// The built-in presets shown in Settings, inserting Late Night between Latin and Lounge
/// without disturbing `track_sync::EQUALIZERS` indices used by cloud `aseq` tags.
pub(super) fn presets() -> Vec<(&'static str, Gains, bool)> {
    let mut list = Vec::with_capacity(EQUALIZERS.len());
    for (name, native) in EQUALIZERS.iter() {
        let Some(gains) = preset(native) else {
            continue;
        };
        list.push((*name, gains, false));
        if *name == "Latin" {
            list.push(("Late Night", [0.0; BANDS], true));
        }
    }
    list
}

impl GlassApp {
    /// `held` is how much the limiter is lowering the sound, in dB.
    pub(super) fn sound_settings(
        &mut self,
        ui: &mut Ui,
        app: &crate::App,
        config: &am_config::Config,
        held: f32,
    ) {
        group(ui, tr("Sound|section"), |ui| {
            let text = tr(
                "Loud songs are turned down and quiet ones up, so you can leave the \
                 volume alone. It uses Apple's own measure of each song.",
            );
            if switch(ui, tr("Even volume"), text, config.audio.even_volume) {
                self.send(Message::Sound(SoundMsg::ToggleEven));
            }
            self.mono_audio_switch(ui, config.audio.mono_audio);
            let text = tr(
                "Experimental. Picks a preset from the genre of each song. Songs with an \
                 equalizer of their own keep it.",
            );
            let by_genre = config.audio.genre_equalizer;
            if switch(ui, tr("Equalizer by Genre"), text, by_genre) {
                self.send(Message::Sound(SoundMsg::ToggleGenreEqualizer));
            }
            let on = config.audio.equalizer_on;
            let text = tr("Heard at once. Songs with an equalizer of their own keep it.");
            if switch(ui, tr("Equalizer"), text, on) {
                self.send(Message::Sound(SoundMsg::ToggleEqualizer));
            }
            if !on {
                return;
            }
            let expert = config.audio.equalizer_expert;
            let text =
                tr("The bands are simple. Professional has free filters, like the one in studios.");
            let kinds = [tr("10 bands"), tr("Professional")];
            let title = tr("Equalizer type");
            if let Some(index) = choice(ui, title, text, usize::from(expert), &kinds) {
                self.send(Message::Sound(SoundMsg::Expert(index == 1)));
            }
            if expert {
                self.preset_rows(ui, app, &config.audio, Kind::Filters);
                self.filters(ui, &config.audio, held);
                self.export_row(ui);
                self.preamp(ui, &config.audio);
                return;
            }
            let gains = config.audio.equalizer;
            self.preset_rows(ui, app, &config.audio, Kind::Bands);
            if let Some(gains) = bands(ui, &gains, held) {
                self.send(Message::Sound(SoundMsg::Equalizer(gains)));
            }
            self.preamp(ui, &config.audio);
            self.copy_row(ui, &config.audio);
        });
    }

    fn mono_audio_switch(&mut self, ui: &mut Ui, enabled: bool) {
        let text = tr("Combines left and right channels into the same sound. \
             Skipped in Bit-perfect mode.");
        if switch(ui, tr("Mono Audio"), text, enabled) {
            self.send(Message::Sound(SoundMsg::ToggleMonoAudio));
        }
    }

    fn preamp(&mut self, ui: &mut Ui, audio: &am_config::AudioConfig) {
        let text = tr("Raises or lowers everything before the equalizer.");
        let moved = row(ui, tr("Preamp"), text, 240.0, |ui, width| {
            let mut gain = audio.preamp;
            let start = ui.next_pos();
            let place = rect(start.x, start.y, width - 64.0, 32.0);
            let moved = ui.in_rect("preamp", place, |ui| {
                let slider = Slider::new(&mut gain, -MOST..=MOST)
                    .key_step(0.5)
                    .width(width - 64.0);
                ui.add(slider).changed()
            });
            // The middle is easy to find again.
            let gain = if gain.abs() < 0.4 {
                0.0
            } else {
                (gain * 2.0).round() / 2.0
            };
            let ink = ui.surface.text_color();
            let label = format!("{} dB", decibels(gain));
            let label = ui.layout_text(&label, &TextStyle::new(14.0));
            let x = start.x + width - label.size.x;
            let at = vec2(x, start.y + (32.0 - label.size.y) * 0.5);
            ui.painter().text(at, &label, ink);
            (moved && gain != audio.preamp).then_some(gain)
        });
        if let Some(gain) = moved {
            self.send(Message::Sound(SoundMsg::Preamp(gain)));
        }
        let text = tr(
            "Lowers all the music by as much as the equalizer raises it. When off, the \
             music stays loud and a limiter holds only the peaks that go too far.",
        );
        if switch(ui, tr("Make room for peaks"), text, audio.preamp_fit) {
            self.send(Message::Sound(SoundMsg::ToggleFit));
        }
    }

    /// The curve, and the filter chosen on it.
    fn filters(&mut self, ui: &mut Ui, audio: &am_config::AudioConfig, held: f32) {
        let mut points = audio.equalizer_points.clone();
        let key = ui.make_id("equalizer-chosen");
        let last = points.len().saturating_sub(1);
        let mut chosen = ui.ctx.get::<usize>(key).min(last);
        graph(ui, &mut points, &mut chosen, held);
        let add = filter_row(ui, &mut points, &mut chosen);
        if let Some(point) = points.get_mut(chosen) {
            let text = tr("Drag the numbers to change them.");
            row(
                ui,
                tr("Frequency, gain and width"),
                text,
                270.0,
                |ui, width| {
                    columns(ui, width, 3, |ui, column, _| {
                        let (value, range, speed, decimals, suffix) = match column {
                            0 => {
                                // As fast at 50 Hz as at 5 000.
                                let speed = (point.frequency * 0.006).max(0.2);
                                (&mut point.frequency, Point::FREQUENCIES, speed, 0, " Hz")
                            }
                            1 if !point.kind.has_gain() => return,
                            1 => (&mut point.gain, (-Point::GAIN, Point::GAIN), 0.05, 1, " dB"),
                            _ => {
                                let speed = (point.q * 0.01).max(0.002);
                                (&mut point.q, Point::QS, speed, 2, " Q")
                            }
                        };
                        let field = DragValue::new(value)
                            .range(range.0..=range.1)
                            .speed(speed)
                            .decimals(decimals)
                            .suffix(suffix);
                        ui.add(field);
                    });
                },
            );
            if switch(ui, tr("Filter on"), "", point.on) {
                point.on = !point.on;
            }
            if super::settings::button(ui, tr("Remove this filter"), "", tr("Delete")) {
                points.remove(chosen);
            }
        }
        if add {
            points.push(Point::default());
            chosen = points.len() - 1;
        }
        ui.ctx.set(key, chosen);
        if points != audio.equalizer_points {
            self.send(Message::Sound(SoundMsg::Points(points)));
        }
        let text = tr(
            "Uses the profiles of Equalizer APO, AutoEq and Peace: there is one for \
             almost every headphone.",
        );
        row(ui, tr("Profiles"), text, 290.0, |ui, width| {
            columns(ui, width, 3, |ui, column, width| {
                let label = [tr("Import"), tr("Paste"), tr("Copy")][column];
                if !ui.add(Button::new(label).width(width)).clicked() {
                    return;
                }
                match column {
                    0 => self.send(Message::Sound(SoundMsg::Import)),
                    1 => self.send(Message::Sound(SoundMsg::Paste)),
                    _ => {
                        let profile = Profile {
                            preamp: audio.preamp,
                            points: audio.equalizer_points.clone(),
                            skipped: 0,
                        };
                        ui.ctx.copy_text(profile.write());
                        ui.ctx.toast(Some(Icon::Check), tr("Profile copied"));
                    }
                }
            });
        });
    }
}

/// The filter before or after `chosen` along the graph, from the last to the first again.
fn neighbour(points: &[Point], chosen: usize, forward: bool) -> usize {
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by(|a, b| points[*a].frequency.total_cmp(&points[*b].frequency));
    let Some(at) = order.iter().position(|index| *index == chosen) else {
        return chosen;
    };
    let step = if forward { 1 } else { order.len() - 1 };
    order[(at + step) % order.len()]
}

/// Which filter is chosen, buttons to choose another, and its kind. Returns whether to add one.
fn filter_row(ui: &mut Ui, points: &mut [Point], chosen: &mut usize) -> bool {
    /// The two buttons and the space after them.
    const STEPS: f32 = 72.0;
    let hint = tr("Drag the points. Double-click to add one, scroll to make it wider or narrower.");
    let title = fill("Filter {0} of {1}", &[&(*chosen + 1), &points.len()]);
    let title = if points.is_empty() { "" } else { &title };
    let full = points.len() >= MOST_POINTS;
    // The row is named after its title: ids of their own keep the focus on the buttons.
    let ids = [false, true].map(|forward| ui.make_id(("equalizer-step", forward)));
    row(ui, title, hint, 320.0 + STEPS, |ui, width| {
        let start = ui.next_pos();
        if !points.is_empty() {
            for (forward, icon, name) in [
                (false, Icon::ChevronLeft, tr("Previous filter")),
                (true, Icon::ChevronRight, tr("Next filter")),
            ] {
                let id = ids[usize::from(forward)];
                let at = rect(start.x + 32.0 * f32::from(forward), start.y, 32.0, 32.0);
                let response = ui.in_rect(("step", forward), at, |ui| {
                    ui.add_enabled(points.len() > 1, |ui| {
                        let ink = crate::song_tone::text(ui.surface.text_color());
                        let accent = std::mem::replace(&mut ui.ctx.theme.accent, ink);
                        let response = ui.add(Button::icon_only(icon).plain().id(id));
                        ui.ctx.theme.accent = accent;
                        response
                    })
                });
                ui.ctx.access_label(id, name);
                if response.hovered && !ui.ctx.input.touch {
                    tooltip(ui.ctx, id, at, name);
                }
                if response.clicked() {
                    *chosen = neighbour(points, *chosen, forward);
                }
            }
        }
        let mut add = false;
        let rest = rect(start.x + STEPS, start.y, width - STEPS, 32.0);
        ui.in_rect("kind", rest, |ui| {
            columns(ui, rest.width(), 2, |ui, column, width| match column {
                0 => {
                    let Some(point) = points.get_mut(*chosen) else {
                        return;
                    };
                    let names = PointKind::ALL.map(kind_name);
                    let on = PointKind::ALL.iter().position(|kind| *kind == point.kind);
                    let mut selected = on.unwrap_or_default();
                    if ComboBox::new(&mut selected, &names).width(width).show(ui) {
                        point.kind = PointKind::ALL[selected];
                    }
                }
                _ => {
                    let button = Button::new(tr("Add")).width(width);
                    add = ui.add(button).clicked() && !full;
                }
            });
        });
        add
    })
}

fn kind_name(kind: PointKind) -> &'static str {
    match kind {
        PointKind::Peak => tr("Bell"),
        PointKind::LowShelf => tr("Low shelf"),
        PointKind::HighShelf => tr("High shelf"),
        PointKind::LowPass => tr("Low pass"),
        PointKind::HighPass => tr("High pass"),
        PointKind::Notch => tr("Notch"),
    }
}

/// Splits the control of a row in equal parts.
fn columns(ui: &mut Ui, width: f32, count: usize, mut f: impl FnMut(&mut Ui, usize, f32)) {
    const GAP: f32 = 8.0;
    let start = ui.next_pos();
    let wide = (width - GAP * (count as f32 - 1.0)) / count as f32;
    for column in 0..count {
        let x = start.x + (wide + GAP) * column as f32;
        ui.in_rect(("part", column), rect(x, start.y, wide, 32.0), |ui| {
            f(ui, column, wide);
        });
    }
}

/// Draws a curve through `heights`, which are as far apart as `step`.
fn curve(ui: &mut Ui, left: f32, step: f32, heights: &[f32], middle: f32, color: Color) {
    let mut painter = ui.painter();
    for (index, pair) in heights.windows(2).enumerate() {
        let x = left + step * index as f32;
        let y = (pair[0] + pair[1]) * 0.5;
        let under = rect(x, y.min(middle), step, (y - middle).abs());
        painter.fill(under, 0.0, color.alpha(0.13));
    }
    for (index, pair) in heights.windows(2).enumerate() {
        let x = left + step * index as f32;
        painter.line(vec2(x, pair[0]), vec2(x + step, pair[1]), 2.0, color);
    }
}

/// Says when the limiter is working.
fn limiter(ui: &mut Ui, area: Rect, held: f32) {
    if held < 0.1 {
        return;
    }
    let text = fill("Limiter −{0} dB", &[&format!("{held:.1}")]);
    let wide = ui.layout_text(&text, &TextStyle::new(11.0)).size.x;
    let at = vec2(area.max.x - wide - 12.0, area.min.y + 4.0);
    let soft = ui.surface.secondary_color();
    widgets::text(ui, at, &text, 11.0, Weight::Medium, soft);
}

/// Where a frequency is, from 0 to 1, and back.
fn along(frequency: f32) -> f32 {
    let (least, most) = Point::FREQUENCIES;
    (frequency / least).ln() / (most / least).ln()
}

fn frequency_at(part: f32) -> f32 {
    let (least, most) = Point::FREQUENCIES;
    least * (most / least).powf(part.clamp(0.0, 1.0))
}

/// A point as it was when it was pressed, and where.
#[derive(Clone, Copy)]
struct Grab {
    pointer: Vec2,
    point: Point,
    moving: bool,
}

/// Where a point goes when it is dragged by `by` on a graph of `size`: its frequency and gain.
fn dragged(from: &Point, by: Vec2, size: Vec2) -> (f32, f32) {
    let (mut frequency, mut gain) = (from.frequency, from.gain);
    if by.x != 0.0 {
        frequency = frequency_at(along(frequency) + by.x / size.x).round();
    }
    if by.y != 0.0 {
        // A gain from a profile can be past the top.
        let most = TOP.max(gain.abs());
        gain = (gain - by.y / (size.y * 0.5) * TOP).clamp(-most, most);
        gain = (gain * 10.0).round() / 10.0;
        if gain.abs() < 0.4 {
            gain = 0.0;
        }
    }
    (frequency, gain)
}

/// The curve of the filters, with a point for each to drag.
fn graph(ui: &mut Ui, points: &mut Vec<Point>, chosen: &mut usize, held: f32) {
    const STEPS: usize = 144;
    let area = ui.allocate(vec2(ui.available_width(), GRAPH));
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    let accent = crate::song_tone::accent(crate::theme::colors::SYSTEM_BLUE);
    let inside = rect(
        area.min.x + 40.0,
        area.min.y + 20.0,
        area.width() - 60.0,
        area.height() - 46.0,
    );
    let middle = inside.center().y;
    let height = |gain: f32| middle - gain.clamp(-TOP, TOP) / TOP * inside.height() * 0.5;
    for gain in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        let line = rect(inside.min.x, height(gain), inside.width(), 1.0);
        let strong = if gain == 0.0 { 0.18 } else { 0.07 };
        ui.painter().fill(line, 0.0, ink.alpha(strong));
        let at = vec2(area.min.x + 12.0, height(gain) - 7.0);
        widgets::text(ui, at, &decibels(gain), 10.5, Weight::Regular, soft);
    }
    for frequency in [
        50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0,
    ] {
        let x = inside.min.x + along(frequency) * inside.width();
        let line = rect(x, inside.min.y, 1.0, inside.height());
        ui.painter().fill(line, 0.0, ink.alpha(0.07));
        let text = hertz(frequency);
        let wide = ui.layout_text(&text, &TextStyle::new(10.5)).size.x;
        let at = vec2(x - wide * 0.5, inside.max.y + 6.0);
        widgets::text(ui, at, &text, 10.5, Weight::Regular, soft);
    }

    // Under the points, so that they are pressed first.
    let floor = ui.make_id("equalizer-graph");
    let response = ui.interact(floor, inside, Sense::Click);
    let place = |pointer: Vec2| {
        let part = (pointer.x - inside.min.x) / inside.width();
        let gain = (middle - pointer.y) / (inside.height() * 0.5) * TOP;
        (
            frequency_at(part).round(),
            (gain.clamp(-TOP, TOP) * 10.0).round() / 10.0,
        )
    };
    let mut new = None;
    if response.double_clicked && points.len() < MOST_POINTS {
        new = response.pointer.map(place);
    }
    let layer = ui.layer;
    let (grabbed, focus) = (ui.make_id("equalizer-grab"), ui.make_id("equalizer-focus"));
    let focused_before = ui.ctx.get::<Option<Id>>(focus);
    for (index, point) in points.iter_mut().enumerate() {
        let shown = if point.kind.has_gain() {
            point.gain
        } else {
            0.0
        };
        let center = vec2(
            inside.min.x + along(point.frequency) * inside.width(),
            height(shown),
        );
        let id = ui.make_id(("equalizer-point", index));
        let spot = Rect::from_center_size(center, vec2(28.0, 28.0));
        let response = ui.interact(id, spot, Sense::Drag);
        ui.ctx.focusable(id);
        let name = fill("Filter {0}", &[&(index + 1)]);
        ui.ctx.access_label(id, &name);
        if response.hovered || response.held {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        // Only when the focus arrives: it can stay here while another filter is chosen.
        if response.pressed || (response.focused && focused_before != Some(id)) {
            *chosen = index;
        }
        if let Some(pointer) = response.pointer.filter(|_| response.held) {
            let fresh = Grab {
                pointer,
                point: *point,
                moving: false,
            };
            let known = ui.ctx.try_get::<Grab>(grabbed);
            let mut grab = known.filter(|_| !response.pressed).unwrap_or(fresh);
            let by = pointer - grab.pointer;
            grab.moving |= by.length() >= SLOP;
            ui.ctx.set(grabbed, grab);
            if grab.moving {
                let (frequency, gain) = dragged(&grab.point, by, inside.size());
                point.frequency = frequency;
                if point.kind.has_gain() {
                    point.gain = gain;
                }
            }
        }
        if response.focused {
            let input = &mut ui.ctx.input;
            for (key, gain, turn) in [
                (Key::Up, 0.5, 1.0),
                (Key::Down, -0.5, 1.0),
                (Key::Right, 0.0, 1.03),
                (Key::Left, 0.0, 1.0 / 1.03),
            ] {
                if input.take_key(key) {
                    point.gain += gain;
                    point.frequency *= turn;
                    *chosen = index;
                }
            }
        }
        // Over the others the wheel scrolls the page.
        if index == *chosen {
            let wheel = ui.ctx.scroll_area_axes(id, spot, layer, false, true).y;
            if wheel != 0.0 {
                point.q *= (wheel * 0.004).exp();
            }
        }
        *point = point.sane();
    }
    let focused = ui.ctx.focused();
    ui.ctx.set(focus, focused);
    if let Some((frequency, gain)) = new {
        points.push(Point {
            frequency,
            gain,
            ..Point::default()
        });
        *chosen = points.len() - 1;
    }

    let hertz: Vec<f32> = (0..=STEPS)
        .map(|step| frequency_at(step as f32 / STEPS as f32))
        .collect();
    let heard = Curve::Points(points.as_slice().into()).response(RATE, &hertz);
    let heights: Vec<f32> = heard.into_iter().map(height).collect();
    let step = inside.width() / STEPS as f32;
    curve(ui, inside.min.x, step, &heights, middle, accent);
    for (index, point) in points.iter().enumerate() {
        let shown = if point.kind.has_gain() {
            point.gain
        } else {
            0.0
        };
        let center = vec2(
            inside.min.x + along(point.frequency) * inside.width(),
            height(shown),
        );
        let on = index == *chosen;
        let size = if on { KNOB + 6.0 } else { KNOB };
        let knob = Rect::from_center_size(center, vec2(size, size));
        let (color, words) = match (point.on, on) {
            (false, _) => (Color::gray(0.55), Color::WHITE),
            (true, true) => (accent, Color::WHITE),
            (true, false) => (Color::WHITE, Color::gray(0.2)),
        };
        ui.painter()
            .shadow(knob, Corner::Capsule, 4.0, Color::black(0.25));
        ui.painter().fill(knob, Corner::Capsule, color);
        super::form::centred(ui, center, &(index + 1).to_string(), 10.0, words);
        let id = ui.make_id(("equalizer-point", index));
        ui.focus_ring(id, knob.expand(3.0), Corner::Capsule);
    }
    limiter(ui, area, held);
}

/// Draws the bands; returns their gains when one was moved.
fn bands(ui: &mut Ui, gains: &Gains, held: f32) -> Option<Gains> {
    let area = ui.allocate(vec2(ui.available_width(), HEIGHT));
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    let accent = crate::song_tone::accent(crate::theme::colors::SYSTEM_BLUE);
    let inside = rect(
        area.min.x + 12.0,
        area.min.y,
        area.width() - 24.0,
        area.height(),
    );
    let wide = inside.width() / BANDS as f32;
    let (top, bottom) = (area.min.y + 34.0, area.max.y - 40.0);
    let middle = (top + bottom) * 0.5;
    let line = rect(inside.min.x, middle, inside.width(), 1.0);
    ui.painter().fill(line, 0.0, ink.alpha(0.1));
    if gains.iter().any(|gain| *gain != 0.0) {
        // What is really heard, between one slider and the next too.
        const EACH: usize = 10;
        let steps = EACH * (BANDS - 1);
        let hertz: Vec<f32> = (0..=steps)
            .map(|step| FREQUENCIES[0] * 2f32.powf(step as f32 / EACH as f32))
            .collect();
        let heard = Curve::Bands(*gains).response(RATE, &hertz);
        let heights: Vec<f32> = heard
            .into_iter()
            .map(|gain| middle - gain.clamp(-MOST, MOST) / MOST * (bottom - top) * 0.5)
            .collect();
        let left = inside.min.x + wide * 0.5;
        curve(ui, left, wide / EACH as f32, &heights, middle, accent);
    }
    let mut moved = None;
    for band in 0..BANDS {
        let column = rect(
            inside.min.x + wide * band as f32,
            area.min.y,
            wide,
            area.height(),
        );
        let id = ui.make_id(("equalizer-band", band));
        let response = ui.interact(id, column, Sense::Drag);
        ui.ctx.focusable(id);
        let name = format!("{} Hz", hertz(FREQUENCIES[band]));
        ui.ctx.access_label(id, &name);
        let mut gain = gains[band];
        if response.hovered || response.held {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        if let Some(pointer) = response.pointer.filter(|_| response.held) {
            let part = (bottom - pointer.y) / (bottom - top);
            let there = (part.clamp(0.0, 1.0) * 2.0 - 1.0) * MOST;
            // It rests easily in the middle.
            gain = if there.abs() < 0.6 {
                0.0
            } else {
                (there * 2.0).round() / 2.0
            };
        }
        if response.double_clicked {
            gain = 0.0;
        }
        // With a remote, OK takes hold of the band and lets go of it: up and down are also the
        // way out of the row.
        let holding = response.id.with("held-by-remote");
        let mut held = ui.ctx.get::<bool>(holding) && response.focused;
        if ui.ctx.remote {
            let ok = response.focused && ui.ctx.input.take_key(Key::Enter);
            held = (held != ok) && !(held && ui.ctx.input.take_key(Key::Escape));
            ui.ctx.set(holding, held);
        }
        if response.focused && (held || !ui.ctx.remote) {
            if ui.ctx.input.take_key(Key::Up) {
                gain += 0.5;
            }
            if ui.ctx.input.take_key(Key::Down) {
                gain -= 0.5;
            }
        }
        let gain = gain.clamp(-MOST, MOST);
        if (gain - gains[band]).abs() > 0.01 {
            let mut all = *gains;
            all[band] = gain;
            moved = Some(all);
        }
        let x = column.center().x;
        let track = rect(x - 2.0, top, 4.0, bottom - top);
        ui.painter().fill(track, Corner::Capsule, ink.alpha(0.12));
        let y = middle - gain / MOST * (bottom - top) * 0.5;
        let filled = rect(x - 2.0, y.min(middle), 4.0, (y - middle).abs());
        ui.painter().fill(filled, Corner::Capsule, accent);
        let size = if response.held { KNOB + 4.0 } else { KNOB };
        let knob = Rect::from_center_size(vec2(x, y), vec2(size, size));
        ui.painter()
            .shadow(knob, Corner::Capsule, 4.0, Color::black(0.25));
        ui.painter().fill(knob, Corner::Capsule, Color::WHITE);
        ui.focus_ring(id, column.shrink(3.0), Corner::Radius(10.0));
        let small = if wide < 40.0 { 9.5 } else { 11.5 };
        for (text, y, color) in [
            (decibels(gain), area.min.y + 10.0, ink),
            (hertz(FREQUENCIES[band]), area.max.y - 24.0, soft),
        ] {
            let width = ui.layout_text(&text, &TextStyle::new(small)).size.x;
            let at = vec2(x - width * 0.5, y);
            widgets::text(ui, at, &text, small, Weight::Regular, color);
        }
    }
    limiter(ui, area, held);
    moved
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_glass::accessibility::Action;
    use rust_glass::input::Event;

    #[test]
    fn every_preset_of_a_song_has_a_sound() {
        let list = presets();
        assert_eq!(list.len(), EQUALIZERS.len());
        let latin = list
            .iter()
            .position(|entry| entry.0 == "Latin")
            .expect("Latin");
        let late = list
            .iter()
            .position(|entry| entry.0 == "Late Night")
            .expect("Late Night");
        let lounge = list
            .iter()
            .position(|entry| entry.0 == "Lounge")
            .expect("Lounge");
        assert_eq!(late, latin + 1);
        assert_eq!(lounge, late + 1);
        assert!(list[late].2);
        assert_eq!(list[late].1, [0.0; BANDS]);
        assert_eq!(
            (hertz(125.0), hertz(16_000.0)),
            ("125".into(), "16k".into())
        );
        assert_eq!(
            (decibels(-4.5), decibels(3.0)),
            ("−4.5".into(), "+3".into())
        );
        assert_eq!(decibels(-0.01), "0");
    }

    #[test]
    fn a_point_of_the_curve_is_where_its_frequency_is() {
        for frequency in [20.0, 105.0, 1_000.0, 20_000.0] {
            let back = frequency_at(along(frequency));
            assert!((back / frequency - 1.0).abs() < 1e-4, "{back}");
        }
        assert_eq!((along(20.0), frequency_at(2.0)), (0.0, 20_000.0));
    }

    /// The graph and the row under it, without a graphics device.
    struct Page {
        ctx: Context,
        points: Vec<Point>,
        chosen: usize,
    }

    impl Page {
        fn new(frequencies: &[f32]) -> Self {
            crate::lang::tests::only_here("en-GB");
            let mut ctx = Context::new();
            ctx.set_accessibility(true);
            let point = |frequency: &f32| Point {
                frequency: *frequency,
                gain: 3.3,
                ..Point::default()
            };
            let mut page = Self {
                ctx,
                points: frequencies.iter().map(point).collect(),
                chosen: 0,
            };
            page.frame(&[]);
            page
        }

        fn frame(&mut self, events: &[Event]) {
            let (time, points, chosen) = (
                self.ctx.time + 1.0 / 60.0,
                &mut self.points,
                &mut self.chosen,
            );
            self.ctx.begin_frame(vec2(900.0, 500.0), 1.0, time, events);
            let area = rect(20.0, 20.0, 860.0, 460.0);
            region(&mut self.ctx, "equalizer", area, |ui| {
                graph(ui, points, chosen, 0.0);
                filter_row(ui, points, chosen);
            });
            self.ctx.end_frame();
        }

        fn button(&self, label: &str) -> Option<(Id, Vec2)> {
            let mut nodes = self.ctx.access_nodes().iter();
            let node = nodes.find(|node| node.label == label && !node.disabled)?;
            Some((node.id, node.rect.center()))
        }

        fn click(&mut self, label: &str) {
            let (_, at) = self.button(label).expect(label);
            self.frame(&[Event::PointerMoved(at)]);
            self.frame(&[Event::PointerDown]);
            self.frame(&[Event::PointerUp]);
        }

        /// The middle of a point, as `graph` places it.
        fn at(&self, index: usize) -> Vec2 {
            let point = &self.points[index];
            let inside = rect(60.0, 40.0, 800.0, GRAPH - 46.0);
            vec2(
                inside.min.x + along(point.frequency) * inside.width(),
                inside.center().y - point.gain / TOP * inside.height() * 0.5,
            )
        }

        /// Gives the keyboard to a point, as Tab does.
        fn focus(&mut self, index: usize) {
            for _ in 0..20 {
                self.frame(&[Event::Key(Key::Tab)]);
                if self.ctx.anything_focused() && self.chosen == index {
                    return;
                }
            }
            panic!("no focus on {index}");
        }
    }

    #[test]
    fn the_buttons_go_along_the_graph_and_change_only_the_selection() {
        let mut page = Page::new(&[5_000.0, 50.0, 800.0]);
        let before = page.points.clone();
        for (name, wanted) in [("Next filter", [1, 2, 0]), ("Previous filter", [2, 1, 0])] {
            for index in wanted {
                page.click(name);
                assert_eq!(page.chosen, index, "{name}");
                assert_eq!(page.points, before);
            }
        }
        // The focus stays on the button while the title of the row changes.
        let (next, _) = page.button("Next filter").unwrap();
        page.ctx.move_focus_to(next);
        for index in [1, 2, 0] {
            page.frame(&[Event::Key(Key::Enter)]);
            page.frame(&[]);
            assert_eq!((page.chosen, page.ctx.focused()), (index, Some(next)));
        }
        assert_eq!(page.points, before);
    }

    #[test]
    fn filters_at_the_same_frequency_are_all_reached() {
        let mut page = Page::new(&[100.0, 100.0, 100.0]);
        for index in [1, 2, 0] {
            page.click("Next filter");
            assert_eq!(page.chosen, index);
        }
    }

    #[test]
    fn a_focused_point_does_not_take_the_selection_back() {
        let mut page = Page::new(&[100.0, 1_000.0]);
        page.focus(1);
        let before = page.points.clone();
        // A screen reader clicks without moving the focus.
        let (next, _) = page.button("Next filter").unwrap();
        page.frame(&[Event::Access(next, Action::Click)]);
        for _ in 0..3 {
            page.frame(&[]);
        }
        assert_eq!((page.chosen, &page.points), (0, &before));
        // The keys still move the point that has the focus, and choose it again.
        page.frame(&[Event::Key(Key::Up)]);
        assert_eq!((page.chosen, page.points[1].gain), (1, 3.8));
        assert_eq!(page.points[0], before[0]);
    }

    #[test]
    fn a_tiny_drag_only_chooses_and_a_real_one_does_not_jump() {
        let mut page = Page::new(&[100.0, 1_003.0]);
        let before = page.points.clone();
        // Not in the middle of the point.
        let start = page.at(1) + vec2(8.0, -7.0);
        page.frame(&[Event::PointerMoved(start)]);
        page.frame(&[Event::PointerDown]);
        page.frame(&[Event::PointerMoved(start + vec2(2.0, 3.0))]);
        assert_eq!((page.chosen, &page.points), (1, &before));

        let (from, by) = (page.at(1), vec2(30.0, 20.0));
        page.frame(&[Event::PointerMoved(start + by)]);
        let off = page.at(1) - (from + by);
        assert!(off.length() < 1.0, "{off:?}");
        // Back where it was grabbed, it is where it started.
        page.frame(&[Event::PointerMoved(start)]);
        assert_eq!(page.points, before);
        page.frame(&[Event::PointerUp]);
        page.frame(&[Event::PointerMoved(start + by)]);
        assert_eq!(page.points, before);
    }

    #[test]
    fn a_gain_past_the_top_stays_when_dragged_sideways() {
        let point = Point {
            gain: 22.0,
            ..Point::default()
        };
        let size = vec2(800.0, 218.0);
        assert_eq!(dragged(&point, vec2(40.0, 0.0), size).1, 22.0);
        assert_eq!(dragged(&point, vec2(40.0, -9.0), size).1, 22.0);
        assert!(dragged(&point, vec2(0.0, 9.0), size).1 < 22.0);
    }

    #[test]
    fn the_wheel_changes_only_the_chosen_filter() {
        let mut page = Page::new(&[100.0, 1_000.0]);
        let before = page.points.clone();
        for index in [1, 0] {
            page.frame(&[Event::PointerMoved(page.at(index))]);
            page.frame(&[Event::Scroll(vec2(0.0, 40.0))]);
            assert_eq!(page.chosen, 0);
            assert_eq!(page.points[1], before[1]);
            assert_eq!(page.points[0].q > before[0].q, index == 0);
        }
    }

    #[test]
    fn no_filter_or_one_leaves_nowhere_to_go() {
        let page = Page::new(&[]);
        assert!(page.button("Next filter").is_none());
        assert!(page.button("Add").is_some());

        let mut page = Page::new(&[100.0]);
        let before = page.points.clone();
        assert!(page.button("Next filter").is_none(), "it is disabled");
        let nodes = page.ctx.access_nodes().iter();
        let at = nodes
            .filter(|node| node.label == "Next filter")
            .map(|node| node.rect.center())
            .next()
            .expect("the button");
        page.frame(&[Event::PointerMoved(at)]);
        page.frame(&[Event::PointerDown]);
        page.frame(&[Event::PointerUp]);
        assert_eq!((page.chosen, &page.points), (0, &before));
        for forward in [false, true] {
            assert_eq!(neighbour(&[], 0, forward), 0);
            assert_eq!(neighbour(&before, 0, forward), 0);
        }
    }
}
