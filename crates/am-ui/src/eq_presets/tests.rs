use super::*;
use am_audio::tone::{preset, BANDS, PRESETS};
use am_core::equalizer::PointKind;

const LOW: Gains = [6.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];

async fn app() -> App {
    App::new(crate::glass::preview_tests::services().await).0
}

fn send(app: &mut App, message: PresetMsg) {
    let _ = app.update_sound(SoundMsg::Preset(message));
}

fn save(app: &mut App, kind: Kind, name: &str, replace: bool) {
    let name = name.into();
    let message = PresetMsg::Save {
        kind,
        name,
        replace,
    };
    send(app, message);
}

fn rename(app: &mut App, kind: Kind, from: &str, to: &str, replace: bool) {
    let (from, to) = (from.into(), to.into());
    let message = PresetMsg::Rename {
        kind,
        from,
        to,
        replace,
    };
    send(app, message);
}

fn load(app: &mut App, kind: Kind, name: &str) {
    send(app, PresetMsg::Load(kind, name.into()));
}

fn current(app: &App, kind: Kind) -> Option<String> {
    let audio = app.config().audio;
    app.sound.presets.current(&audio, kind).map(Into::into)
}

fn saved(app: &App, kind: Kind) -> Vec<String> {
    let audio = app.config().audio;
    names(&audio, kind).into_iter().map(Into::into).collect()
}

/// Different values of each kind: `step` tells them apart.
fn set(app: &mut App, kind: Kind, step: f32) {
    let message = match kind {
        Kind::Bands => SoundMsg::Equalizer([step; BANDS]),
        Kind::Filters => {
            let _ = app.update_sound(SoundMsg::Expert(true));
            SoundMsg::Points(vec![Point {
                gain: step,
                ..Point::default()
            }])
        }
    };
    let _ = app.update_sound(message);
    let _ = app.update_sound(SoundMsg::Preamp(-step));
}

#[tokio::test]
async fn presets_are_saved_loaded_renamed_and_deleted() {
    for (kind, other) in [(Kind::Bands, Kind::Filters), (Kind::Filters, Kind::Bands)] {
        let mut app = app().await;
        set(&mut app, kind, 3.0);
        assert_eq!(current(&app, kind), None);
        save(&mut app, kind, "  Car ", false);
        assert_eq!(current(&app, kind).as_deref(), Some("Car"));
        set(&mut app, kind, 5.0);
        assert_eq!(current(&app, kind), None);
        save(&mut app, kind, "Train", false);
        // The preamp is a part of it.
        let _ = app.update_sound(SoundMsg::Preamp(1.0));
        assert_eq!(current(&app, kind), None);

        load(&mut app, kind, "Car");
        assert_eq!(current(&app, kind).as_deref(), Some("Car"));
        assert_eq!(app.config().audio.preamp, -3.0);
        assert_eq!(app.tone().preamp, -3.0);
        match app.tone().equalizer {
            Some(Curve::Bands(gains)) => assert!(kind == Kind::Bands && gains == [3.0; BANDS]),
            Some(Curve::Points(points)) => {
                assert!(kind == Kind::Filters && points.len() == 1 && points[0].gain == 3.0);
            }
            None => panic!("no equalizer"),
        }

        // They never show up in the other list, and can't be loaded from it.
        assert!(saved(&app, other).is_empty());
        let before = app.config().audio;
        load(&mut app, other, "Car");
        rename(&mut app, other, "Car", "Bus", false);
        send(&mut app, PresetMsg::Delete(other, "Car".into()));
        assert_eq!(app.config().audio, before);

        rename(&mut app, kind, "Car", "car", false);
        assert_eq!(saved(&app, kind), ["car", "Train"]);
        assert_eq!(current(&app, kind).as_deref(), Some("car"));

        send(&mut app, PresetMsg::Delete(kind, "car".into()));
        assert_eq!(saved(&app, kind), ["Train"]);
        // What is heard stays.
        assert_eq!((current(&app, kind), app.tone().preamp), (None, -3.0));
        app.services.engine.shutdown();
    }
}

#[tokio::test]
async fn a_name_is_taken_over_only_when_asked() {
    for kind in [Kind::Bands, Kind::Filters] {
        let mut app = app().await;
        for (step, name) in [(1.0, "One"), (2.0, "Two"), (3.0, "Three")] {
            set(&mut app, kind, step);
            save(&mut app, kind, name, false);
        }
        set(&mut app, kind, 4.0);
        save(&mut app, kind, "two", false);
        assert_eq!(current(&app, kind), None);
        assert_eq!(app.notification_count(), 1);
        save(&mut app, kind, "two", true);
        assert_eq!(saved(&app, kind), ["One", "two", "Three"]);
        assert_eq!(current(&app, kind).as_deref(), Some("two"));

        rename(&mut app, kind, "Three", "ONE", false);
        assert_eq!(saved(&app, kind), ["One", "two", "Three"]);
        rename(&mut app, kind, "Three", "ONE", true);
        assert_eq!(saved(&app, kind), ["two", "ONE"]);
        load(&mut app, kind, "ONE");
        assert_eq!(app.config().audio.preamp, -3.0);
        // Nothing takes the place of one that is no longer there.
        rename(&mut app, kind, "Three", "two", true);
        assert_eq!(saved(&app, kind), ["two", "ONE"]);

        save(&mut app, kind, "  ", true);
        assert_eq!(saved(&app, kind).len(), 2);
        for index in 0..MOST_PRESETS {
            save(&mut app, kind, &format!("More {index}"), false);
        }
        assert_eq!(saved(&app, kind).len(), MOST_PRESETS);
        // There is still room in the place of another.
        set(&mut app, kind, 6.0);
        save(&mut app, kind, "two", true);
        assert_eq!(current(&app, kind).as_deref(), Some("two"));
        app.services.engine.shutdown();
    }
}

#[tokio::test]
async fn built_in_presets_and_late_night_are_left_alone() {
    let mut app = app().await;
    let _ = app.update_sound(SoundMsg::Equalizer(LOW));
    for name in ["Rock", "bass booster", "Late Night"] {
        save(&mut app, Kind::Bands, name, true);
        rename(&mut app, Kind::Bands, name, "Mine", true);
        send(&mut app, PresetMsg::Delete(Kind::Bands, name.into()));
    }
    assert!(saved(&app, Kind::Bands).is_empty());

    // Flat bands with the same preamp are not this mode.
    let _ = app.update_sound(SoundMsg::Equalizer([0.0; BANDS]));
    save(&mut app, Kind::Bands, "Mine", false);
    send(&mut app, PresetMsg::LateNight);
    assert!(app.tone().late_night && current(&app, Kind::Bands).is_none());
    assert!(!can_save(&app.config().audio, Kind::Bands));
    save(&mut app, Kind::Bands, "Night", false);
    assert_eq!(saved(&app, Kind::Bands), ["Mine"]);
    send(&mut app, PresetMsg::CopyBands);
    assert!(app.tone().late_night);
    load(&mut app, Kind::Bands, "Mine");
    assert!(!app.tone().late_night);
    send(&mut app, PresetMsg::Undo(Kind::Bands));
    assert!(app.tone().late_night);

    // In Professional those names are free, but filters are needed.
    let _ = app.update_sound(SoundMsg::Points(Vec::new()));
    save(&mut app, Kind::Filters, "Rock", false);
    assert!(saved(&app, Kind::Filters).is_empty());
    set(&mut app, Kind::Filters, 2.0);
    save(&mut app, Kind::Filters, "Rock", false);
    assert_eq!(saved(&app, Kind::Filters), ["Rock"]);
    app.services.engine.shutdown();
}

#[tokio::test]
async fn two_presets_with_the_same_values_are_told_apart() {
    let mut app = app().await;
    set(&mut app, Kind::Bands, 2.0);
    save(&mut app, Kind::Bands, "One", false);
    save(&mut app, Kind::Bands, "Two", false);
    assert_eq!(current(&app, Kind::Bands).as_deref(), Some("Two"));
    load(&mut app, Kind::Bands, "One");
    assert_eq!(current(&app, Kind::Bands).as_deref(), Some("One"));
    // Nothing changed, so there is nothing to bring back.
    assert!(!app.sound.presets.can_undo(Kind::Bands));
    app.services.engine.shutdown();
}

#[tokio::test]
async fn what_was_not_saved_comes_back() {
    for kind in [Kind::Bands, Kind::Filters] {
        let mut app = app().await;
        for (step, name) in [(1.0, "One"), (2.0, "Two")] {
            set(&mut app, kind, step);
            save(&mut app, kind, name, false);
        }
        set(&mut app, kind, 7.0);
        let unsaved = app.config().audio;
        // Looking at several of them doesn't lose it either.
        load(&mut app, kind, "One");
        load(&mut app, kind, "Two");
        set(&mut app, kind, 8.0);
        let changed = app.config().audio;
        load(&mut app, kind, "One");
        send(&mut app, PresetMsg::Undo(kind));
        assert_eq!(app.config().audio, changed);
        send(&mut app, PresetMsg::Undo(kind));
        assert_eq!(current(&app, kind).as_deref(), Some("One"));
        send(&mut app, PresetMsg::Undo(kind));
        assert_eq!(app.config().audio, unsaved);
        assert!(!app.sound.presets.can_undo(kind));
        app.services.engine.shutdown();
    }
}

#[tokio::test]
async fn undo_in_one_type_keeps_the_changes_of_the_other() {
    let mut app = app().await;
    let _ = app.update_sound(SoundMsg::Equalizer(LOW));
    let rock = preset("Rock").expect("Rock");
    send(&mut app, PresetMsg::BuiltIn(rock));
    set(&mut app, Kind::Filters, 4.0);
    let points = app.config().audio.equalizer_points;
    let _ = app.update_sound(SoundMsg::Expert(false));
    send(&mut app, PresetMsg::Undo(Kind::Bands));
    let audio = app.config().audio;
    assert_eq!((audio.equalizer, audio.equalizer_points), (LOW, points));
    app.services.engine.shutdown();
}

/// The widest distance between two curves, in dB, over what can be heard.
fn distance(one: &Curve, other: &Curve, rate: u32) -> f32 {
    let hertz: Vec<f32> = (0..=300)
        .map(|step| 20.0 * 1_000f32.powf(step as f32 / 300.0))
        .filter(|hertz| *hertz < rate as f32 * 0.45)
        .collect();
    let (one, other) = (one.response(rate, &hertz), other.response(rate, &hertz));
    let gaps = one.iter().zip(&other).map(|(a, b)| (a - b).abs());
    gaps.fold(0.0, f32::max)
}

#[tokio::test]
async fn copied_bands_sound_the_same() {
    let mut app = app().await;
    let mine = [6.0, -3.5, 2.0, 0.5, -6.0, 4.0, 1.5, -2.0, 7.5, 3.0];
    let all = PRESETS.iter().map(|(name, gains)| (*name, *gains));
    for (name, gains) in all.chain([("Mine", mine)]) {
        let _ = app.update_sound(SoundMsg::Expert(false));
        let _ = app.update_sound(SoundMsg::Equalizer(gains));
        let _ = app.update_sound(SoundMsg::Preamp(-4.5));
        let bands = app.tone();
        send(&mut app, PresetMsg::CopyBands);
        let filters = app.tone();
        assert_eq!(filters.preamp, bands.preamp);
        let (bands, filters) = (bands.equalizer.unwrap(), filters.equalizer.unwrap());
        assert!(matches!(&filters, Curve::Points(points) if points.len() == BANDS));
        // The gains of the filters are those of 48 kHz: at another rate they
        // differ a little, most of all around 8 kHz.
        for (rate, most) in [(44_100, 0.2), (48_000, 0.1), (96_000, 0.4), (192_000, 0.4)] {
            let gap = distance(&bands, &filters, rate);
            assert!(gap < most, "{name} at {rate}: {gap} dB");
        }
    }
    app.services.engine.shutdown();
}

#[tokio::test]
async fn copying_brings_back_the_filters_it_replaced() {
    let mut app = app().await;
    set(&mut app, Kind::Filters, 4.0);
    let filters = app.config().audio.equalizer_points;
    let _ = app.update_sound(SoundMsg::Expert(false));
    let _ = app.update_sound(SoundMsg::Equalizer(LOW));
    let before = app.config().audio;
    send(&mut app, PresetMsg::CopyBands);
    assert!(app.config().audio.equalizer_expert);
    assert_ne!(app.config().audio.equalizer_points, filters);
    send(&mut app, PresetMsg::Undo(Kind::Filters));
    assert_eq!(app.config().audio, before);
    app.services.engine.shutdown();
}

#[tokio::test]
async fn an_exported_profile_is_imported_as_it_was() {
    let mut app = app().await;
    let points: Vec<Point> = PointKind::ALL
        .iter()
        .enumerate()
        .map(|(index, kind)| Point {
            on: index != 2,
            kind: *kind,
            frequency: 33.37 * 3.1_f32.powi(index as i32),
            gain: 4.44 - 2.57 * index as f32,
            q: 0.3137 + index as f32 * 0.777,
        })
        .collect();
    app.apply_filters(-6.37, points.clone());
    let text = exported(&app.config().audio);
    app.apply_filters(0.0, Vec::new());
    let _ = app.update_sound(SoundMsg::Profile(Some(text.clone())));
    let audio = app.config().audio;
    assert!((audio.preamp + 6.37).abs() <= 0.0501);
    assert_eq!(audio.equalizer_points.len(), points.len());
    for (read, point) in audio.equalizer_points.iter().zip(&points) {
        assert_eq!((read.on, read.kind), (point.on, point.kind));
        assert!((read.frequency - point.frequency).abs() <= 0.501);
        assert!((read.q - point.q).abs() <= 0.000_51);
        if point.kind.has_gain() {
            assert!((read.gain - point.gain).abs() <= 0.0501);
        }
    }
    // Rounded once, it stays the same.
    assert_eq!(exported(&audio), text);
    app.services.engine.shutdown();
}

#[tokio::test]
async fn filters_from_elsewhere_are_applied_and_saved_without_the_menu() {
    let mut app = app().await;
    let before = app.config().audio;
    let wrong = Point {
        frequency: 90_000.0,
        gain: f32::NAN,
        ..Point::default()
    };
    let points = vec![wrong; MOST_POINTS + 4];
    // Saving doesn't change what is heard.
    assert_eq!(
        app.save_filters("Mine", -40.0, points.clone(), false),
        Ok(())
    );
    assert!(!app.config().audio.equalizer_on);
    assert_eq!(
        app.save_filters("mine", 0.0, Vec::new(), false),
        Err(Refusal::Taken)
    );
    app.apply_filters(-40.0, points);
    let audio = app.config().audio;
    assert!(audio.equalizer_on && audio.equalizer_expert);
    assert_eq!(audio.equalizer_points.len(), MOST_POINTS);
    assert_eq!(current(&app, Kind::Filters).as_deref(), Some("Mine"));
    send(&mut app, PresetMsg::Undo(Kind::Filters));
    let filter_presets = app.config().audio.filter_presets;
    assert_eq!(
        app.config().audio,
        AudioConfig {
            filter_presets,
            ..before
        }
    );
    app.services.engine.shutdown();
}

#[test]
fn a_preset_gives_its_name_to_the_file() {
    assert_eq!(file_name("AC/DC: \"live\"?"), "AC_DC_ _live__.txt");
    assert_eq!(file_name("Sera è qui"), "Sera è qui.txt");
}
