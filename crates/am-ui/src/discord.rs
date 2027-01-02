//! Optional Discord Rich Presence. Only the desktop dispatcher owns an IPC
//! connection, so the status also follows playback with the window minimised.
mod clock;
mod content;
mod ipc;
mod links;
#[cfg(test)]
mod tests;
mod words;

use std::time::Instant;

use am_audio::Transport;
use am_config::{DiscordConfig, DiscordPause};
use am_core::{SourceQuality, Track};
use tokio::sync::mpsc::UnboundedSender;

use crate::{lang, App, Message};
use clock::Clock;
pub(crate) use content::valid_template;
use content::{excluded, Content, Progress};
pub(crate) use words::sung_now;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Waiting,
    Ready,
    Sharing,
    Rejected,
}

/// The public ID of this player's own Discord application.
const APPLICATION_ID: &str = "1588044532501577780";

pub(crate) fn application_id(config: &DiscordConfig) -> &str {
    if config.application_id.is_empty() {
        // A build may name another one. An empty variable is not a choice.
        option_env!("AM_DISCORD_APPLICATION_ID")
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or(APPLICATION_ID)
    } else {
        config.application_id.trim()
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    (17..=20).contains(&id.len())
        && !id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok()
}

/// No network, IPC or artwork requests. Private sources only show sample data.
pub(crate) struct Preview<'a> {
    pub content: Content<'a>,
    pub sample: bool,
    pub hidden: bool,
    /// Elapsed and total milliseconds for Discord's live listening bar.
    pub time: Option<(u64, u64)>,
}

fn static_time(app: &App, show_time: bool) -> Progress {
    Progress::Paused(show_time.then(|| (app.position_ms, app.duration_ms())))
}

fn playback_speed(app: &App) -> f32 {
    if app.path.skips_effects() {
        1.0
    } else {
        app.effect().speed
    }
}

/// Discord advances at wall-clock speed. Show the same elapsed and remaining
/// times locally, including when the audio is playing faster or slower.
fn listening_time(pos: u64, length: u64, speed: f32) -> Option<(u64, u64)> {
    if pos >= length || !speed.is_finite() || speed <= 0.0 {
        return None;
    }
    let scaled = |ms: u64| (ms as f64 / f64::from(speed)).round() as u64;
    Some((scaled(pos), scaled(length - pos)))
}

pub(crate) fn preview<'a>(app: &'a App, settings: &DiscordConfig) -> Preview<'a> {
    let song = eligible(app);
    let paused = app.transport == Transport::Paused;
    let hidden = song.is_some_and(|(track, _)| {
        excluded(track, settings) || (paused && settings.paused == DiscordPause::Hide)
    });
    if let Some((track, source)) = song.filter(|_| !hidden) {
        let progress = if paused {
            static_time(app, settings.progress)
        } else {
            Progress::Playing(None)
        };
        Preview {
            content: Content::song(
                track,
                settings,
                source,
                progress,
                sung_now(app, settings),
                &app.library.recent_albums,
            ),
            sample: false,
            hidden,
            time: app
                .duration_ms()
                .filter(|_| !paused && settings.progress)
                .and_then(|d| listening_time(app.position_ms, d, playback_speed(app)))
                .map(|(elapsed, left)| (elapsed, elapsed.saturating_add(left))),
        }
    } else {
        Preview {
            content: Content::example(settings),
            sample: true,
            hidden,
            time: settings.progress.then_some((68_000, 214_000)),
        }
    }
}

#[derive(Default)]
pub(crate) struct Presence {
    worker: Option<ipc::Worker>,
    clock: Clock,
    // Compare borrowed metadata first. No JSON, artwork URL expansion or
    // socket writes while an ordinary track advances.
    sent: Option<Displayed>,
}

#[derive(PartialEq)]
struct Displayed {
    track: Track,
    progress: Option<Progress>,
    source: SourceQuality,
    settings: DiscordConfig,
    words: Option<String>,
    country: String,
    cover_revision: Option<u64>,
    language: usize,
}

impl Presence {
    pub(crate) fn sync(&mut self, app: &App, input: &UnboundedSender<Message>) {
        let config = app.services.config.lock();
        let settings = &config.discord;
        if config.paused_sharing || !settings.enabled || !valid_id(application_id(settings)) {
            if self.worker.is_some() {
                *self = Self::default();
            }
            return;
        }
        let id = application_id(settings);
        let client = settings.client;
        if self
            .worker
            .as_ref()
            .is_none_or(|worker| worker.id != id || worker.client != client)
        {
            self.clock = Clock::default();
            self.sent = None;
            self.worker = Some(ipc::Worker::new(id, client, input.clone()));
        }
        drop(config);
        let Some(worker) = &self.worker else { return };
        let Some((track, source)) = eligible(app) else {
            self.clock = Clock::default();
            if self.sent.take().is_some_and(|last| last.progress.is_some()) {
                worker.publish(None);
            }
            return;
        };
        let config = app.services.config.lock();
        let settings = &config.discord;
        // Only match the filters once per song or preferences change. This
        // includes excluded songs while they continue to play.
        let language = lang::current();
        let previous = self.sent.as_ref().filter(|last| {
            last.language == language
                && last
                    .cover_revision
                    .is_none_or(|revision| revision == app.library_revision)
                && &last.track == track
                && &last.settings == settings
                && &last.source == source
        });
        if previous.is_some_and(|last| last.progress.is_none()) {
            return;
        }
        if previous.is_none() && excluded(track, settings) {
            self.clock = Clock::default();
            if self
                .sent
                .as_ref()
                .is_some_and(|last| last.progress.is_some())
            {
                worker.publish(None);
            }
            self.sent = Some(Displayed {
                track: track.clone(),
                settings: settings.clone(),
                source: *source,
                progress: None,
                words: None,
                country: String::new(),
                cover_revision: None,
                language,
            });
            return;
        }
        let playing = app.transport == Transport::Playing;
        if !self
            .clock
            .visible(track.id.as_str(), playing, settings.paused, Instant::now())
        {
            if self.sent.take().is_some_and(|last| last.progress.is_some()) {
                worker.publish(None);
            }
            return;
        }
        let show_time = settings.progress;
        let words = sung_now(app, settings);
        drop(config);
        let progress = if !playing {
            static_time(app, show_time)
        } else if show_time {
            Progress::Playing(self.clock.timeline(
                app.position_ms,
                app.duration_ms().unwrap_or(0),
                playback_speed(app),
                chrono::Utc::now().timestamp_millis(),
            ))
        } else {
            Progress::Playing(None)
        };
        let country_guard = app.services.storefront.lock();
        if previous.is_some_and(|last| {
            last.progress == Some(progress)
                && last.words.as_deref() == words
                && last.country == country_guard.0
        }) {
            return;
        }
        let country = country_guard.0.clone();
        drop(country_guard);
        let settings = app.services.config.lock().discord.clone();
        let content = Content::song(
            track,
            &settings,
            source,
            progress,
            words,
            &app.library.recent_albums,
        );
        worker.publish(Some(content.activity(&country, progress)));
        self.sent = Some(Displayed {
            cover_revision: content.cover_revision(track, app.library_revision),
            track: track.clone(),
            source: *source,
            settings,
            words: words.map(Into::into),
            progress: Some(progress),
            country,
            language,
        });
    }

    pub(crate) async fn shutdown(self) {
        if let Some(worker) = self.worker {
            worker.shutdown().await;
        }
    }
}

/// Do not send restored cursors, local files, broadcast streams or video
/// metadata. A selected song is not proof of playback until the deck opens.
pub(crate) fn eligible(app: &App) -> Option<(&Track, &SourceQuality)> {
    let track = app.now.as_ref()?;
    if app.library_link.blocked()
        || app.is_remote_controlling()
        || app.services.apple.read().is_none()
        || app.video.open.is_some()
        || app.pending_restore.is_some()
        || !matches!(app.transport, Transport::Playing | Transport::Paused)
        || (app.transport == Transport::Playing && app.position_ms == 0)
        || app.on_radio()
        || am_catalog::is_local(track.id.as_str())
        || track.title.trim().is_empty()
        || track.artist.trim().is_empty()
    {
        return None;
    }
    Some((track, app.path.source.as_ref()?))
}
