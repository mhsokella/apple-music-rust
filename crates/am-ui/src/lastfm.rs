//! Optional Last.fm desktop connection. The UI dispatcher owns all state;
//! only the signed request and the reading of local tags leave that thread.

mod activity;
mod api;
mod favourites;
mod metadata;
mod play;
mod sharing;
mod store;
#[cfg(test)]
mod tests;
mod web;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{Datelike, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::{App, Message, Task};
use api::{Error, Reply, Request};
use favourites::PendingFavourite;
use play::{Play, Scrobble, Song};
use sharing::Rating;

pub(crate) use api::{link, Keys};
pub(crate) use metadata::{Exclusion, Timing};

const CAPACITY: usize = 500;
const MONTHLY_LIMIT: u32 = 50_000;

#[derive(Serialize, Deserialize)]
pub(crate) struct Profile {
    keys: Keys,
    pub(crate) name: String,
    session: String,
    #[serde(default)]
    manual_finish: bool,
    pub(crate) history: bool,
    pub(crate) now_playing: bool,
    pub(crate) local: bool,
    #[serde(default)]
    pub(crate) private: bool,
    #[serde(default)]
    pub(crate) cleanup: bool,
    #[serde(default)]
    pub(crate) sync_favourites: bool,
    // Some application registrations can scrobble but cannot rate tracks.
    #[serde(default)]
    pub(crate) love_unavailable: bool,
    #[serde(default)]
    pub(crate) timing: Timing,
    #[serde(default)]
    pub(crate) exclusions: Vec<Exclusion>,
    #[serde(default)]
    pub(crate) accepted: u64,
    queue: VecDeque<Scrobble>,
    month: u32,
    calls: u32,
    retry_at: i64,
}

impl Profile {
    fn new(keys: Keys, name: String, session: String) -> Self {
        Self {
            keys,
            name,
            session,
            manual_finish: false,
            history: true,
            now_playing: true,
            local: false,
            private: false,
            cleanup: false,
            sync_favourites: false,
            love_unavailable: false,
            timing: Timing::default(),
            exclusions: Vec::new(),
            accepted: 0,
            queue: VecDeque::new(),
            month: month(),
            calls: 2,
            retry_at: 0,
        }
    }

    fn sync_loves(&self) -> bool {
        self.sync_favourites && !self.love_unavailable
    }

    pub(crate) fn connected(&self) -> bool {
        !self.session.is_empty()
    }

    pub(crate) fn reconnect(&self) -> Action {
        if self.manual_finish {
            Action::Connect(self.keys.clone())
        } else {
            Action::WebConnect(self.keys.clone())
        }
    }

    pub(crate) fn waiting(&self) -> usize {
        self.queue.len()
    }

    pub(crate) fn has_local(&self) -> bool {
        self.queue.iter().any(|s| s.song.local)
    }

    pub(crate) fn limited(&self) -> bool {
        self.month == month() && self.calls >= MONTHLY_LIMIT
    }
}

fn month() -> u32 {
    let today = Utc::now();
    today.year() as u32 * 100 + today.month()
}

#[derive(Clone)]
pub enum Action {
    /// Compatibility with older personal registrations that require Finish.
    Connect(Keys),
    WebConnect(Keys),
    Finish,
    Cancel,
    Disconnect,
    History,
    NowPlaying,
    Local,
    Privacy,
    SharingPaused(bool),
    Cleanup,
    SyncFavourites,
    RetryLove,
    Timing(Timing),
    Exclude(Exclusion),
    RemoveExclusion(Exclusion),
    Love(u64, am_core::Id, Song, bool),
    FavouriteDone(u64, Option<Song>),
    PlayedFavourite(u64, bool),
    ClearPending,
    OpenApproval,
    Skip(u64),
    Tags(u64, Option<Song>),
    Answer(u64, Result<Reply, Error>),
    Retry,
}

// Messages may be printed in diagnostics. Even a failed request may contain
// a one-time token, a session or the user's own API secret.
impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Last.fm")
    }
}

struct Authorization {
    keys: Keys,
    web: bool,
    token: Option<String>,
}

#[derive(Clone, Copy)]
enum Kind {
    Authentication,
    NowPlaying,
    Scrobble(usize),
    Rating(u64),
}

struct Flight {
    id: u64,
    kind: Kind,
    // Dropping this cancels a request on sign-out, even before it starts.
    _cancel: oneshot::Sender<()>,
}

#[derive(Clone, Copy, PartialEq)]
enum StorageFailure {
    Read,
    Save,
    Remove,
}

pub(crate) struct LastFm {
    path: PathBuf,
    pub(crate) profile: Option<Profile>,
    auth: Option<Authorization>,
    flight: Option<Flight>,
    sequence: u64,
    next: Instant,
    failures: u32,
    error: Option<Error>,
    storage: Option<StorageFailure>,
    play: Play,
    generation: u64,
    ready: bool,
    expected: Option<String>,
    read_tags: bool,
    pub(crate) sharing_paused: bool,
    pub(crate) love_on_connect: bool,
    pending_favourites: VecDeque<PendingFavourite>,
    ratings: VecDeque<Rating>,
    feedback: Option<&'static str>,
    #[cfg(test)]
    endpoint: Option<String>,
    #[cfg(test)]
    browser: Option<tokio::sync::mpsc::UnboundedSender<String>>,
}

impl LastFm {
    pub(crate) fn load(dir: &Path) -> Self {
        let path = dir.join("lastfm.dat");
        let saved = store::read(&path);
        Self {
            path,
            storage: saved.is_err().then_some(StorageFailure::Read),
            profile: saved.unwrap_or_default(),
            auth: None,
            flight: None,
            sequence: 0,
            next: Instant::now(),
            failures: 0,
            error: None,
            play: Play::default(),
            generation: 0,
            ready: false,
            expected: None,
            read_tags: false,
            sharing_paused: false,
            love_on_connect: true,
            pending_favourites: VecDeque::new(),
            ratings: VecDeque::new(),
            feedback: None,
            #[cfg(test)]
            endpoint: None,
            #[cfg(test)]
            browser: None,
        }
    }

    pub(crate) fn storage_failed(&self) -> bool {
        self.storage.is_some()
    }

    fn save(&mut self) {
        if let Some(profile) = &self.profile {
            self.storage = store::save(&self.path, profile)
                .err()
                .map(|_| StorageFailure::Save);
            // If an opt-out cannot be saved, an older on-disk profile
            // must not silently resume sharing after a restart.
            if self.storage.is_some() {
                store::require_reconnect(&self.path);
            }
        }
    }

    fn retry(&mut self) {
        match self.storage {
            Some(StorageFailure::Read) => {
                if let Ok(saved) = store::read(&self.path) {
                    self.profile = saved;
                    if let Some(profile) = &mut self.profile {
                        profile.session.clear();
                    }
                    self.storage = None;
                }
            }
            Some(StorageFailure::Save) => self.save(),
            Some(StorageFailure::Remove) => self.disconnect(),
            None => {}
        }
    }

    pub(crate) fn account_changed(&mut self) {
        // An unreadable file is not proof that the connection is gone.
        // Never discard it automatically or on a retry of the read.
        if self.storage == Some(StorageFailure::Read) {
            store::require_reconnect(&self.path);
        } else {
            self.disconnect();
        }
    }

    fn disconnect(&mut self) {
        self.ratings.clear();
        self.pending_favourites.clear();
        self.love_on_connect = true;
        self.feedback = None;
        self.flight = None;
        self.failures = 0;
        self.auth = None;
        self.error = None;
        self.forget_play();
        if self.profile.take().is_some() || self.storage_failed() {
            self.storage = store::remove(&self.path)
                .err()
                .map(|_| StorageFailure::Remove);
        }
    }

    pub(crate) fn needs_keys(&self) -> bool {
        self.error == Some(Error::Keys)
    }

    pub(crate) fn authorizing(&self) -> bool {
        self.auth.is_some()
    }

    pub(crate) fn waiting_for_browser(&self) -> bool {
        self.auth.as_ref().is_some_and(|auth| auth.web)
    }

    /// A service-requested retry delay must not queue a browser launch minutes
    /// after the listener pressed Connect. The normal one-second spacing is fine.
    pub(crate) fn sign_in_wait(&self) -> Option<u64> {
        if self.flight.is_some() || self.profile.as_ref().is_some_and(Profile::connected) {
            return None;
        }
        let wait = self.next.saturating_duration_since(Instant::now());
        (wait > Duration::from_secs(1)).then(|| wait.as_millis().div_ceil(1000) as u64)
    }

    pub(crate) fn can_finish(&self) -> bool {
        self.auth.as_ref().is_some_and(|a| a.token.is_some())
            && self.flight.is_none()
            && self.sign_in_wait().is_none()
    }

    #[cfg(test)]
    pub(crate) fn preview(&mut self, track: &am_core::Track) {
        self.profile = Some(Profile::new(
            Keys::default(),
            "Aurora".into(),
            "preview".into(),
        ));
        self.play.song = Song::catalogue(track);
        self.profile.as_mut().unwrap().sync_favourites = self.love_on_connect;
    }

    pub(crate) fn notice(&self) -> Option<&'static str> {
        use crate::lang::tr;
        if self.storage_failed() {
            return Some(tr(
                "Can’t read or save the Last.fm connection on this device.",
            ));
        }
        if self.profile.as_ref().is_some_and(Profile::limited) {
            return Some(tr("Last.fm’s monthly request limit has been reached."));
        }
        Some(match self.error? {
            Error::Offline(_) if self.profile.as_ref().is_some_and(Profile::connected) => {
                tr("Last.fm is unavailable. Pending scrobbles will be sent later.")
            }
            Error::Offline(_) => tr("Can’t reach Last.fm. Please try again later."),
            Error::Keys => tr("Check your Last.fm API key and shared secret."),
            Error::Pro => {
                tr("The owner of this Last.fm application needs an active Pro subscription.")
            }
            Error::Approval => tr("Approve access in your browser first."),
            Error::Expired | Error::Session => tr("Reconnect to Last.fm to continue."),
            Error::Rejected => tr("Last.fm didn’t accept the request."),
            Error::Browser => tr("Couldn’t open the browser. Try connecting again."),
            Error::Callback => tr("Couldn’t start local approval. Try connecting again."),
            Error::TimedOut => tr("Approval timed out. Connect again to open a new request."),
        })
    }

    /// The UI can show a new title before the new decoder is ready. Ignore
    /// the previous deck's remaining positions until Prepared arrives.
    pub(crate) fn new_song(&mut self) {
        self.ready = false;
        self.expected = None;
        // A live request belongs to this play only. A scrobble batch is
        // independent of the current deck and must be allowed to finish.
        if matches!(self.flight.as_ref().map(|f| f.kind), Some(Kind::NowPlaying)) {
            self.flight = None;
        }
        self.forget_play();
    }

    /// A previous load or an output change may still have a Prepared event
    /// in the channel. Match the label the engine takes from this source.
    pub(crate) fn expect_deck(&mut self, label: String) {
        self.ready = false;
        self.expected = Some(label);
    }

    pub(crate) fn deck_ready(&mut self, label: &str) {
        if self.expected.as_deref() == Some(label) {
            self.prepared();
        } else if self.ready {
            // The same song on another output keeps its receipt and time.
            self.interrupt();
        }
    }

    fn forget_play(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.play = Play::default();
        self.read_tags = false;
    }

    /// Restart measurement without making a skipped or submitted play
    /// eligible again when sharing is switched off and back on.
    fn reset_sharing(&mut self) {
        let before = std::mem::take(&mut self.play);
        self.forget_play();
        self.play.submitted = before.submitted;
        self.play.skipped = before.skipped;
        self.play.accepted = before.accepted;
        self.play.love_checked = before.love_checked;
    }

    pub(crate) fn prepared(&mut self) {
        self.expected = None;
        self.ready = true;
    }

    pub(crate) fn interrupt(&mut self) {
        self.play.interrupt();
    }

    pub(crate) fn skip_action(&self) -> Option<Action> {
        let profile = self.profile.as_ref()?;
        (self.sharing() && profile.history && self.play.may_skip())
            .then_some(Action::Skip(self.generation))
    }

    pub(crate) fn song_link(&self, track: &am_core::Track) -> Option<String> {
        if !self.sharing() {
            return None;
        }
        let profile = self.profile.as_ref()?;
        let song = Song::catalogue(track)?;
        if profile.excludes(&song) {
            return None;
        }
        let song = song.outbound(profile.cleanup);
        Some(link(&["music", &song.artist, "_", &song.title]))
    }

    pub(crate) fn position(
        &mut self,
        current: Option<&am_core::Track>,
        position: u64,
        duration: Option<u64>,
        station: bool,
    ) {
        let Some(profile) = self.profile.as_mut().filter(|p| p.connected()) else {
            return;
        };
        let Some(track) = current else { return };
        let local = am_catalog::is_local(track.id.as_str());
        if !self.ready
            || self.sharing_paused
            || profile.private
            || self.play.excluded
            || self.storage.is_some()
            || !(profile.history
                || profile.now_playing
                || profile.sync_loves()
                || local && profile.local)
            || (local && !profile.local)
            || am_applemusic::radio::is_radio(track.id.as_str())
        {
            return;
        }
        self.play.observe(
            position,
            Instant::now(),
            Utc::now().timestamp().max(0) as u64,
        );
        if !local && self.play.start.is_some() && self.play.song.is_none() {
            self.play.song = Song::catalogue(track);
            self.play.excluded = self.play.song.as_ref().is_some_and(|s| profile.excludes(s));
            if self.play.excluded {
                self.play.reset_history();
                return;
            }
        }
        if let Some(song) = &mut self.play.song {
            song.duration_ms = duration.filter(|&ms| ms > 0).or(song.duration_ms);
        }
        if profile.history {
            self.play.timing = profile.timing;
            if let Some(heard) = self.play.scrobble(station) {
                if profile.queue.len() == CAPACITY {
                    // Keep the in-flight head intact. The oldest unsent play
                    // outside that batch makes room during prolonged outages.
                    let first = match self.flight.as_ref().map(|f| f.kind) {
                        Some(Kind::Scrobble(count)) => count,
                        _ => 0,
                    };
                    profile.queue.remove(first);
                }
                profile.queue.push_back(heard);
                self.save();
            }
        }
    }

    fn request(&mut self, request: Request) -> Task<Message> {
        if self.sharing_paused
            || self.flight.is_some()
            || (!matches!(request, Request::Token | Request::Session(_)) && !self.sharing())
        {
            return Task::none();
        }
        let (keys, session, kind) = match &request {
            Request::Token | Request::Session(_) => {
                let Some(auth) = &self.auth else {
                    return Task::none();
                };
                (auth.keys.clone(), String::new(), Kind::Authentication)
            }
            _ => {
                let Some(profile) = &mut self.profile else {
                    return Task::none();
                };
                if profile.month != month() {
                    profile.month = month();
                    profile.calls = 0;
                }
                profile.calls += 1;
                let kind = match &request {
                    Request::Scrobble(batch) => Kind::Scrobble(batch.len()),
                    Request::Rate(id, ..) => Kind::Rating(*id),
                    _ => Kind::NowPlaying,
                };
                let keys = profile.keys.clone();
                let session = profile.session.clone();
                self.save();
                if self.storage_failed() {
                    return Task::none();
                }
                (keys, session, kind)
            }
        };
        let id = self.sequence.wrapping_add(1);
        self.sequence = id;
        let (cancel, cancelled) = oneshot::channel();
        self.flight = Some(Flight {
            id,
            kind,
            _cancel: cancel,
        });
        let start = self.next.max(Instant::now());
        self.next = start + Duration::from_secs(1);
        let browser = matches!(request, Request::Token) && self.waiting_for_browser();
        #[cfg(test)]
        let opener = self.browser.clone();
        let endpoint = api::API.to_string();
        #[cfg(test)]
        let endpoint = self.endpoint.clone().unwrap_or(endpoint);
        Task::perform(
            async move {
                tokio::select! {
                    biased;
                    _ = cancelled => Err(Error::Rejected),
                    result = async {
                        tokio::time::sleep_until(start.into()).await;
                        let request = if browser {
                            let token = web::approve_with(&keys.key, |url| {
                                #[cfg(not(test))]
                                { am_platform::open_url(url).is_ok() }
                                #[cfg(test)]
                                { opener.is_some_and(|tx| tx.send(url.to_owned()).is_ok()) }
                            }).await?;
                            Request::Session(token)
                        } else {
                            request
                        };
                        request.send(keys, session, &endpoint).await
                    } => result,
                }
            },
            move |result| Message::LastFm(Action::Answer(id, result)),
        )
    }

    /// Only one HTTP call at a time. Live updates are ephemeral. History is
    /// sent oldest first in batches of at most 50, including after a restart.
    fn send_due(&mut self, playing: bool) -> Option<Task<Message>> {
        let profile = self.profile.as_ref()?;
        if !self.sharing()
            || self.flight.is_some()
            || (self.ratings.is_empty()
                && profile.queue.is_empty()
                && (!playing
                    || self.play.announced
                    || !profile.now_playing
                    || self.play.start.is_none()))
            || self.next > Instant::now()
            || profile.retry_at > Utc::now().timestamp()
            || profile.limited()
        {
            return None;
        }
        if let Some(rating) = self.ratings.front() {
            return Some(self.request(Request::Rate(
                rating.id,
                rating.song.clone().outbound(profile.cleanup),
                rating.love,
            )));
        }
        if playing
            && profile.now_playing
            && !self.play.excluded
            && !self.play.announced
            && self.play.start.is_some()
        {
            if let Some(song) = &self.play.song {
                self.play.announced = true;
                return Some(
                    self.request(Request::NowPlaying(song.clone().outbound(profile.cleanup))),
                );
            }
        }
        if profile.history && !profile.queue.is_empty() {
            // Keep a batch to one origin so opting out of local files can
            // cancel it without resending catalogue plays already in flight.
            let local = profile.queue[0].song.local;
            let batch = profile
                .queue
                .iter()
                .take(api::BATCH)
                .take_while(|item| item.song.local == local)
                .cloned()
                .map(|mut item| {
                    item.song = item.song.outbound(profile.cleanup);
                    item
                })
                .collect();
            return Some(self.request(Request::Scrobble(batch)));
        }
        None
    }

    fn answer(&mut self, id: u64, result: Result<Reply, Error>, open: impl FnOnce(&str) -> bool) {
        if self.flight.as_ref().is_none_or(|flight| flight.id != id) {
            return;
        }
        let flight = self.flight.take().unwrap();
        self.error = result.as_ref().err().copied();
        if matches!(flight.kind, Kind::Authentication) {
            if let Err(Error::Offline(wait)) = result {
                self.next = self
                    .next
                    .max(Instant::now() + Duration::from_secs(wait.min(86_400)));
            }
            let Some(auth) = &mut self.auth else { return };
            match result {
                Ok(Reply::Token(token)) => {
                    let url = auth.keys.approval_url(&token);
                    // Keep the request available for Open Browser even if
                    // the system could not launch a browser the first time.
                    auth.token = Some(token);
                    if !open(&url) {
                        self.error = Some(Error::Browser);
                    }
                }
                Ok(Reply::Session { name, key }) => {
                    let keys = auth.keys.clone();
                    let manual_finish = !auth.web;
                    let calls = if manual_finish { 2 } else { 1 };
                    self.auth = None;
                    self.forget_play();
                    self.failures = 0;
                    // A renewed session may drain its own queue. A different
                    // Last.fm account starts with fresh privacy settings.
                    let same = self
                        .profile
                        .as_mut()
                        .filter(|p| p.name.eq_ignore_ascii_case(&name));
                    if let Some(profile) = same {
                        profile.session = key;
                        profile.love_unavailable = false;
                        profile.keys = keys;
                        profile.retry_at = 0;
                        profile.manual_finish = manual_finish;
                        profile.calls = profile.calls.saturating_add(calls);
                    } else {
                        let mut profile = Profile::new(keys, name, key);
                        profile.manual_finish = manual_finish;
                        profile.calls = calls;
                        profile.sync_favourites = self.love_on_connect;
                        self.profile = Some(profile);
                    }
                    self.save();
                }
                Err(Error::Approval | Error::Offline(_)) if auth.token.is_some() => {}
                _ => self.auth = None,
            }
            return;
        }
        if let Kind::Rating(id) = flight.kind {
            if matches!(result, Err(Error::Pro)) {
                self.pause_love();
                return;
            }
            self.rating_answer(id, matches!(result, Ok(Reply::Rated)));
        }
        let Some(profile) = &mut self.profile else {
            return;
        };
        match result {
            Err(Error::Offline(wait)) => {
                let delay = (30u64 << self.failures.min(6)).max(wait);
                self.failures = self.failures.saturating_add(1);
                profile.retry_at = Utc::now()
                    .timestamp()
                    .saturating_add(i64::try_from(delay).unwrap_or(i64::MAX));
            }
            Err(Error::Session | Error::Pro | Error::Keys) => {
                profile.session.clear();
                self.ratings.clear();
                self.pending_favourites.clear();
                self.forget_play();
            }
            reply => {
                self.failures = 0;
                profile.retry_at = 0;
                // Filtered tracks and permanent failures don't block the next
                // batch and must never be retried as though they were offline.
                if let Kind::Scrobble(count) = flight.kind {
                    if let Ok(Reply::Scrobbled { ignored }) = reply {
                        profile.accepted = profile
                            .accepted
                            .saturating_add(count.saturating_sub(ignored) as u64);
                    }
                    if matches!(reply, Ok(Reply::Scrobbled { ignored: 0 }))
                        && profile
                            .queue
                            .iter()
                            .take(count)
                            .any(|s| self.play.matches(s))
                    {
                        self.play.accepted = true;
                    }
                    profile.queue.drain(..count);
                    if matches!(reply, Ok(Reply::Scrobbled { ignored: 1.., .. })) {
                        self.error = Some(Error::Rejected);
                    }
                }
            }
        }
        self.save();
    }

    pub(crate) fn update(&mut self, action: Action) -> Task<Message> {
        if self.sharing_paused
            && !matches!(
                action,
                Action::SharingPaused(_)
                    | Action::Cancel
                    | Action::Disconnect
                    | Action::Retry
                    | Action::RemoveExclusion(_)
            )
        {
            return Task::none();
        }
        let web = matches!(action, Action::WebConnect(_));
        match action {
            Action::Connect(keys) | Action::WebConnect(keys) => {
                if self.storage_failed()
                    || self.auth.is_some()
                    || self.profile.as_ref().is_some_and(Profile::connected)
                    || self.sign_in_wait().is_some()
                {
                    return Task::none();
                }
                if !keys.valid() {
                    self.error = Some(Error::Keys);
                    return Task::none();
                }
                self.error = None;
                self.auth = Some(Authorization {
                    keys,
                    web,
                    token: None,
                });
                return self.request(Request::Token);
            }
            Action::Finish if self.can_finish() => {
                self.error = None;
                let token = self.auth.as_ref().unwrap().token.clone().unwrap();
                return self.request(Request::Session(token));
            }
            Action::Cancel if !self.profile.as_ref().is_some_and(Profile::connected) => {
                self.auth = None;
                self.flight = None;
                self.error = None;
            }
            Action::Privacy => self.toggle_privacy(),
            Action::SharingPaused(paused) => self.set_sharing_paused(paused),
            Action::Cleanup | Action::Timing(_) | Action::SyncFavourites | Action::RetryLove => {
                self.settings(action)
            }
            Action::Exclude(rule) => self.exclude(rule),
            Action::RemoveExclusion(rule) => self.remove_exclusion(&rule),
            Action::Love(generation, track, song, love) if generation == self.generation => {
                self.explicit_rating(&track);
                self.queue_rating(song, love, false);
            }
            Action::FavouriteDone(id, song) => self.favourite_done(id, song),
            Action::PlayedFavourite(id, favourite) => self.played_favourite(id, favourite),
            Action::ClearPending => self.clear_pending(),
            Action::OpenApproval => self.open_approval(),
            Action::Disconnect => self.disconnect(),
            Action::Retry => self.retry(),
            Action::Answer(id, result) => {
                self.answer(id, result, |url| am_platform::open_url(url).is_ok())
            }
            Action::Tags(generation, song)
                if generation == self.generation && self.sharing() && self.read_tags =>
            {
                self.play.excluded = song
                    .as_ref()
                    .is_some_and(|s| self.profile.as_ref().is_some_and(|p| p.excludes(s)));
                self.play.song = song;
                if self.play.excluded {
                    self.play.reset_history();
                }
            }
            Action::Skip(generation) if generation == self.generation => self.play.skipped = true,
            Action::History | Action::Local | Action::NowPlaying => {
                let Some(profile) = &mut self.profile else {
                    return Task::none();
                };
                let sending = self.flight.as_ref().map(|f| f.kind);
                let cancel = match action {
                    Action::History => {
                        profile.history = !profile.history;
                        profile.queue.clear();
                        self.play.reset_history();
                        matches!(sending, Some(Kind::Scrobble(_)))
                    }
                    Action::Local => {
                        profile.local = !profile.local;
                        let local = self.read_tags;
                        let sending_local = profile.queue.front().is_some_and(|s| s.song.local);
                        profile.queue.retain(|p| !p.song.local);
                        self.pending_favourites
                            .retain(|p| !am_catalog::is_local(p.track.as_str()));
                        self.cancel_ratings(|r| r.song.local);
                        if local {
                            self.reset_sharing();
                        }
                        match sending {
                            Some(Kind::Scrobble(_)) => sending_local,
                            Some(Kind::NowPlaying) => local,
                            _ => false,
                        }
                    }
                    _ => {
                        profile.now_playing = !profile.now_playing;
                        matches!(sending, Some(Kind::NowPlaying))
                    }
                };
                if cancel {
                    self.flight = None;
                }
                self.save();
            }
            _ => {}
        }
        Task::none()
    }
}

impl App {
    pub(crate) fn lastfm_position(&mut self, position: u64, duration: Option<u64>) {
        let Some(profile) = self.lastfm.profile.as_ref() else {
            return;
        };
        if !self.lastfm.sharing()
            || !(profile.history || profile.now_playing || profile.local || profile.sync_loves())
            || self.transport != am_audio::Transport::Playing
            || self.library_link.blocked()
            || self.video.open.is_some()
            || self.is_remote_controlling()
        {
            self.lastfm.interrupt();
            return;
        }
        // Bit-perfect output bypasses the effects mixer. Use what the sink
        // actually opened, including shared fallback after a refusal.
        self.lastfm.play.speed = if self.path.skips_effects() {
            None
        } else {
            Some(self.effect().speed)
        };
        self.lastfm.position(
            self.now.as_ref(),
            position,
            duration,
            self.station.is_some(),
        );
    }

    /// Runs on the regular dispatcher tick, even when the window is hidden.
    /// No connection means no metadata lookup, disk writes or HTTP traffic.
    pub(crate) fn follow_lastfm(&mut self) -> Option<Task<Message>> {
        let remote = self.is_remote_controlling();
        let playing = self.transport == am_audio::Transport::Playing
            && self.video.open.is_none()
            && !self.library_link.blocked()
            && !remote;
        let service = &mut self.lastfm;
        if !service.sharing() {
            return None;
        }
        let profile = service.profile.as_ref()?;
        if playing
            && profile.local
            && !service.read_tags
            && service.play.start.is_some()
            && service.play.song.is_none()
        {
            if let Some(row) = self
                .now
                .as_ref()
                .and_then(|t| am_catalog::local_row(t.id.as_str()))
            {
                service.read_tags = true;
                let generation = service.generation;
                let catalog = self.services.catalog.clone_refs();
                return Some(Task::perform(
                    favourites::local_tags(catalog, row),
                    move |song| Message::LastFm(Action::Tags(generation, song)),
                ));
            }
        }
        if playing
            && profile.sync_loves()
            && !service.play.love_checked
            && !service.play.excluded
            && service.play.start.is_some()
            && service.play.song.is_some()
            && service.play.listened >= Duration::from_secs(2)
        {
            if let Some(task) = self.check_played_favourite() {
                return Some(task);
            }
        }
        self.lastfm.send_due(playing)
    }
}
