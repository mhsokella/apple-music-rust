//! Application configuration.
//!
//! One rule governs this crate: **every user-visible knob is a typed value with a
//! documented default**, never a `toml::Value` looked up by string. Unknown keys in
//! the file are reported, not silently ignored, so a typo cannot turn into a
//! mysteriously ignored setting.
//!
//! The file is optional. A missing or corrupt file yields defaults plus a warning;
//! the app is always startable.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

pub mod location;

use am_core::effect::{Effect, SavedEffect};
use am_core::equalizer::{SavedBands, SavedFilters};
use am_core::{AudioFormat, CoreError, SampleKind};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Output path selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputMode {
    /// Let the OS mixer convert. Works everywhere, never bit-perfect.
    #[default]
    Shared,
    /// Claim the device in exclusive mode and match its format per track.
    Exclusive,
}

impl OutputMode {
    pub const fn is_exclusive(self) -> bool {
        matches!(self, OutputMode::Exclusive)
    }
}

/// Playback behaviour that is mutually exclusive with bit-perfect output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackMode {
    /// Untouched sample path: no DSP, no volume, no crossfade.
    #[default]
    PureLossless,
    /// Transitions between tracks are computed and applied by the automix engine.
    Automix,
}

impl PlaybackMode {
    pub const fn is_pure(self) -> bool {
        matches!(self, PlaybackMode::PureLossless)
    }
}

/// Audio section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    pub output_mode: OutputMode,
    /// In exclusive mode, keep the equalizer, the effects and the even volume: the
    /// device follows the rate of the song, but the samples change.
    #[serde(skip_serializing_if = "is_off")]
    pub exclusive_effects: bool,
    pub mode: PlaybackMode,
    /// Digital gain, applied only when it is not exactly 1.0.
    pub volume: f32,
    /// Part of the volume slider moved by one scroll wheel notch or keyboard shortcut.
    pub volume_step: f32,
    /// Preferred device by stable name. `None` follows the OS default.
    pub device: Option<String>,
    /// Frames the decoder keeps ahead of the output thread.
    pub buffer_frames: u32,
    /// Allow formats different from the device's native one (forces conversion).
    pub allow_conversion: bool,
    /// Tolerate sealing the device when another app holds it.
    pub exclusive_fallback: bool,
    /// Preferred ceiling for source selection, lowest acceptable tier.
    pub minimum_tier: Option<String>,
    /// Resume playback of the queue on start.
    pub resume_last_queue: bool,
    /// Let Previous restart the current song after three seconds.
    #[serde(skip_serializing_if = "is_off")]
    pub restart_on_previous: bool,
    /// Go on with similar songs when the queue ends.
    pub autoplay: bool,
    /// How one song gives way to the next. Like its length, written only when
    /// it is not the default, for the versions that do not know it.
    #[serde(skip_serializing_if = "Transition::is_default")]
    pub transition: Transition,
    /// Play consecutive songs without silence when `transition` is `none` (or in exclusive mode).
    #[serde(default = "default_gapless", skip_serializing_if = "is_true")]
    pub gapless: bool,
    /// Seconds two songs overlap when fading.
    #[serde(skip_serializing_if = "is_usual_fade")]
    pub fade_secs: f32,
    /// How long the passages of AutoMix are.
    #[serde(skip_serializing_if = "MixLength::is_default")]
    pub mix_length: MixLength,
    #[serde(skip_serializing_if = "is_off")]
    pub equalizer_on: bool,
    /// Decibels for each of its bands, from the lowest.
    #[serde(skip_serializing_if = "is_flat")]
    pub equalizer: [f32; 10],
    /// Built-in DSP preset active alongside the equalizer curve.
    #[serde(skip_serializing_if = "EqualizerPreset::is_default")]
    pub equalizer_preset: EqualizerPreset,
    /// Songs without an equalizer of their own get the one of their genre.
    #[serde(skip_serializing_if = "is_off")]
    pub genre_equalizer: bool,
    /// Every song as loud as the others.
    #[serde(skip_serializing_if = "is_off")]
    pub even_volume: bool,
    /// Sum stereo left and right channels to mono in the mixer path.
    #[serde(skip_serializing_if = "is_off")]
    pub mono_audio: bool,
    /// Gain before the equalizer, in dB.
    #[serde(skip_serializing_if = "is_zero")]
    pub preamp: f32,
    /// Lower the music as much as the equalizer raises it.
    #[serde(skip_serializing_if = "is_off")]
    pub preamp_fit: bool,
    /// The filters below are used instead of the bands.
    #[serde(skip_serializing_if = "is_off")]
    pub equalizer_expert: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub equalizer_points: Vec<am_core::equalizer::Point>,
    /// The equalizers the user saved. Left out when there are none, for the
    /// versions that do not know them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub band_presets: Vec<SavedBands>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub filter_presets: Vec<SavedFilters>,
    /// Faster, slower or in a room.
    #[serde(skip_serializing_if = "Effect::is_plain")]
    pub effect: Effect,
    /// The ones the user saved.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<SavedEffect>,
}

impl AudioConfig {
    /// The device receives the samples of the songs as they are.
    pub fn is_bit_perfect(&self) -> bool {
        self.output_mode.is_exclusive() && !self.exclusive_effects
    }

    /// The device follows the rate of the songs, and the effects are heard.
    pub fn matches_rate(&self) -> bool {
        self.output_mode.is_exclusive() && self.exclusive_effects
    }
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

fn is_off(on: &bool) -> bool {
    !on
}

fn default_gapless() -> bool {
    true
}

fn is_true(on: &bool) -> bool {
    *on
}

fn is_flat(gains: &[f32; 10]) -> bool {
    *gains == [0.0; 10]
}

/// Built-in equalizer presets that engage additional audio processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EqualizerPreset {
    #[default]
    None,
    /// Apple Music style soft-knee dynamic range compression with flat EQ.
    LateNight,
}

impl EqualizerPreset {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Passage from a song to the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Transition {
    /// One ends, then the other starts.
    #[default]
    None,
    /// The first fades away while the second fades in.
    Fade,
    /// The two are mixed on the beat when they can be, as a DJ would.
    AutoMix,
}

impl Transition {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// About ten seconds, twenty or thirty: it depends on the tempo of the songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MixLength {
    Short,
    #[default]
    Medium,
    Long,
}

impl MixLength {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

const FADE_SECS: f32 = 6.0;

fn is_usual_fade(seconds: &f32) -> bool {
    *seconds == FADE_SECS
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            output_mode: OutputMode::Shared,
            exclusive_effects: false,
            mode: PlaybackMode::PureLossless,
            volume: 1.0,
            volume_step: 0.05,
            device: None,
            buffer_frames: 2048,
            allow_conversion: true,
            exclusive_fallback: true,
            minimum_tier: None,
            resume_last_queue: true,
            restart_on_previous: false,
            autoplay: true,
            transition: Transition::None,
            gapless: default_gapless(),
            fade_secs: FADE_SECS,
            mix_length: MixLength::Medium,
            equalizer_on: false,
            equalizer: [0.0; 10],
            equalizer_preset: EqualizerPreset::default(),
            genre_equalizer: false,
            even_volume: false,
            mono_audio: false,
            preamp: 0.0,
            preamp_fit: false,
            equalizer_expert: false,
            equalizer_points: Vec::new(),
            band_presets: Vec::new(),
            filter_presets: Vec::new(),
            effect: Effect::default(),
            effects: Vec::new(),
        }
    }
}

impl AudioConfig {
    /// Shortest and longest overlap of two songs, in seconds.
    pub const FADES: (f32, f32) = (1.0, 12.0);

    /// Clamps the buffer to a sane range and reports whether it changed.
    pub fn normalized(mut self) -> (Self, bool) {
        let before = (self.buffer_frames, self.volume_step, self.fade_secs);
        self.fade_secs = self.fade_secs.clamp(Self::FADES.0, Self::FADES.1);
        self.buffer_frames = self.buffer_frames.clamp(64, 65_536);
        self.volume_step = self.volume_step.clamp(0.01, 0.5);
        let changed = before != (self.buffer_frames, self.volume_step, self.fade_secs);
        (self, changed)
    }
}

/// Apple Music section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppleMusicConfig {
    pub storefront: Option<String>,
    /// Language for catalog metadata (`l=` parameter).
    pub language: String,
    /// Download concurrency for parallel byte ranges.
    pub download_concurrency: u8,
    /// Refresh the developer token this many seconds before expiry.
    pub token_refresh_skew: u64,
    /// Prefer the highest advertised tier instead of a user ceiling.
    pub prefer_high_res: bool,
    /// Format songs are asked for in. Written only when it is not the default,
    /// so that versions without this setting can still read the file.
    #[serde(skip_serializing_if = "AudioFormat::is_default")]
    pub format: AudioFormat,
    /// Slow-connection mode: keep the downloaded segments of the current stream
    /// (clear fMP4) in RAM, so seeking backwards does not download them again.
    /// Off by default because it can use a lot of memory on long Hi-Res tracks.
    pub cache_track_in_ram: bool,
    /// Number of upcoming queue tracks to preload (0 disables, max 5).
    /// N+1 is buffered hot (manifest, keys, init and first media segments);
    /// N+2..=N+preload_count are warmed (metadata, manifest, keys and init).
    #[serde(
        default = "default_preload_count",
        skip_serializing_if = "is_default_preload_count"
    )]
    pub preload_count: u8,
}

const DEFAULT_PRELOAD_COUNT: u8 = 2;

fn default_preload_count() -> u8 {
    DEFAULT_PRELOAD_COUNT
}

fn is_default_preload_count(count: &u8) -> bool {
    *count == DEFAULT_PRELOAD_COUNT
}

impl Default for AppleMusicConfig {
    fn default() -> Self {
        Self {
            storefront: None,
            language: "en-US".to_string(),
            download_concurrency: 4,
            token_refresh_skew: 600,
            prefer_high_res: true,
            format: AudioFormat::default(),
            cache_track_in_ram: false,
            preload_count: DEFAULT_PRELOAD_COUNT,
        }
    }
}

impl AppleMusicConfig {
    /// Allowed range for `preload_count` (0 disables preloading).
    pub const PRELOAD_RANGE: (u8, u8) = (0, 5);

    /// Clamps `preload_count` into [`Self::PRELOAD_RANGE`] and reports whether it changed.
    pub fn normalized(mut self) -> (Self, bool) {
        let before = self.preload_count;
        self.preload_count = self
            .preload_count
            .clamp(Self::PRELOAD_RANGE.0, Self::PRELOAD_RANGE.1);
        let changed = before != self.preload_count;
        (self, changed)
    }
}

/// Automix section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutomixConfig {
    pub enabled: bool,
    pub profile: String,
    /// Length of the overlap in seconds.
    pub crossfade_secs: f32,
    /// Follow the next track's tempo instead of stretching.
    pub beat_match: bool,
    /// Maximum tempo change accepted, as a fraction (0.06 = 6%).
    pub max_tempo_delta: f32,
    /// Only mix tracks whose keys are compatible.
    pub harmonic_only: bool,
    /// Analyse in the background as soon as a track is queued.
    pub prefetch_analysis: bool,
}

impl Default for AutomixConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            profile: "intelligent".to_string(),
            crossfade_secs: 6.0,
            beat_match: true,
            max_tempo_delta: 0.06,
            harmonic_only: false,
            prefetch_analysis: true,
        }
    }
}

impl AutomixConfig {
    pub fn crossfade_ms(&self) -> u64 {
        (self.crossfade_secs.clamp(0.0, 30.0) * 1000.0) as u64
    }
}

/// What stations and similar songs must leave out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Blocked {
    pub artists: Vec<String>,
    pub songs: Vec<BlockedSong>,
}

impl Blocked {
    pub fn is_empty(&self) -> bool {
        self.artists.is_empty() && self.songs.is_empty()
    }
}

/// A song by what it is called, the same in the library and in the catalogue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlockedSong {
    pub title: String,
    pub artist: String,
}

const DEFAULT_SYNC_MINUTES: u32 = 15;

fn is_default_sync_minutes(minutes: &u32) -> bool {
    *minutes == DEFAULT_SYNC_MINUTES
}

/// Library section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibraryConfig {
    /// Opt out of restoring the last complete account metadata while syncing.
    #[serde(skip_serializing_if = "is_off")]
    pub disable_snapshots: bool,
    /// Minutes between two reads of the account library while its pages are
    /// closed. With 0 it is read at the start and after a change only.
    #[serde(skip_serializing_if = "is_default_sync_minutes")]
    pub sync_minutes: u32,
    pub folders: Vec<PathBuf>,
    pub watch: bool,
    pub extensions: Vec<String>,
    /// Skip files smaller than this.
    pub min_file_bytes: u64,
    /// Preferred bit depth for imported PCM files.
    pub import_sample_kind: SampleKind,
    /// Written last: it is a table.
    #[serde(skip_serializing_if = "Blocked::is_empty")]
    pub blocked: Blocked,
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            disable_snapshots: false,
            sync_minutes: DEFAULT_SYNC_MINUTES,
            watch: false,
            extensions: vec![
                "flac".into(),
                "alac".into(),
                "m4a".into(),
                "mp3".into(),
                "aac".into(),
                "wav".into(),
                "aiff".into(),
                "ogg".into(),
                "opus".into(),
            ],
            min_file_bytes: 4096,
            blocked: Blocked::default(),
            import_sample_kind: SampleKind::S16,
        }
    }
}

/// How the bars, menus and buttons over the content are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesignStyle {
    /// Glass that blurs and bends what is behind it.
    #[default]
    LiquidGlass,
    /// Blurred glass with flat edges, which bends nothing.
    Frosted,
    /// Opaque surfaces.
    Solid,
}

/// How much shows through the glass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GlassClarity {
    Clear,
    #[default]
    Standard,
    Tinted,
}

/// Which sidebar and player bar are drawn in wide windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterfaceStyle {
    #[default]
    Classic,
    /// Closer to Music on macOS 27.
    Golden,
}

/// Which graphics card draws the window, on computers with two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GraphicsCard {
    /// The integrated one on Windows and macOS, the dedicated one on Linux.
    #[default]
    Auto,
    Integrated,
    Dedicated,
}

impl GraphicsCard {
    /// Whether the card that uses less power is asked for.
    pub fn low_power(self) -> bool {
        match self {
            Self::Auto => !cfg!(target_os = "linux"),
            Self::Integrated => true,
            Self::Dedicated => false,
        }
    }
}

/// The buttons that close, minimise and maximise the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowButtons {
    /// Three dots at the top left.
    #[default]
    Mac,
    /// Drawn at the top right, as Windows does.
    Windows,
    /// The title bar and the frame of the system.
    System,
}

/// The corners of the window on Windows and Linux.
/// Windows starts on Round. Linux starts on Square, the look it already has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corners {
    Round,
    Soft,
    Square,
}

impl Default for Corners {
    fn default() -> Self {
        if cfg!(target_os = "linux") {
            Self::Square
        } else {
            Self::Round
        }
    }
}

/// Distance travelled per step on a mouse wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WheelSpeed {
    Half,
    #[default]
    Normal,
    Faster,
    Double,
}

impl WheelSpeed {
    pub fn multiplier(self) -> f32 {
        match self {
            Self::Half => 0.5,
            Self::Normal => 1.0,
            Self::Faster => 1.5,
            Self::Double => 2.0,
        }
    }
}

/// What the back and forward buttons on the side of the mouse do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MouseButtons {
    /// The previous page, and the one that was left with it.
    #[default]
    Page,
    /// The previous and the next song.
    Song,
    Off,
}

/// Action of the button at the end of a song row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SongButton {
    #[default]
    Play,
    Next,
    Last,
}

/// Where a song goes in the playlist it is added to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaylistPlace {
    #[default]
    End,
    Start,
    Random,
}

/// Visibility only. The queue, keyboard shortcuts and playback modes are independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlayerButtons {
    pub previous: bool,
    pub next: bool,
    pub shuffle: bool,
    pub repeat: bool,
    pub favourite: bool,
    pub quality: bool,
    pub volume: bool,
    pub effects: bool,
    pub queue: bool,
    pub lyrics: bool,
    pub connect: bool,
    /// The shortcut in the bar. Keyboard and menu access stay available.
    #[serde(skip_serializing_if = "is_true")]
    pub mini_player: bool,
}

impl Default for PlayerButtons {
    fn default() -> Self {
        Self {
            previous: true,
            next: true,
            shuffle: true,
            repeat: true,
            favourite: true,
            quality: true,
            volume: true,
            effects: true,
            queue: true,
            lyrics: true,
            connect: true,
            mini_player: true,
        }
    }
}

impl PlayerButtons {
    /// What the bar of the macOS 27 look shows until something else is chosen.
    /// The menu of the song has the others.
    pub const FEW: Self = Self {
        previous: true,
        next: true,
        shuffle: true,
        repeat: true,
        favourite: false,
        quality: false,
        volume: true,
        effects: false,
        queue: true,
        lyrics: true,
        connect: true,
        mini_player: true,
    };

    fn is_few(&self) -> bool {
        *self == Self::FEW
    }
}

/// What moves behind the immersive player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backdrop {
    /// The music video, or the animated cover of a song without one.
    #[default]
    Video,
    /// Always the animated cover.
    Cover,
}

/// What the immersive player shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImmersiveConfig {
    /// Fill the monitor as soon as it opens. Written only when on, so that
    /// versions without this setting can still read the file.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fullscreen: bool,
    pub backdrop: Backdrop,
    pub clock: bool,
    /// The light that moves along the edges.
    pub edge_light: bool,
    pub queue: bool,
    /// The queue is turned in perspective rather than flat.
    pub queue_depth: bool,
    /// The covers in the middle while nobody sings.
    pub covers: bool,
    pub lyrics: bool,
}

impl Default for ImmersiveConfig {
    fn default() -> Self {
        Self {
            fullscreen: false,
            backdrop: Backdrop::default(),
            clock: true,
            edge_light: true,
            queue: true,
            queue_depth: true,
            covers: true,
            lyrics: true,
        }
    }
}

impl ImmersiveConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Lyrics layout shown inside the floating Mini Player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MiniLyricsStyle {
    /// Multi-line Apple Music–style time-synced scrolling lyrics.
    #[default]
    Full,
    /// Compact single-line lyric strip.
    Single,
}

/// Visual layout mode for the floating Mini Player window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MiniLayout {
    /// Square cover card with controls and optional lyrics/queue drawers.
    #[default]
    Card,
    /// Ultra-compact horizontal strip (`348 × 74 pt`).
    Strip,
}

/// Settings for the floating Mini Player window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MiniPlayerConfig {
    /// Keep the Mini Player above other normal windows.
    pub always_on_top: bool,
    /// Keep the Mini Player visible during Show Desktop (`Win+D`).
    pub stay_on_desktop: bool,
    /// Full Apple Music–style scrolling lyrics vs compact single-line strip.
    pub lyrics_style: MiniLyricsStyle,
    /// Card vs ultra-compact horizontal strip layout.
    pub layout: MiniLayout,
    /// Show lyrics panel when entering Mini Player.
    pub show_lyrics: bool,
    /// Show queue drawer when entering Mini Player.
    pub show_queue: bool,
    /// Render the blurred album artwork glow behind Mini Player controls.
    pub artwork_backdrop: bool,
    /// Strength of the blurred album artwork backdrop (`0.25..=1.0`).
    pub backdrop_opacity: f32,
    /// Overall floating Mini Player window opacity (`0.60..=1.0`).
    pub window_opacity: f32,
    /// Register system-wide `Ctrl+Shift+M` (toggle) and `Ctrl+Shift+L` (unlock click-through).
    pub global_hotkey: bool,
    /// Remembered outer window position in physical pixels.
    pub saved_x: Option<i32>,
    pub saved_y: Option<i32>,
    /// Remembered Card-mode inner size in logical points.
    pub saved_width: Option<f32>,
    pub saved_height: Option<f32>,
}

impl Default for MiniPlayerConfig {
    fn default() -> Self {
        Self {
            always_on_top: true,
            stay_on_desktop: true,
            lyrics_style: MiniLyricsStyle::Full,
            layout: MiniLayout::Card,
            show_lyrics: false,
            show_queue: false,
            artwork_backdrop: true,
            backdrop_opacity: 0.80,
            window_opacity: 1.0,
            global_hotkey: false,
            saved_x: None,
            saved_y: None,
            saved_width: None,
            saved_height: None,
        }
    }
}

impl MiniPlayerConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Reads the value of a setting that no longer exists.
fn ignored<'de, D: serde::Deserializer<'de>>(value: D) -> std::result::Result<(), D::Error> {
    serde::de::IgnoredAny::deserialize(value).map(|_| ())
}

/// Sort choices for Songs, independent of each playlist's order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SongKey {
    #[default]
    Library,
    Added,
    Title,
    Artist,
    Album,
    Duration,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SongSort {
    pub key: SongKey,
    pub descending: bool,
}

/// What the Albums page is sorted by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlbumKey {
    #[default]
    Artist,
    Title,
    Added,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlbumSort {
    pub key: AlbumKey,
    pub descending: bool,
}

/// Interface section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub dark: bool,
    /// Follow the light or dark setting of the system, with `dark` as the last
    /// one seen. Written only when on, so that versions without this setting
    /// can still read the file.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub follow_system_theme: bool,
    /// Size of everything in the window, on top of the scale of the system.
    pub scale: f32,
    pub show_diagnostics: bool,
    /// Live playback statistics under the player.
    pub debug: bool,
    /// Column widths in the track list, persisted between runs.
    pub row_height: f32,
    /// Order chosen for each playlist, by playlist id, as `key:direction`.
    pub playlist_sort: std::collections::BTreeMap<String, String>,
    /// Playlists whose main action starts a shuffled queue on this device.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub shuffle_playlists: std::collections::BTreeSet<String>,
    /// The place chosen the last time a song was added to a playlist.
    #[serde(skip_serializing_if = "is_default")]
    pub playlist_place: PlaylistPlace,
    /// The last playlists changed here, by id, the latest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recent_playlists: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub song_sort: SongSort,
    #[serde(skip_serializing_if = "is_default")]
    pub album_sort: AlbumSort,
    /// Sidebar pages the listener doesn't use, by name.
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub hidden_sidebar: std::collections::BTreeSet<String>,
    /// The large player had two looks. Files that still name one are read, and
    /// lose it when they are written.
    #[serde(skip_serializing, deserialize_with = "ignored")]
    pub player_style: (),
    /// Show the time left instead of the duration beside the scrubber.
    #[serde(skip_serializing_if = "is_default")]
    pub show_remaining_time: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub song_button: SongButton,
    #[serde(skip_serializing_if = "is_default")]
    pub player_buttons: PlayerButtons,
    /// The buttons of the other bar, so that each look keeps its own.
    #[serde(skip_serializing_if = "PlayerButtons::is_few")]
    pub golden_buttons: PlayerButtons,
    #[serde(skip_serializing_if = "is_default")]
    pub interface: InterfaceStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub immersive_buttons: PlayerButtons,
    #[serde(skip_serializing_if = "ImmersiveConfig::is_default")]
    pub immersive: ImmersiveConfig,
    #[serde(skip_serializing_if = "MiniPlayerConfig::is_default")]
    pub mini_player: MiniPlayerConfig,
    /// The next five are written only when they are not the default, so that
    /// versions without them can still read the file.
    #[serde(skip_serializing_if = "is_default")]
    pub design: DesignStyle,
    #[serde(skip_serializing_if = "is_default")]
    pub glass: GlassClarity,
    #[serde(skip_serializing_if = "is_default")]
    pub window_buttons: WindowButtons,
    /// Applied when the app starts.
    #[serde(skip_serializing_if = "is_default")]
    pub graphics: GraphicsCard,
    #[serde(skip_serializing_if = "is_default")]
    pub corners: Corners,
    /// Show artwork beside album and playlist titles in wide windows.
    #[serde(skip_serializing_if = "is_default")]
    pub square_covers: bool,
    /// Open Up Next beside the current page when the window has room.
    #[serde(skip_serializing_if = "is_default")]
    pub queue_sidebar: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub mouse_buttons: MouseButtons,
    #[serde(skip_serializing_if = "is_default")]
    pub wheel_speed: WheelSpeed,
    /// A single mouse click focuses the song instead of starting playback.
    #[serde(skip_serializing_if = "is_default")]
    pub double_click_songs: bool,
    /// The window hides behind an icon next to the clock when it is closed, and
    /// when it is minimised. Written only when on, for the same reason.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub close_to_tray: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub minimise_to_tray: bool,
    /// Explicit interface language. Until then the UI picks an English variant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Font family chosen for the text, San Francisco until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Font family chosen for the emoji, Apple's until then, if there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

impl UiConfig {
    /// The buttons of the player bar of the look in use.
    pub fn bar_buttons(&self) -> PlayerButtons {
        match self.interface {
            InterfaceStyle::Classic => self.player_buttons,
            InterfaceStyle::Golden => self.golden_buttons,
        }
    }

    pub fn set_bar_buttons(&mut self, buttons: PlayerButtons) {
        match self.interface {
            InterfaceStyle::Classic => self.player_buttons = buttons,
            InterfaceStyle::Golden => self.golden_buttons = buttons,
        }
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            dark: false,
            follow_system_theme: false,
            scale: 1.0,
            show_diagnostics: false,
            debug: false,
            row_height: 36.0,
            playlist_sort: Default::default(),
            shuffle_playlists: Default::default(),
            playlist_place: PlaylistPlace::default(),
            recent_playlists: Vec::new(),
            song_sort: SongSort::default(),
            album_sort: AlbumSort::default(),
            hidden_sidebar: Default::default(),
            player_style: (),
            show_remaining_time: false,
            song_button: SongButton::default(),
            player_buttons: PlayerButtons::default(),
            golden_buttons: PlayerButtons::FEW,
            interface: InterfaceStyle::default(),
            immersive_buttons: PlayerButtons::default(),
            immersive: ImmersiveConfig::default(),
            mini_player: MiniPlayerConfig::default(),
            design: DesignStyle::default(),
            glass: GlassClarity::default(),
            window_buttons: WindowButtons::default(),
            graphics: GraphicsCard::default(),
            corners: Corners::default(),
            square_covers: false,
            queue_sidebar: false,
            mouse_buttons: MouseButtons::default(),
            wheel_speed: WheelSpeed::default(),
            double_click_songs: false,
            close_to_tray: false,
            minimise_to_tray: false,
            language: None,
            font: None,
            emoji: None,
        }
    }
}

/// Discord's compact status can show the registered app, song or artist.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiscordDisplay {
    App,
    #[default]
    Song,
    Artist,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiscordPause {
    #[default]
    Hide,
    Brief,
    Extended,
    Always,
}

/// Which Discord gets the activity when several are open.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiscordClient {
    #[default]
    Any,
    Stable,
    Ptb,
    Canary,
}

/// The text on the two lines of a Discord listening activity.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiscordFormat {
    #[default]
    Song,
    Album,
    Custom,
}

/// Public application ID only. Discord sign-in stays in its desktop client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiscordConfig {
    pub enabled: bool,
    pub client: DiscordClient,
    pub application_id: String,
    pub display: DiscordDisplay,
    pub paused: DiscordPause,
    pub format: DiscordFormat,
    // Defaults stay borrowed when the player snapshots its settings.
    pub first_line: Cow<'static, str>,
    pub second_line: Cow<'static, str>,
    pub quality: bool,
    pub album_link: bool,
    pub public_only: bool,
    pub hide_explicit: bool,
    pub excluded_songs: String,
    pub excluded_artists: String,
    pub artwork: bool,
    /// The title of the album under the two lines, along with its cover.
    pub album_title: bool,
    /// The mark of Apple Music on the corner of the cover.
    pub logo: bool,
    pub progress: bool,
    pub link: bool,
    pub artist_link: bool,
    /// The composer in place of the artist, for classical music.
    pub composer: bool,
    /// The words being sung, in place of the title of the album.
    pub lyrics: bool,
    pub lyrics_in_breaks: bool,
}

impl Default for DiscordConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            client: DiscordClient::default(),
            application_id: String::new(),
            display: DiscordDisplay::default(),
            paused: DiscordPause::default(),
            format: DiscordFormat::default(),
            first_line: "{song}".into(),
            second_line: "{artist}".into(),
            quality: false,
            album_link: false,
            public_only: false,
            hide_explicit: false,
            excluded_songs: String::new(),
            excluded_artists: String::new(),
            artwork: true,
            album_title: true,
            logo: true,
            progress: true,
            link: true,
            artist_link: false,
            composer: true,
            lyrics: false,
            lyrics_in_breaks: false,
        }
    }
}

fn is_zero_u16(value: &u16) -> bool {
    *value == 0
}

/// Control of the playback between devices of the same network.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectConfig {
    /// Off, nothing listens and nothing is announced.
    pub enabled: bool,
    /// The name of the computer when missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// 0 for any free one.
    #[serde(skip_serializing_if = "is_zero_u16")]
    pub port: u16,
    /// Other programs of the same user on this computer can see and change the
    /// favourite and start playlists. Apart from `enabled`: no network.
    #[serde(skip_serializing_if = "is_off")]
    pub local_programs: bool,
}

/// Whole configuration document.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub audio: AudioConfig,
    pub apple_music: AppleMusicConfig,
    pub automix: AutomixConfig,
    pub library: LibraryConfig,
    pub ui: UiConfig,
    #[serde(skip_serializing_if = "is_default")]
    pub discord: DiscordConfig,
    #[serde(skip_serializing_if = "is_default")]
    pub connect: ConnectConfig,
    /// Pause optional sharing without changing either service's settings.
    #[serde(skip_serializing_if = "is_off")]
    pub paused_sharing: bool,
    /// Paths that were unknown in the loaded file.
    #[serde(skip)]
    pub warnings: Vec<String>,
}

/// Paths derived from the platform config directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub log_dir: PathBuf,
    pub artwork_cache: PathBuf,
    pub token_cache: PathBuf,
}

impl Paths {
    /// Resolves the platform paths, or falls back to a `.` directory when the
    /// platform has no config dir (rare) .
    #[cfg(not(target_os = "tvos"))]
    pub fn resolve() -> Result<Self, ConfigError> {
        let dirs = directories::ProjectDirs::from("dev", "apple-music-rust", "AppleMusicRust")
            .ok_or(ConfigError::NoHome)?;
        let config_file = dirs.config_dir().join("config.toml");
        let program = std::env::current_exe().ok();
        let location = location::Location::load(&location_file(&config_file));
        let data_dir =
            location.data_dir(dirs.data_dir(), program.as_deref().and_then(Path::parent));
        let cache_dir = dirs.cache_dir().to_path_buf();
        Ok(Self {
            log_dir: data_dir.join("logs"),
            artwork_cache: cache_dir.join("artwork"),
            token_cache: data_dir.join("tokens"),
            config_file,
            data_dir,
            cache_dir,
        })
    }

    /// On tvOS an app can only write in its caches, which the system may empty
    /// while the app isn't running.
    #[cfg(target_os = "tvos")]
    pub fn resolve() -> Result<Self, ConfigError> {
        let home = std::env::var_os("HOME").ok_or(ConfigError::NoHome)?;
        let cache_dir = PathBuf::from(home).join("Library/Caches/AppleMusicRust");
        let data_dir = cache_dir.join("data");
        Ok(Self {
            config_file: data_dir.join("config.toml"),
            log_dir: data_dir.join("logs"),
            artwork_cache: cache_dir.join("artwork"),
            token_cache: data_dir.join("tokens"),
            data_dir,
            cache_dir,
        })
    }

    /// The data folder of the system, used until the user chooses another.
    pub fn usual_data_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("dev", "apple-music-rust", "AppleMusicRust")
            .map(|dirs| dirs.data_dir().to_path_buf())
    }

    /// Where the choice of the data folder is written.
    pub fn location_file(&self) -> PathBuf {
        location_file(&self.config_file)
    }

    /// Directory for persistent Apple Music offline downloads.
    ///
    /// This is a method rather than a new public field so existing `Paths`
    /// literals in embedders and tests remain source-compatible.
    pub fn downloads_dir(&self) -> PathBuf {
        self.data_dir.join("downloads")
    }

    /// Creates every directory the app writes to.
    pub fn ensure(&self) -> std::io::Result<()> {
        let downloads = self.downloads_dir();
        for d in [
            &self.data_dir,
            &self.cache_dir,
            &self.log_dir,
            &self.artwork_cache,
            &self.token_cache,
            &downloads,
        ] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
}

fn location_file(config_file: &Path) -> PathBuf {
    config_file.with_file_name("location.toml")
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot determine a config directory for this user")]
    NoHome,
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot parse {path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("cannot serialise {path}: {source}")]
    Serialize {
        path: PathBuf,
        source: toml::ser::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl Config {
    /// Loads the document, or returns defaults plus a warning when it is absent.
    pub fn load(path: &Path) -> (Self, Vec<String>) {
        match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
                Self::default(),
                vec![format!("{} does not exist yet", path.display())],
            ),
            Err(e) => (
                Self::default(),
                vec![format!("cannot read {}: {e}", path.display())],
            ),
            Ok(text) => match toml::from_str::<Config>(&drop_legacy_apple_keys(&text)) {
                Ok(mut cfg) => {
                    let (audio, clamped) = cfg.audio.clone().normalized();
                    if clamped {
                        cfg.warnings.push("buffer_frames clamped".into());
                    }
                    cfg.audio = audio;
                    let (apple_music, preload_clamped) = cfg.apple_music.clone().normalized();
                    if preload_clamped {
                        cfg.warnings.push("preload_count clamped".into());
                    }
                    cfg.apple_music = apple_music;
                    (cfg, Vec::new())
                }
                Err(e) => (
                    Self::default(),
                    vec![format!("invalid {}: {e}", path.display())],
                ),
            },
        }
    }

    /// Loads and reports hard errors (unlike [`Config::load`]).
    pub fn load_strict(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut cfg: Config = toml::from_str(&drop_legacy_apple_keys(&text)).map_err(|source| {
            ConfigError::Parse {
                path: path.to_path_buf(),
                source: Box::new(source),
            }
        })?;
        cfg.audio = cfg.audio.normalized().0;
        cfg.apple_music = cfg.apple_music.normalized().0;
        Ok(cfg)
    }

    /// Serialises with a header banner and writes atomically.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| ConfigError::Serialize {
            path: path.to_path_buf(),
            source: e,
        })?;
        let text =
            format!("# apple-music-rust configuration\n# edits are picked up on restart\n\n{body}");
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|source| ConfigError::Write {
            path: tmp.clone(),
            source,
        })?;
        std::fs::rename(&tmp, path).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Removes the old `apple_music.engine`, `key_source` and `wrapper_url` keys so an
/// existing configuration keeps loading after the native FairPlay rewrite.
fn drop_legacy_apple_keys(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            match trimmed.split_once('=') {
                Some((key, _)) => !matches!(key.trim(), "engine" | "key_source" | "wrapper_url"),
                None => true,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Validates that an exclusive-mode request can be honoured.
pub fn exclusive_possible(mode: OutputMode, device_supports: bool) -> bool {
    match mode {
        OutputMode::Shared => true,
        OutputMode::Exclusive => device_supports,
    }
}

/// Converts a sample kind to the `cpal` sample type name used in [`SampleKind`].
pub fn sample_kind_label(kind: SampleKind) -> &'static str {
    match kind {
        SampleKind::U8 => "u8",
        SampleKind::S16 => "i16",
        SampleKind::S24 => "i24",
        SampleKind::S32 => "i32",
        SampleKind::F32 => "f32",
        SampleKind::F64 => "f64",
    }
}

/// Rejects a storefront that is not two ascii letters.
pub fn validate_storefront(value: &str) -> Result<(), CoreError> {
    if value.len() == 2 && value.chars().all(|c| c.is_ascii_alphabetic()) {
        Ok(())
    } else {
        Err(CoreError::BadStorefront(value.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moving_sound_is_written_and_read_back() {
        use am_core::orbit::{Orbit, Path};
        let mut audio = AudioConfig::default();
        let effect = am_core::effect::Effect {
            orbit: Orbit::new(Path::Circle, 9.0, 1.0),
            ..am_core::effect::Effect::new(0.9, 0.2)
        };
        audio.effect = effect;
        audio.effects = vec![am_core::effect::SavedEffect {
            name: "Mine".into(),
            effect,
        }];
        let written = toml::to_string_pretty(&audio).expect("toml");
        let read: AudioConfig = toml::from_str(&written).expect("config");
        assert_eq!((read.effect, read.effects), (audio.effect, audio.effects));
    }

    #[test]
    fn each_look_keeps_its_own_player_buttons() {
        let mut config = Config::default();
        let text = toml::to_string(&config).unwrap();
        assert!(!text.contains("interface") && !text.contains("golden_buttons"));
        config.ui.interface = InterfaceStyle::Golden;
        assert_eq!(config.ui.bar_buttons(), PlayerButtons::FEW);
        config.ui.set_bar_buttons(PlayerButtons::default());
        let text = toml::to_string(&config).unwrap();
        assert!(text.contains("interface = \"golden\""));
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        config.ui.interface = InterfaceStyle::Classic;
        assert_eq!(config.ui.bar_buttons(), PlayerButtons::default());
    }

    #[test]
    fn mini_player_button_follows_the_look_without_changing_the_window() {
        let mut cfg: Config = toml::from_str("[ui.player_buttons]\nqueue = false\n").unwrap();
        assert!(cfg.ui.bar_buttons().mini_player);
        assert!(!toml::to_string(&cfg).unwrap().contains("mini_player ="));
        let mut buttons = cfg.ui.bar_buttons();
        buttons.mini_player = false;
        cfg.ui.set_bar_buttons(buttons);
        cfg.ui.interface = InterfaceStyle::Golden;
        assert!(cfg.ui.bar_buttons().mini_player);
        assert_eq!(cfg.ui.mini_player, MiniPlayerConfig::default());
        let mut restored: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        restored.ui.interface = InterfaceStyle::Classic;
        assert_eq!(restored.ui.bar_buttons(), buttons);
    }

    #[test]
    fn defaults_are_sane() {
        let cfg = Config::default();
        assert!(!cfg.audio.clone().normalized().1);
        assert!(cfg.automix.enabled);
        assert_eq!(cfg.audio.output_mode, OutputMode::Shared);
        assert!(!cfg.apple_music.cache_track_in_ram);
        assert!(cfg.audio.gapless);
        assert_eq!(cfg.apple_music.preload_count, 2);
        assert!(!cfg.apple_music.clone().normalized().1);
        assert_eq!(cfg.audio.equalizer_preset, EqualizerPreset::None);
        assert_eq!(cfg.audio.volume_step, 0.05);
    }

    #[test]
    fn linux_starts_with_square_window_corners() {
        let cfg = Config::default();
        if cfg!(target_os = "linux") {
            assert_eq!(cfg.ui.corners, Corners::Square);
        } else {
            assert_eq!(cfg.ui.corners, Corners::Round);
        }
        let older: Config = toml::from_str("[ui]").expect("older config");
        assert_eq!(older.ui.corners, Corners::default());
        assert!(!toml::to_string(&cfg).expect("save").contains("corners"));
    }

    #[test]
    fn gapless_defaults_true_and_omits_default_in_toml() {
        let mut cfg: Config = toml::from_str("[audio]").expect("older config");
        assert!(cfg.audio.gapless);
        assert!(!toml::to_string(&cfg).expect("save").contains("gapless"));

        cfg.audio.gapless = false;
        let saved = toml::to_string(&cfg).expect("save disabled");
        assert!(saved.contains("gapless = false"));
        assert!(
            !toml::from_str::<Config>(&saved)
                .expect("reload disabled")
                .audio
                .gapless
        );
    }

    #[test]
    fn preload_count_defaults_clamps_and_omits_default_in_toml() {
        let mut cfg: Config = toml::from_str("[apple_music]").expect("older config");
        assert_eq!(cfg.apple_music.preload_count, 2);
        assert!(!toml::to_string(&cfg)
            .expect("save")
            .contains("preload_count"));

        cfg.apple_music.preload_count = 0;
        let saved = toml::to_string(&cfg).expect("save disabled");
        assert!(saved.contains("preload_count = 0"));
        assert_eq!(
            toml::from_str::<Config>(&saved)
                .expect("reload disabled")
                .apple_music
                .preload_count,
            0
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[apple_music]\npreload_count = 9\n").expect("write");
        let (loaded, warnings) = Config::load(&path);
        assert!(warnings.is_empty());
        assert_eq!(loaded.apple_music.preload_count, 5);
        assert!(loaded
            .warnings
            .iter()
            .any(|warning| warning == "preload_count clamped"));
    }

    #[test]
    fn saved_equalizers_are_written_only_when_there_are_some() {
        use am_core::equalizer::{Point, PointKind};
        let mut cfg: Config =
            toml::from_str("[audio]\nequalizer_on = true\npreamp = -3.0").expect("older config");
        assert!(cfg.audio.band_presets.is_empty() && cfg.audio.filter_presets.is_empty());
        assert!(!toml::to_string(&cfg).expect("save").contains("_presets"));

        cfg.audio.band_presets = vec![SavedBands {
            name: "Car \"loud\"".into(),
            preamp: -2.5,
            gains: [3.57, 6.55, 4.99, 0.1, 1.92, 3.65, 5.15, 4.54, 3.59, -12.0],
        }];
        let point = |kind, frequency| Point {
            kind,
            frequency,
            gain: -3.3,
            q: 0.707,
            on: kind != PointKind::Notch,
        };
        cfg.audio.filter_presets = vec![
            SavedFilters {
                name: "Studio".into(),
                preamp: -6.1,
                points: vec![
                    point(PointKind::LowShelf, 105.3),
                    point(PointKind::Notch, 50.0),
                ],
            },
            SavedFilters {
                name: "Nothing".into(),
                preamp: 0.0,
                points: Vec::new(),
            },
        ];
        // What was in the file before the presets stays what it was.
        cfg.audio.effects = vec![SavedEffect {
            name: "Night".into(),
            effect: Effect::new(0.8, 0.5),
        }];
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        cfg.save(&path).expect("save");
        assert_eq!(Config::load_strict(&path).expect("load"), cfg);

        // Without presets an older version reads the file again.
        cfg.audio.band_presets.clear();
        cfg.audio.filter_presets.clear();
        assert!(!toml::to_string(&cfg).expect("save").contains("_presets"));
    }

    #[test]
    fn equalizer_preset_late_night_round_trips_and_omits_default() {
        let mut cfg: Config = toml::from_str("[audio]").expect("older config");
        assert_eq!(cfg.audio.equalizer_preset, EqualizerPreset::None);
        assert!(!toml::to_string(&cfg)
            .expect("save default")
            .contains("equalizer_preset"));

        cfg.audio.equalizer_preset = EqualizerPreset::LateNight;
        let saved = toml::to_string(&cfg).expect("save late night");
        assert!(saved.contains("equalizer_preset = \"late-night\""));
        let loaded: Config = toml::from_str(&saved).expect("reload late night");
        assert_eq!(loaded.audio.equalizer_preset, EqualizerPreset::LateNight);
    }

    #[test]
    fn mono_audio_round_trips_and_omits_default() {
        let mut cfg: Config = toml::from_str("[audio]").expect("older config");
        assert!(!cfg.audio.mono_audio);
        assert!(!toml::to_string(&cfg)
            .expect("save default")
            .contains("mono_audio"));

        cfg.audio.mono_audio = true;
        let saved = toml::to_string(&cfg).expect("save mono audio");
        assert!(saved.contains("mono_audio = true"));
        let loaded: Config = toml::from_str(&saved).expect("reload mono audio");
        assert!(loaded.audio.mono_audio);
    }

    #[test]
    fn downloads_are_kept_under_the_data_directory() {
        let paths = Paths {
            config_file: PathBuf::from("config.toml"),
            data_dir: PathBuf::from("data"),
            cache_dir: PathBuf::from("cache"),
            log_dir: PathBuf::from("logs"),
            artwork_cache: PathBuf::from("artwork"),
            token_cache: PathBuf::from("tokens"),
        };
        assert_eq!(paths.downloads_dir(), PathBuf::from("data/downloads"));
    }

    #[test]
    fn discord_is_opt_in_and_keeps_the_selected_preferences() {
        let mut config: Config = toml::from_str("[ui]").unwrap();
        assert!(!config.discord.enabled);
        assert!(!toml::to_string(&config).unwrap().contains("discord"));
        config.discord.application_id = "123456789012345678".into();
        config.discord.enabled = true;
        config.discord.display = DiscordDisplay::Artist;
        config.discord.paused = DiscordPause::Brief;
        config.discord.artwork = false;
        config.discord.format = DiscordFormat::Custom;
        config.discord.first_line = "{song} · {quality}".into();
        config.discord.album_link = true;
        config.discord.excluded_songs = "Demo; Test".into();
        config.discord.excluded_artists = "An artist".into();
        let loaded: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(loaded.discord, config.discord);
    }

    #[test]
    fn buffer_is_clamped_and_reported() {
        let mut cfg = Config::default();
        cfg.audio.buffer_frames = 10;
        let (fixed, changed) = cfg.audio.normalized();
        assert!(changed);
        assert_eq!(fixed.buffer_frames, 64);
    }

    #[test]
    fn unknown_keys_are_rejected_by_deny_unknown() {
        let err = toml::from_str::<Config>("[audio]\nbogus = 1\n");
        assert!(err.is_err());
    }

    #[test]
    fn restart_on_previous_is_only_saved_when_enabled() {
        let mut cfg = toml::from_str::<Config>("[audio]").expect("older config");
        assert!(!cfg.audio.restart_on_previous);
        let default = toml::to_string(&cfg).expect("save defaults");
        assert!(!default.contains("restart_on_previous"));
        cfg.audio.restart_on_previous = true;
        let saved = toml::to_string(&cfg).expect("save setting");
        let loaded = toml::from_str::<Config>(&saved).expect("read setting");
        assert!(loaded.audio.restart_on_previous);
    }

    #[test]
    fn the_tray_is_off_and_only_saved_when_enabled() {
        let mut cfg = toml::from_str::<Config>("[ui]").expect("older config");
        assert!(!cfg.ui.close_to_tray && !cfg.ui.minimise_to_tray);
        assert!(!toml::to_string(&cfg).expect("save").contains("tray"));
        cfg.ui.close_to_tray = true;
        let saved = toml::to_string(&cfg).expect("save setting");
        assert!(!saved.contains("minimise_to_tray"));
        assert_eq!(toml::from_str::<Config>(&saved).expect("read"), cfg);
    }

    #[test]
    fn round_trips_through_toml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let mut cfg = Config::default();
        cfg.audio.mode = PlaybackMode::Automix;
        cfg.save(&path).expect("save");
        let loaded = Config::load_strict(&path).expect("load");
        assert_eq!(loaded.audio.mode, PlaybackMode::Automix);
    }

    #[test]
    fn effects_in_exclusive_mode_are_written_only_when_on() {
        let mut config = Config::default();
        assert!(!config.audio.exclusive_effects);
        let text = toml::to_string(&config).unwrap();
        assert!(!text.contains("exclusive_effects"));
        config.audio.output_mode = OutputMode::Exclusive;
        config.audio.exclusive_effects = true;
        let saved: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert!(saved.audio.exclusive_effects && saved.audio.output_mode.is_exclusive());
    }

    #[test]
    fn missing_file_yields_defaults_and_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (cfg, warnings) = Config::load(&dir.path().join("nope.toml"));
        assert_eq!(cfg, Config::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn legacy_apple_keys_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[apple_music]\nengine = \"legacy\"\nkey_source = \"legacy\"\nwrapper_url = \"http://x\"\nlanguage = \"it\"\n",
        )
        .expect("write");
        let cfg = Config::load_strict(&path).expect("legacy config loads");
        assert_eq!(cfg.apple_music.language, "it");
    }

    #[test]
    fn the_look_of_the_old_large_player_is_read_but_not_written() {
        for style in ["immersive", "classic"] {
            let text = format!("[ui]\nplayer_style = \"{style}\"\nscale = 1.25\n");
            let config: Config = toml::from_str(&text).expect("old config loads");
            assert_eq!(config.ui.scale, 1.25);
            assert!(!toml::to_string(&config).unwrap().contains("player_style"));
        }
    }

    #[test]
    fn playlist_order_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let mut cfg = Config::default();
        for id in ["local-playlist:3", "p.AbC123", "pl.u-xy"] {
            cfg.ui.playlist_sort.insert(id.into(), "title:desc".into());
        }
        cfg.save(&path).expect("save");
        let read = Config::load_strict(&path).expect("load");
        assert_eq!(read.ui.playlist_sort, cfg.ui.playlist_sort);
    }

    #[test]
    fn double_click_is_opt_in_and_round_trips() {
        let mut config: Config = toml::from_str("[ui]").unwrap();
        assert!(!config.ui.double_click_songs);
        assert!(!toml::to_string(&config)
            .unwrap()
            .contains("double_click_songs"));
        config.ui.double_click_songs = true;
        let restored: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert!(restored.ui.double_click_songs);
    }

    #[test]
    fn the_wheel_stays_at_normal_speed_until_changed() {
        let mut config: Config = toml::from_str("[ui]").unwrap();
        assert_eq!(config.ui.wheel_speed.multiplier(), 1.0);
        assert!(!toml::to_string(&config).unwrap().contains("wheel_speed"));
        config.ui.wheel_speed = WheelSpeed::Faster;
        let loaded: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(loaded.ui.wheel_speed.multiplier(), 1.5);
    }

    #[test]
    fn only_playlists_with_a_shuffle_default_are_saved() {
        let mut config: Config = toml::from_str("[ui]").unwrap();
        assert!(config.ui.shuffle_playlists.is_empty());
        assert!(!toml::to_string(&config)
            .unwrap()
            .contains("shuffle_playlists"));
        config
            .ui
            .shuffle_playlists
            .extend(["db:7".into(), "p.example".into()]);
        let saved: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
        assert_eq!(saved.ui.shuffle_playlists, config.ui.shuffle_playlists);
        assert!(saved.ui.playlist_sort.is_empty());
    }

    #[test]
    fn song_sort_does_not_change_existing_playlist_preferences() {
        let mut settings: Config = toml::from_str("[ui]").unwrap();
        assert!(!toml::to_string(&settings).unwrap().contains("song_sort"));
        settings.ui.song_sort = SongSort {
            key: SongKey::Added,
            descending: true,
        };
        let saved: Config = toml::from_str(&toml::to_string(&settings).unwrap()).unwrap();
        assert_eq!(saved.ui.song_sort, settings.ui.song_sort);
        assert!(saved.ui.playlist_sort.is_empty());
    }

    #[test]
    fn storefront_validation() {
        assert!(validate_storefront("it").is_ok());
        assert!(validate_storefront("ita").is_err());
    }

    #[test]
    fn what_is_new_is_written_only_when_chosen() {
        let mut config = Config::default();
        let text = toml::to_string(&config).unwrap();
        assert!(!text.contains("immersive"));
        assert!(!text.contains("show_remaining_time") && !text.contains("mouse_buttons"));
        assert!(!text.contains("playlist_place") && !text.contains("recent_playlists"));
        config.ui.playlist_place = PlaylistPlace::Random;
        config.ui.recent_playlists = vec!["p.one".into(), "db:2".into()];
        let saved = toml::to_string(&config).unwrap();
        assert!(saved.contains("playlist_place = \"random\""));
        assert_eq!(toml::from_str::<Config>(&saved).unwrap(), config);
        config = Config::default();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        assert!(!text.contains("format =") && !text.contains("mix_length"));
        config.apple_music.format = AudioFormat::Dolby;
        assert!(!text.contains("song_button"));
        config.ui.song_button = SongButton::Next;
        config.ui.show_remaining_time = true;
        config.ui.immersive.clock = false;
        config.ui.immersive.backdrop = Backdrop::Cover;
        config.audio.mix_length = MixLength::Short;
        let text = toml::to_string(&config).unwrap();
        assert!(text.contains("song_button = \"next\""));
        assert!(text.contains("show_remaining_time = true"));
        assert!(text.contains("mix_length = \"short\""));
        assert!(text.contains("clock = false") && text.contains("backdrop = \"cover\""));
        assert!(!text.contains("fullscreen"));
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        assert!(!text.contains("player_buttons") && !text.contains("immersive_buttons"));
        config.ui.player_buttons.lyrics = false;
        config.ui.immersive_buttons.shuffle = false;
        config.ui.immersive.fullscreen = true;
        assert!(!text.contains("square_covers"));
        config.ui.square_covers = true;
        config.ui.mouse_buttons = MouseButtons::Song;
        let text = toml::to_string(&config).unwrap();
        assert!(text.contains("fullscreen = true"));
        assert!(text.contains("square_covers = true"));
        assert!(text.contains("mouse_buttons = \"song\""));
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
    }

    #[test]
    fn mini_player_config_defaults_and_round_trips() {
        let legacy = "[ui.mini_player]\nalways_on_top = false\nbackdrop_opacity = 0.5\n";
        let parsed: Config = toml::from_str(legacy).unwrap();
        let mp = parsed.ui.mini_player;
        assert!(!mp.always_on_top);
        assert!((mp.backdrop_opacity - 0.5).abs() < 1e-6);
        assert_eq!(mp.layout, MiniLayout::Card);
        assert_eq!(mp.window_opacity, 1.0);
        assert!(!mp.global_hotkey);
        assert_eq!(mp.saved_x, None);

        let mut cfg = Config::default();
        cfg.ui.mini_player.layout = MiniLayout::Strip;
        cfg.ui.mini_player.window_opacity = 0.82;
        cfg.ui.mini_player.global_hotkey = true;
        cfg.ui.mini_player.saved_x = Some(1240);
        cfg.ui.mini_player.saved_y = Some(80);
        cfg.ui.mini_player.saved_width = Some(360.0);
        cfg.ui.mini_player.saved_height = Some(520.0);
        let text = toml::to_string(&cfg).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), cfg);
    }
}
