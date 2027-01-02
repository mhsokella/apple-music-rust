//! Reset the preferences shown on one page, leaving user data alone.

use crate::local_editor::EditorMessage;
use crate::preferences::Page;
use crate::session::SessionState;
use crate::song_sound::SoundMsg;
use crate::{lang, App, Appearance, Message, Task};
use am_config::Config;

impl Page {
    pub(crate) fn resettable(self) -> bool {
        matches!(
            self,
            Self::General
                | Self::Appearance
                | Self::Playback
                | Self::Quality
                | Self::Effects
                | Self::Immersive
                | Self::Library
                | Self::Shortcuts
        )
    }
}

impl App {
    pub(crate) fn reset_settings(&mut self, page: Page) -> Task<Message> {
        let Config {
            audio,
            apple_music,
            ui,
            library,
            ..
        } = Config::default();
        let before = self.config();
        match page {
            Page::General => {
                let mut tasks = Vec::new();
                if before.ui.graphics != ui.graphics {
                    tasks.push(self.update(Message::SetGraphicsCard(ui.graphics)));
                }
                if before.audio.resume_last_queue != audio.resume_last_queue {
                    tasks.push(self.update(Message::ToggleResume));
                }
                if before.apple_music.language != apple_music.language {
                    tasks.push(self.update(Message::SetLanguage(apple_music.language)));
                }
                tasks.push(self.update(Message::SetTray {
                    closed: ui.close_to_tray,
                    minimised: ui.minimise_to_tray,
                }));
                lang::set(ui.language.as_deref().unwrap_or(lang::DEFAULT));
                self.services.config.lock().ui.language = ui.language;
                Task::batch(tasks)
            }
            Page::Appearance => {
                self.services.config.lock().ui.hidden_sidebar.clear();
                self.sidebar_width = None;
                let theme = if ui.follow_system_theme {
                    Appearance::System
                } else if ui.dark {
                    Appearance::Dark
                } else {
                    Appearance::Light
                };
                Task::batch([
                    self.update(Message::SetAppearance(theme)),
                    self.update(Message::SetScale(ui.scale)),
                    self.update(Message::SetDesign(ui.design)),
                    // The look first: the buttons belong to it.
                    self.update(Message::SetInterface(ui.interface)),
                    self.update(Message::SetPlayerButtons {
                        immersive: false,
                        buttons: ui.bar_buttons(),
                    }),
                    self.update(Message::SetGlassClarity(ui.glass)),
                    self.update(Message::SetWindowButtons(ui.window_buttons)),
                    self.update(Message::SetCorners(ui.corners)),
                    self.update(Message::SetSquareCovers(ui.square_covers)),
                    self.update(Message::SetQueueSidebar(ui.queue_sidebar)),
                    self.update(Message::SetFont(ui.font)),
                    self.update(Message::SetEmoji(ui.emoji)),
                ])
            }
            Page::Playback => {
                self.space_artists = false;
                self.set_queue_first(true);
                let mut tasks = vec![
                    self.update(Message::SetSongButton(ui.song_button)),
                    self.update(Message::SetTransition(audio.transition)),
                    self.update(Message::SetFade(audio.fade_secs)),
                    self.update(Message::SetMixLength(audio.mix_length)),
                ];
                if self.sleeps() {
                    tasks.push(self.update_sound(SoundMsg::Sleep(None)));
                }
                if before.apple_music.cache_track_in_ram != apple_music.cache_track_in_ram {
                    tasks.push(self.update(Message::ToggleSlowNetwork));
                }
                if before.audio.gapless != audio.gapless {
                    tasks.push(self.update(Message::ToggleGapless));
                }
                if before.apple_music.preload_count != apple_music.preload_count {
                    tasks.push(self.update(Message::SetPreloadCount(apple_music.preload_count)));
                }
                if before.audio.restart_on_previous != audio.restart_on_previous {
                    tasks.push(self.update(Message::ToggleRestartOnPrevious));
                }
                if before.audio.autoplay != audio.autoplay {
                    // A searched song can already have recommendations despite
                    // autoplay being off. Toggling the queue would remove them.
                    if self.goes_on() == audio.autoplay {
                        self.services.config.lock().audio.autoplay = audio.autoplay;
                    } else {
                        tasks.push(self.update(Message::ToggleAutoplay));
                    }
                }
                Task::batch(tasks)
            }
            Page::Quality => {
                let output = if before.audio.output_mode != audio.output_mode {
                    // The mode change carries the selected device into its async
                    // reply. Ask for the default before it captures the old key.
                    {
                        let current = &mut self.services.config.lock().audio;
                        current.device = audio.device;
                        // As if it was Bit-perfect, which turns off either of the two.
                        current.exclusive_effects = audio.exclusive_effects;
                    }
                    self.update(Message::ToggleBitPerfect)
                } else if before.audio.device != audio.device {
                    self.update(Message::SelectDevice(audio.device))
                } else {
                    Task::none()
                };
                Task::batch([
                    output,
                    self.update(Message::SetVolumeStep(audio.volume_step)),
                    self.update(Message::SetFormat(apple_music.format)),
                ])
            }
            Page::Effects => {
                // Publish one complete tone. Setting the bands separately would
                // enable the EQ, even when the user had it switched off.
                {
                    let current = &mut self.services.config.lock().audio;
                    current.equalizer_on = audio.equalizer_on;
                    current.equalizer = audio.equalizer;
                    current.equalizer_preset = audio.equalizer_preset;
                    current.equalizer_expert = audio.equalizer_expert;
                    current.preamp = audio.preamp;
                    current.preamp_fit = audio.preamp_fit;
                    current.even_volume = audio.even_volume;
                    current.mono_audio = audio.mono_audio;
                    current.genre_equalizer = audio.genre_equalizer;
                    // SoundMsg::Effect would edit the current song's override.
                    current.effect = audio.effect;
                }
                self.sound.presets = Default::default();
                self.follow_effect();
                self.update_sound(SoundMsg::Points(audio.equalizer_points))
            }
            Page::Shortcuts => Task::batch([
                self.update(Message::SetMouseButtons(ui.mouse_buttons)),
                self.update(Message::SetWheelSpeed(ui.wheel_speed)),
                self.update(Message::SetDoubleClickSongs(ui.double_click_songs)),
            ]),
            Page::Immersive => Task::batch([
                self.update(Message::SetImmersive(ui.immersive)),
                self.update(Message::SetPlayerButtons {
                    immersive: true,
                    buttons: ui.immersive_buttons,
                }),
            ]),
            Page::MiniPlayer => self.update(Message::SetMiniPlayer(ui.mini_player)),
            Page::Library => {
                if self.history_mode == crate::HistoryMode::Detailed {
                    drop(self.update(Message::SetHistoryMode(crate::HistoryMode::Plays)));
                }
                let only_here = SessionState::default().add_only_here;
                Task::batch([
                    self.update(Message::Editor(EditorMessage::OnlyHere(only_here))),
                    self.update(Message::SetSyncMinutes(library.sync_minutes)),
                ])
            }
            _ => Task::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::preview_tests::services;
    use crate::song_sound::Sleep;
    use am_config::{AudioConfig, DesignStyle, MixLength, OutputMode, Transition};
    use am_core::effect::{Effect, SavedEffect};
    use am_core::equalizer::{SavedBands, SavedFilters};

    fn song(id: &str) -> am_core::Track {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": id, "artist": "", "album": "",
            "qualities": [], "has_lyrics": false, "is_favourite": false
        }))
        .expect("preview song")
    }

    #[tokio::test]
    async fn information_pages_leave_settings_alone() {
        let (mut app, _) = App::new(services().await);
        app.add_only_here = true;
        app.services.config.lock().ui.scale = 1.25;
        let before = app.config();
        for page in [Page::Integrations, Page::Advanced, Page::About] {
            assert!(!page.resettable());
            let _ = app.reset_settings(page);
            assert_eq!(app.config(), before);
            assert!(app.add_only_here);
        }
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn playback_keeps_the_queue_even_when_similar_songs_are_already_there() {
        let (mut app, _) = App::new(services().await);
        app.queue = vec![song("first")];
        app.queue_index = 0;
        app.mark_similar(vec![song("second")]);
        let queue = app.queue.clone();
        let _ = app.update(Message::SetSongButton(am_config::SongButton::Last));
        let _ = app.update(Message::SetArtistSpacing(true));
        assert!(app.space_artists);
        let _ = app.update(Message::SetQueueFirst(false));
        assert!(!app.queue_first);
        let _ = app.update(Message::ToggleSlowNetwork);
        let _ = app.update(Message::ToggleGapless);
        let _ = app.update(Message::SetPreloadCount(5));
        let _ = app.update_sound(SoundMsg::Sleep(Some(Sleep::EndOfSong)));
        {
            let audio = &mut app.services.config.lock().audio;
            audio.resume_last_queue = false;
            audio.autoplay = false;
            audio.transition = Transition::AutoMix;
            audio.mix_length = MixLength::Long;
            audio.fade_secs = 10.0;
        }
        assert!(app.goes_on() && !app.autoplay() && app.services.ram_cache.enabled());
        assert!(!app.config().audio.gapless && app.config().apple_music.preload_count == 5);
        let _ = app.reset_settings(Page::Playback);
        assert_eq!(app.config().ui.song_button, am_config::SongButton::Play);
        assert!(!app.space_artists);
        assert!(app.queue_first);
        assert!(!app.sleeps() && !app.services.ram_cache.enabled());
        assert!(app.config().audio.gapless && app.config().apple_music.preload_count == 2);
        assert_eq!(app.queue, queue);
        assert_eq!(
            app.config().audio,
            AudioConfig {
                resume_last_queue: false,
                ..AudioConfig::default()
            }
        );
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn effects_keep_saved_presets_and_the_current_songs_override() {
        let (mut app, _) = App::new(services().await);
        app.now = Some(song("one"));
        let own = Effect::new(0.8, 0.5);
        let _ = app.update_sound(SoundMsg::Effect(own));
        let _ = app.update_sound(SoundMsg::EffectOfSong(true));
        let _ = app.update_sound(SoundMsg::LateNight);
        let _ = app.update_sound(SoundMsg::Equalizer([2.0; 10]));
        let _ = app.update_sound(SoundMsg::LateNight);
        let _ = app.update_sound(SoundMsg::Expert(true));
        let _ = app.update_sound(SoundMsg::LateNight);
        let saved = SavedEffect {
            name: "Night".into(),
            effect: own,
        };
        let bands = SavedBands {
            name: "Car".into(),
            preamp: -2.0,
            gains: [1.0; 10],
        };
        let filters = SavedFilters {
            name: "Studio".into(),
            preamp: -4.0,
            points: vec![Default::default()],
        };
        {
            let audio = &mut app.services.config.lock().audio;
            audio.effect = Effect::new(1.2, 0.2);
            audio.effects.push(saved.clone());
            audio.band_presets.push(bands.clone());
            audio.filter_presets.push(filters.clone());
            audio.preamp = -3.0;
            audio.preamp_fit = true;
            audio.even_volume = true;
            audio.mono_audio = true;
            audio.volume = 0.4;
        }
        let _ = app.reset_settings(Page::Effects);
        assert_eq!(
            app.config().audio,
            AudioConfig {
                volume: 0.4,
                effects: vec![saved],
                band_presets: vec![bands],
                filter_presets: vec![filters],
                ..AudioConfig::default()
            }
        );
        assert_eq!(app.effect(), own);
        assert!(app.effect_for(Some(&song("two"))).is_plain());
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn quality_drops_the_old_device_before_requesting_shared_outputs() {
        let (mut app, _) = App::new(services().await);
        {
            let mut config = app.services.config.lock();
            config.apple_music.format = am_core::AudioFormat::Normal;
            config.audio.output_mode = OutputMode::Exclusive;
            config.audio.device = Some("preview".into());
            config.audio.volume_step = 0.1;
            config.audio.volume = 0.2;
        }
        // Leave the task that enumerates devices unstarted.
        drop(app.reset_settings(Page::Quality));
        assert_eq!(
            app.config().apple_music.format,
            am_core::AudioFormat::default()
        );
        assert_eq!(
            app.config().audio,
            AudioConfig {
                volume: 0.2,
                ..AudioConfig::default()
            }
        );
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn bit_perfect_and_match_sample_rate_turn_each_other_off() {
        let (mut app, _) = App::new(services().await);
        let on = |app: &App| {
            let audio = app.config().audio;
            (audio.is_bit_perfect(), audio.matches_rate())
        };
        // The tasks that enumerate devices are left unstarted.
        assert_eq!(on(&app), (false, false));
        drop(app.update(Message::ToggleMatchRate));
        assert_eq!(on(&app), (false, true));
        drop(app.update(Message::ToggleBitPerfect));
        assert_eq!(on(&app), (true, false));
        drop(app.update(Message::ToggleMatchRate));
        assert_eq!(on(&app), (false, true));
        drop(app.update(Message::ToggleMatchRate));
        assert_eq!(on(&app), (false, false));
        assert_eq!(app.config().audio, AudioConfig::default());

        drop(app.update(Message::ToggleMatchRate));
        drop(app.reset_settings(Page::Quality));
        assert_eq!(app.config().audio, AudioConfig::default());
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn general_appearance_immersive_and_library_have_independent_defaults() {
        let (mut app, _) = App::new(services().await);
        app.add_only_here = true;
        app.library.local_folders = vec!["Music".into()];
        {
            let mut config = app.services.config.lock();
            config.ui.language = Some("it".into());
            config.apple_music.language = "it".into();
            config.audio.resume_last_queue = false;
            config.ui.close_to_tray = true;
            config.ui.minimise_to_tray = true;
            config.ui.square_covers = true;
            config.ui.player_buttons.volume = false;
            config.ui.immersive_buttons.shuffle = false;
            config.ui.immersive.clock = false;
            config.ui.immersive.fullscreen = true;
            config.ui.mouse_buttons = am_config::MouseButtons::Song;
            config.ui.wheel_speed = am_config::WheelSpeed::Double;
            config.ui.double_click_songs = true;
            config.ui.font = Some("Example".into());
            config.ui.scale = 1.25;
            config.ui.design = DesignStyle::Solid;
            config
                .ui
                .playlist_sort
                .insert("one".into(), "title:asc".into());
        }
        let _ = app.reset_settings(Page::Appearance);
        let ui = app.config().ui;
        assert_eq!(
            (ui.scale, ui.font, ui.design),
            (1.0, None, DesignStyle::default())
        );
        assert!(!ui.square_covers);
        assert!(!ui.immersive.clock);
        assert!(ui.player_buttons.volume && !ui.immersive_buttons.shuffle);
        assert_eq!(ui.language.as_deref(), Some("it"));
        let _ = app.reset_settings(Page::General);
        let _ = app.reset_settings(Page::Immersive);
        assert_eq!(app.config().ui.mouse_buttons, am_config::MouseButtons::Song);
        assert_eq!(app.config().ui.wheel_speed, am_config::WheelSpeed::Double);
        assert!(app.config().ui.double_click_songs);
        let _ = app.reset_settings(Page::Shortcuts);
        let mut expected = Config::default();
        expected
            .ui
            .playlist_sort
            .insert("one".into(), "title:asc".into());
        assert_eq!(app.config(), expected);
        assert!(app.add_only_here);
        let _ = app.update(Message::SetSyncMinutes(60));
        let _ = app.reset_settings(Page::Library);
        assert!(!app.add_only_here);
        assert_eq!(app.library.local_folders, ["Music"]);
        assert_eq!(app.config(), expected);
        app.services.engine.shutdown();
    }
}
