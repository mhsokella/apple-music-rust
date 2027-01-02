use super::super::preview_tests::{preview_app, save_preview, services};
use super::*;
use crate::eq_presets::names;
use rust_glass::input::Event;
use rust_glass::App as _;
use tokio::sync::mpsc::UnboundedReceiver;

const SIZE: Vec2 = vec2(900.0, 900.0);

/// The rows of the presets and their questions, without a graphics card.
struct Page {
    ctx: Context,
    app: GlassApp,
    sent: UnboundedReceiver<Message>,
}

impl Page {
    async fn new() -> Self {
        crate::lang::tests::only_here("en-GB");
        let mut app = preview_app(services().await);
        let (input, sent) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        let mut ctx = Context::new();
        ctx.set_accessibility(true);
        ctx.theme.reduce_motion = true;
        let mut page = Self { ctx, app, sent };
        page.update(SoundMsg::Equalizer([3.0; 10]));
        page.settle();
        page
    }

    fn update(&mut self, message: SoundMsg) {
        let _ = self.app.app.lock().update_sound(message);
    }

    fn audio(&self) -> AudioConfig {
        self.app.app.lock().config().audio
    }

    fn saved(&self, kind: Kind) -> Vec<String> {
        let audio = self.audio();
        names(&audio, kind).into_iter().map(Into::into).collect()
    }

    fn frame(&mut self, events: &[Event]) {
        let time = self.ctx.time + 0.05;
        self.ctx.begin_frame(SIZE, 1.0, time, events);
        let shared = self.app.app.clone();
        {
            let state = shared.lock();
            let audio = state.config().audio;
            let app = &mut self.app;
            let area = rect(20.0, 20.0, 860.0, 860.0);
            region(&mut self.ctx, "presets", area, |ui| {
                if audio.equalizer_expert {
                    app.preset_rows(ui, &state, &audio, Kind::Filters);
                } else {
                    app.preset_rows(ui, &state, &audio, Kind::Bands);
                    app.copy_row(ui, &audio);
                }
            });
            app.draw_preset_question(&mut self.ctx, &state);
        }
        self.ctx.end_frame();
        while let Ok(message) = self.sent.try_recv() {
            let _ = shared.lock().dispatch(message);
        }
    }

    fn settle(&mut self) {
        for _ in 0..12 {
            self.frame(&[]);
        }
    }

    fn shows(&self, label: &str) -> bool {
        let mut nodes = self.ctx.access_nodes().iter();
        nodes.any(|node| node.label == label && !node.disabled)
    }

    /// The last one with this name: the question is over the page.
    fn click(&mut self, label: &str) {
        let nodes = self.ctx.access_nodes().iter().rev();
        let mut known = nodes.filter(|node| node.label == label && !node.disabled);
        let Some(at) = known.next().map(|node| node.rect.center()) else {
            let all = self.ctx.access_nodes().iter();
            let all: Vec<_> = all.map(|node| (&node.label, node.disabled)).collect();
            panic!("no {label} in {all:?}");
        };
        self.frame(&[Event::PointerMoved(at)]);
        self.frame(&[Event::PointerDown]);
        self.frame(&[Event::PointerUp]);
        self.settle();
    }

    fn write(&mut self, text: &str) {
        self.frame(&[Event::Text(text.into())]);
        self.settle();
    }
}

#[tokio::test]
async fn presets_are_handled_from_the_page() {
    let mut page = Page::new().await;
    assert!(page.shows("Preset, Custom"));
    assert!(!page.shows("Rename or delete") && !page.shows("Undo"));
    page.click("Save");
    page.write("Rock");
    // The name of a built-in preset: the button of the question is off.
    page.frame(&[Event::Key(Key::Enter)]);
    page.settle();
    assert!(page.saved(Kind::Bands).is_empty());
    page.click("Cancel");

    page.click("Save");
    page.write("Car");
    page.click("Save");
    assert_eq!(page.saved(Kind::Bands), ["Car"]);
    assert!(page.shows("Preset, Car"));

    // The same name again has to be confirmed, and No leaves it alone.
    page.update(SoundMsg::Equalizer([5.0; 10]));
    page.settle();
    assert!(page.shows("Preset, Custom"));
    page.click("Save");
    page.click("Save");
    assert!(page.shows("Replace"));
    page.click("Cancel");
    assert_eq!(page.audio().band_presets[0].gains, [3.0; 10]);
    page.click("Save");
    page.click("Replace");
    assert_eq!(page.audio().band_presets[0].gains, [5.0; 10]);
    assert!(!page.shows("Cancel"));

    page.click("Rename or delete");
    page.click("Rename");
    page.write("Train");
    page.click("Rename");
    assert_eq!(page.saved(Kind::Bands), ["Train"]);

    // From the menu, and back.
    page.update(SoundMsg::Equalizer([1.0; 10]));
    page.settle();
    page.click("Preset, Custom");
    assert!(page.shows("Late Night") && page.shows("Rock"));
    page.click("Train");
    assert_eq!(page.audio().equalizer, [5.0; 10]);
    page.click("Undo");
    assert_eq!(page.audio().equalizer, [1.0; 10]);
    assert!(!page.shows("Undo"));

    // Late Night can't be saved.
    page.update(SoundMsg::Preset(PresetMsg::LateNight));
    page.settle();
    assert!(page.shows("Preset, Late Night"));
    assert!(!page.shows("Save") && !page.shows("Copy"));
    page.click("Undo");

    // Without filters there is nothing to ask.
    page.click("Copy");
    assert!(page.audio().equalizer_expert);
    assert!(page.shows("Preset, Custom"));
    page.click("Preset, Custom");
    assert!(!page.shows("Train") && !page.shows("Rock"));
    page.frame(&[Event::Key(Key::Escape)]);
    page.settle();
    page.update(SoundMsg::Expert(false));
    page.update(SoundMsg::Equalizer([2.0; 10]));
    page.settle();
    let filters = page.audio().equalizer_points;
    page.click("Copy");
    page.click("Cancel");
    assert_eq!(page.audio().equalizer_points, filters);
    page.click("Copy");
    page.click("Replace");
    assert_ne!(page.audio().equalizer_points, filters);

    page.update(SoundMsg::Expert(false));
    page.settle();
    page.click("Preset, Custom");
    page.click("Train");
    page.click("Rename or delete");
    page.click("Delete");
    page.click("Cancel");
    assert_eq!(page.saved(Kind::Bands), ["Train"]);
    page.click("Rename or delete");
    page.click("Delete");
    page.click("Delete");
    assert!(page.saved(Kind::Bands).is_empty());
    assert_eq!(page.audio().equalizer, [5.0; 10]);
    page.app.app.lock().services.engine.shutdown();
}

/// Pictures of the saved presets, for both types.
#[tokio::test]
#[ignore = "requires a GPU; writes visual previews under target/ui-previews"]
async fn render_saved_presets() {
    use rust_glass::headless::Headless;
    crate::lang::tests::only_here("en-GB");
    let shared = services().await;
    for (width, height, dark, key) in [(1280, 900, true, "wide"), (390, 844, false, "compact")] {
        let mut app = preview_app(shared.clone());
        let (input, mut sent) = tokio::sync::mpsc::unbounded_channel();
        app.input = input;
        {
            let mut state = app.app.lock();
            state.dark = dark;
            state.screen = crate::Screen::Settings;
            state.preferences.page = Some(crate::preferences::Page::Effects);
            state.services.config.lock().audio = AudioConfig::default();
            let save = |kind, name: &str| {
                let (name, replace) = (name.into(), false);
                SoundMsg::Preset(PresetMsg::Save {
                    kind,
                    name,
                    replace,
                })
            };
            let low = [5.0, 4.0, 2.5, 1.0, 0.0, 0.0, 0.5, 1.5, 2.0, 2.5];
            for message in [
                SoundMsg::Equalizer([2.0; 10]),
                save(Kind::Bands, "Kitchen speaker"),
                SoundMsg::Equalizer(low),
                SoundMsg::Preamp(-3.0),
                save(Kind::Bands, "Car"),
                SoundMsg::Expert(true),
                save(Kind::Filters, "Studio headphones"),
                SoundMsg::Expert(false),
                SoundMsg::Equalizer([1.0; 10]),
                SoundMsg::Preset(PresetMsg::Load(Kind::Bands, "Car".into())),
            ] {
                let _ = state.update_sound(message);
            }
        }
        let mut host = Headless::new(width, height, 1.0).expect("preview renderer");
        host.ctx.set_accessibility(true);
        app.setup(&mut host.ctx);
        let find = |host: &Headless, label: &str| {
            let nodes = host.ctx.access_nodes().iter().rev();
            let mut known = nodes.filter(|node| node.label == label);
            known.next().expect(label).rect.center()
        };
        let mut click = |host: &mut Headless, app: &mut GlassApp, label: &str| {
            let at = find(host, label);
            for event in [
                Event::PointerMoved(at),
                Event::PointerDown,
                Event::PointerUp,
            ] {
                host.step(app, 1.0 / 60.0, &[event]);
            }
            while let Ok(message) = sent.try_recv() {
                let _ = app.app.lock().dispatch(message);
            }
            host.settle(app, 1.0);
        };
        let picture = |host: &Headless, name: &str| {
            save_preview(host, width, height, &format!("eq-presets-{key}-{name}"));
        };
        let target = Some("Equalizer type");
        let page = Some(crate::preferences::Page::Effects);
        drop(app.app.lock().open_settings(page, target));
        host.settle(&mut app, 1.5);
        picture(&host, "bands");
        click(&mut host, &mut app, "Preset, Car");
        picture(&host, "menu");
        click(&mut host, &mut app, "Kitchen speaker");
        click(&mut host, &mut app, "Rename or delete");
        picture(&host, "more");
        click(&mut host, &mut app, "Rename");
        picture(&host, "rename");
        for letter in ["C", "a", "r"] {
            host.step(&mut app, 1.0 / 60.0, &[Event::Text(letter.into())]);
        }
        host.settle(&mut app, 0.5);
        click(&mut host, &mut app, "Rename");
        picture(&host, "replace");
        click(&mut host, &mut app, "Cancel");
        click(&mut host, &mut app, "Cancel");
        let _ = app.app.lock().update_sound(SoundMsg::Expert(true));
        drop(app.app.lock().open_settings(page, target));
        host.settle(&mut app, 1.5);
        click(&mut host, &mut app, "Preset, Custom");
        click(&mut host, &mut app, "Studio headphones");
        picture(&host, "filters");
        click(&mut host, &mut app, "Preset, Studio headphones");
        picture(&host, "filters-menu");
        host.step(&mut app, 1.0 / 60.0, &[Event::Key(Key::Escape)]);
        drop(app.app.lock().open_settings(page, Some("Export Profile")));
        host.settle(&mut app, 1.5);
        picture(&host, "export");
    }
    shared.engine.shutdown();
}
