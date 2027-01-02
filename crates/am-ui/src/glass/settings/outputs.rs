//! One output at a time. Only the open menu lays out the device list.

use super::{row, GlassApp};
use crate::lang::tr;
use crate::Message;
use am_config::AudioConfig;
use am_output::DeviceInfo;
use rust_glass::prelude::*;
use rust_glass::widgets::scroll::set_scroll_offset;

impl GlassApp {
    pub(super) fn choose_output(
        &mut self,
        ui: &mut Ui,
        devices: &[DeviceInfo],
        audio: &AudioConfig,
    ) {
        let saved = audio.device.as_deref();
        let current = saved.and_then(|key| am_output::chosen(devices, key));
        let standard = devices.iter().find(|d| d.is_default);
        let system = tr("System Default");
        // An absent saved device must not look like a choice to follow the
        // system, or expose a backend identifier in the interface.
        let label = match (saved, current) {
            (None, _) => system,
            (_, Some(device)) => &device.name,
            _ => tr("Choose"),
        };
        let default_name = standard.map(|d| format!("{system} · {}", d.name));
        let detail = if saved.is_none() {
            standard.map_or("", |d| d.name.as_str())
        } else {
            default_name.as_deref().unwrap_or_default()
        };
        let title = tr("Audio Output");
        row(ui, title, detail, 320., |ui, width| {
            let mut choice = None;
            let menu_width = (ui.ctx.screen.width() - 32.).min(540.);
            let button = MenuButton::new(label)
                .icon(Icon::Speaker)
                .chevron()
                .min_width(width)
                .menu_width(menu_width)
                .show(ui, |ui| {
                    let default = default_name.as_deref().unwrap_or(system);
                    let follow = (None, default, saved.is_none());
                    // Backends that use names as keys can list one route twice.
                    let mut seen = std::collections::HashSet::new();
                    let others = devices.iter().filter(|d| seen.insert(&d.key)).map(|d| {
                        let checked = current.is_some_and(|c| c.key == d.key);
                        (Some(d.key.as_str()), d.name.as_str(), checked)
                    });
                    output_menu(ui, |ui| {
                        let mut center = 0.;
                        for (key, name, checked) in std::iter::once(follow).chain(others) {
                            // A device can disappear between press and release.
                            // Identify it by its routing key, never its index.
                            let id = ui.make_id((audio.output_mode.is_exclusive(), key));
                            let (item, _) =
                                ui.scope_id(id, |ui| ui.add(MenuItem::new(name).checked(checked)));
                            if checked {
                                center = item.rect.center().y - ui.max_rect.min.y;
                            }
                            if item.clicked() {
                                choice = Some((key, checked));
                            }
                        }
                        center
                    });
                });
            if ui.ctx.accessibility() {
                ui.ctx
                    .access_label(button.id, format!("{title}, {label}, {detail}"));
            }
            // Type-ahead belongs to the menu, not the playback shortcuts.
            if ui.ctx.popup_open(button.id) {
                self.text_editing = true;
                if let Some((key, checked)) = choice {
                    ui.ctx.set_popup(button.id, false);
                    if !checked {
                        self.send(Message::SelectDevice(key.map(str::to_owned)));
                    }
                }
            }
        });
    }
}

/// Start at the checked entry, then leave scrolling to the user.
fn output_menu(ui: &mut Ui, rows: impl FnOnce(&mut Ui) -> f32) {
    let id = ui.make_id("outputs-seen");
    let opening = ui.ctx.get::<u64>(id) + 1 < ui.ctx.frame;
    ui.ctx.set(id, ui.ctx.frame);
    let height = (ui.ctx.screen.height() * 0.5).min(340.);
    let center = ScrollArea::new()
        .id("outputs")
        .max_height(height)
        .show(ui, rows);
    if opening {
        set_scroll_offset(ui, "outputs", vec2(0., center - height * 0.5));
    }
}

#[cfg(test)]
mod tests {
    use crate::glass::preview_tests::{preview_app, services};
    use crate::preferences::Page;
    use crate::{Message, Screen};
    use am_output::DeviceInfo;
    use rust_glass::headless::Headless;
    use rust_glass::input::{Event, Key};
    use rust_glass::prelude::*;

    fn devices() -> Vec<DeviceInfo> {
        (0..19).map(|i| DeviceInfo {
            key: format!("test-{i}"),
            name: match i {
                0 => "Speakers (Studio USB Audio Interface)".into(),
                1 => "Headphones (Studio Bluetooth Audio)".into(),
                2..=7 => format!("Studio Display {i} (High Definition Audio over HDMI, Multichannel Digital Output)"),
                _ => format!("Virtual Speakers {i} (Software Mixing Console, Auxiliary Playback Channel {i})"),
            },
            is_default: i == 0,
            formats: Vec::new(),
            max_channels: 2,
            exclusive_capable: true,
            open_modes: Vec::new(),
        }).collect()
    }

    fn save(host: &Headless, width: u32, height: u32, name: &str) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-previews");
        std::fs::create_dir_all(&dir).unwrap();
        image::save_buffer(
            dir.join(format!("output-{width}-{name}.png")),
            &host.pixels(),
            width,
            height,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }

    #[tokio::test]
    #[ignore = "requires a GPU; synthetic devices only"]
    async fn choose_audio_output() {
        let services = services().await;
        for (w, h) in [(1764, 1100), (390, 844), (2560, 720)] {
            let mut app = preview_app(services.clone());
            {
                let mut state = app.app.lock();
                state.screen = Screen::Settings;
                state.preferences.page = Some(Page::Quality);
                state.dark = w != 390;
                {
                    // The outputs can be chosen with Bit-perfect on too.
                    let mut config = state.services.config.lock();
                    config.audio.device = None;
                    config.audio.output_mode = match w {
                        390 => am_config::OutputMode::Exclusive,
                        _ => am_config::OutputMode::Shared,
                    };
                }
                state.devices = devices();
            }
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            app.input = tx;
            let mut host = Headless::new(w, h, 1.).unwrap();
            host.ctx.set_accessibility(true);
            app.setup(&mut host.ctx);
            host.settle(&mut app, 0.8);
            save(&host, w, h, "after");
            let locate = |host: &Headless, label: &str| {
                host.ctx
                    .access_nodes()
                    .iter()
                    .find(|n| n.label.starts_with(label))
                    .unwrap_or_else(|| panic!("No {label} at {w}"))
                    .rect
                    .center()
            };
            let mut selections = || {
                let mut sent = Vec::new();
                while let Ok(message) = rx.try_recv() {
                    match message {
                        Message::SelectDevice(key) => sent.push(key),
                        Message::LoadDevices | Message::KeysPressed(_) => {
                            panic!("unexpected side effect")
                        }
                        _ => {}
                    }
                }
                sent
            };
            let shared = app.app.clone();
            let mut run = |host: &mut Headless, events: &[Event]| {
                for event in events {
                    host.step(&mut app, 1. / 60., std::slice::from_ref(event));
                }
                host.settle(&mut app, 0.65);
            };
            let click = |at| {
                [
                    Event::PointerMoved(at),
                    Event::PointerDown,
                    Event::PointerUp,
                ]
            };
            let chooser = |host: &Headless| click(locate(host, "Audio Output, "));
            let selected = |host: &Headless, label: &str| {
                let checked = host
                    .ctx
                    .access_nodes()
                    .iter()
                    .filter(|n| {
                        n.selected == Some(true)
                            && n.role == rust_glass::accessibility::Role::MenuItem
                    })
                    .collect::<Vec<_>>();
                assert_eq!(checked.len(), 1);
                let item = checked[0];
                assert!(item.label.starts_with(label));
                assert!(item.rect.min.x >= 0. && item.rect.max.x <= w as f32);
                assert!(item.rect.min.y >= 0. && item.rect.max.y <= h as f32);
            };
            assert!(locate(&host, "Bit-perfect").y < h as f32 - 90.);
            let open = chooser(&host);
            run(&mut host, &open);
            save(&host, w, h, "menu");
            selected(&host, "System Default · Speakers");
            run(&mut host, &[Event::Key(Key::End)]);
            run(&mut host, &[Event::Key(Key::Enter)]);
            assert_eq!(selections(), [Some("test-18".to_owned())]);

            // Simulate the settings change without sending it to the engine.
            services.config.lock().audio.device = Some("test-18".to_owned());
            run(&mut host, &[]);
            save(&host, w, h, "selected");
            // The key moved the page under the menu too, where it is longer than the window.
            run(&mut host, &[Event::Scroll(vec2(0., 2000.))]);
            let open = chooser(&host);
            run(&mut host, &open);
            selected(&host, "Virtual Speakers 18");
            save(&host, w, h, "end");
            run(&mut host, &[Event::Key(Key::Home)]);
            let at = locate(&host, "System Default ·");
            run(&mut host, &click(at));
            assert_eq!(selections(), [None]);

            // A different device takes the same spot before release.
            services.config.lock().audio.device = None;
            run(&mut host, &[]);
            let open = chooser(&host);
            run(&mut host, &open);
            let at = locate(&host, "Headphones (");
            run(&mut host, &[Event::PointerMoved(at), Event::PointerDown]);
            shared.lock().devices.remove(1);
            run(&mut host, &[Event::PointerUp]);
            assert!(selections().is_empty());
        }
        services.engine.shutdown();
    }
}
