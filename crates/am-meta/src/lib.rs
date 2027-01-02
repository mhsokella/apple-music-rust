//! Tag and artwork extraction.
//!
//! Reading a file is split in two calls on purpose:
//!
//! * [`read_tags`] returns editable text/number fields for the database;
//! * [`read_artwork`] returns the embedded picture separately, because artwork is
//!   large and most scans do not need it immediately.
//!
//! Technical properties (sample rate, depth, channels, duration) come from the same
//! probe, so the library records *measured* values and never guesses from a filename.

mod adts;

use std::path::Path;

use am_core::{ChannelLayout, Codec, SampleKind, SourceQuality};
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::mp4::{Mp4Codec, Mp4File};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use thiserror::Error;

/// Text and number fields read from a file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: Option<u64>,
    /// Technical format, when the container declares it.
    pub quality: Option<TagQuality>,
}

/// Technical facts declared by the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagQuality {
    pub codec: Codec,
    pub sample_kind: Option<SampleKind>,
    pub sample_rate: Option<u32>,
    pub channels: u8,
    pub bitrate: Option<u32>,
}

impl TagQuality {
    /// Domain quality, when every required field is present.
    pub fn to_quality(self) -> Option<SourceQuality> {
        let rate = self.sample_rate?;
        // Lossy formats declare no bit depth. The engine decodes them as
        // 16-bit, so claim that instead of discarding every measured field
        // and letting the caller invent a lossless format. A lossless codec
        // without a depth is still unknown: it stays `None`.
        let kind = match self.sample_kind {
            Some(kind) => kind,
            None if !self.codec.is_lossless() => SampleKind::S16,
            None => return None,
        };
        let layout = match self.channels {
            1 => ChannelLayout::Mono,
            2 => ChannelLayout::Stereo,
            n => ChannelLayout::Multi(n),
        };
        let mut q = SourceQuality::new(self.codec, kind, rate, layout);
        q.bitrate = self.bitrate;
        Some(q)
    }
}

#[derive(Debug, Error)]
pub enum MetaError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("unsupported or malformed file {0}")]
    Format(String),
    #[error("lofty: {0}")]
    Lofty(#[from] lofty::error::LoftyError),
}

/// Reads tags and technical properties.
pub fn read_tags(path: &Path) -> Result<Tags, MetaError> {
    let probe = Probe::open(path).map_err(|_| MetaError::Format(path.display().to_string()))?;
    // Lofty looks for the frames of a raw AAC file inside the sound too, and gives
    // up on the file when it takes some of it for a header. Count them here.
    let frames = (probe.file_type() == Some(FileType::Aac))
        .then(|| adts::read(path))
        .flatten();
    let tagged = probe
        .options(ParseOptions::new().read_properties(frames.is_none()))
        .read()
        .map_err(|_| MetaError::Format(path.display().to_string()))?;

    let properties = tagged.properties();
    let codec = (tagged.file_type() == FileType::Mp4)
        .then(|| mp4_codec(path))
        .flatten()
        .or_else(|| codec_for(path))
        .ok_or_else(|| MetaError::Format(path.display().to_string()))?;
    let channels = properties.channels().unwrap_or(2);
    let quality = TagQuality {
        codec,
        sample_kind: match (properties.bit_depth(), codec) {
            (Some(16), _) => Some(SampleKind::S16),
            (Some(24), _) => Some(SampleKind::S24),
            (Some(32), _) => Some(SampleKind::S32),
            (
                None,
                Codec::Flac | Codec::Alac | Codec::Pcm | Codec::Aac | Codec::Opus | Codec::Vorbis,
            ) => None,
            _ => None,
        },
        sample_rate: properties.sample_rate(),
        channels,
        // Lofty reports kbps; `SourceQuality::bitrate` is bits per second.
        bitrate: properties.audio_bitrate().map(|kbps| kbps * 1_000),
    };

    let (quality, duration) = match frames {
        Some(frames) => (frames.quality, frames.duration),
        None => (quality, properties.duration()),
    };

    let mut tags = Tags {
        duration_ms: {
            let ms = duration.as_millis() as u64;
            (ms > 0).then_some(ms)
        },
        quality: Some(quality),
        ..Tags::default()
    };

    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
        tags.title = non_empty(tag.title().map(|c| c.to_string()));
        tags.artist = non_empty(tag.artist().map(|c| c.to_string()));
        tags.album = non_empty(tag.album().map(|c| c.to_string()));
        tags.genre = non_empty(tag.genre().map(|c| c.to_string()));
        tags.track_number = tag.track();
        tags.disc_number = tag.disk();
        tags.year = tag.year();
        tags.album_artist = tag
            .get_string(&lofty::tag::ItemKey::AlbumArtist)
            .map(|v| v.to_string())
            .filter(|v| !v.is_empty());
    }
    Ok(tags)
}

/// Reads the first embedded picture as `(bytes, mime)`.
pub fn read_artwork(path: &Path) -> Option<(Vec<u8>, String)> {
    // Only the picture is wanted: working out the length and bit rate is slow.
    let options = ParseOptions::new().read_properties(false);
    let tagged = Probe::open(path).ok()?.options(options).read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let picture = tag.pictures().first()?;
    let mime = picture
        .mime_type()
        .map(|m| m.to_string())
        .unwrap_or_else(|| "image/jpeg".to_string());
    Some((picture.data().to_vec(), mime))
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Codec declared inside an MP4 file: a `.m4a` holds either AAC or ALAC.
fn mp4_codec(path: &Path) -> Option<Codec> {
    let mut file = std::fs::File::open(path).ok()?;
    let options = ParseOptions::new().read_tags(false);
    let mp4 = Mp4File::read_from(&mut file, options).ok()?;
    match mp4.properties().codec() {
        Mp4Codec::AAC => Some(Codec::Aac),
        Mp4Codec::ALAC => Some(Codec::Alac),
        Mp4Codec::MP3 => Some(Codec::Mp3),
        Mp4Codec::FLAC => Some(Codec::Flac),
        _ => None,
    }
}

/// Codec from the file extension. It cannot tell ALAC from AAC in `.m4a`, so
/// [`mp4_codec`] is asked first.
fn codec_for(path: &Path) -> Option<Codec> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "flac" => Codec::Flac,
            "m4a" | "alac" | "mp4" => Codec::Alac,
            "mp3" => Codec::Mp3,
            "aac" => Codec::Aac,
            "wav" | "aiff" | "aif" => Codec::Pcm,
            "ogg" => Codec::Vorbis,
            "opus" => Codec::Opus,
            _ => return None,
        },
    )
}

/// Title fallback: the file stem.
pub fn fallback_title(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.replace('_', " ").trim().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// Album fallback: the parent directory name.
pub fn fallback_album(path: &Path) -> String {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown album")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_detection_by_extension() {
        assert_eq!(codec_for(Path::new("a.FLAC")), Some(Codec::Flac));
        assert_eq!(codec_for(Path::new("a.m4a")), Some(Codec::Alac));
        assert_eq!(codec_for(Path::new("a.wav")), Some(Codec::Pcm));
        assert_eq!(codec_for(Path::new("a.mp3")), Some(Codec::Mp3));
        assert_eq!(codec_for(Path::new("a.aac")), Some(Codec::Aac));
        assert_eq!(codec_for(Path::new("a.ogg")), Some(Codec::Vorbis));
        assert_eq!(codec_for(Path::new("a.opus")), Some(Codec::Opus));
        assert_eq!(codec_for(Path::new("a.txt")), None);
    }

    #[test]
    fn fallbacks_use_the_path() {
        assert_eq!(fallback_title(Path::new("/music/My_Song.flac")), "My Song");
        assert_eq!(
            fallback_album(Path::new("/music/Album/track.flac")),
            "Album"
        );
    }

    #[test]
    fn tag_quality_needs_rate_and_depth() {
        let q = TagQuality {
            codec: Codec::Flac,
            sample_kind: None,
            sample_rate: Some(44_100),
            channels: 2,
            bitrate: None,
        };
        assert!(q.to_quality().is_none());
        let q = TagQuality {
            codec: Codec::Flac,
            sample_kind: Some(SampleKind::S24),
            sample_rate: Some(96_000),
            channels: 2,
            bitrate: None,
        };
        let quality = q.to_quality().expect("quality");
        assert_eq!(quality.sample_rate, 96_000);
        assert_eq!(quality.channels, ChannelLayout::Stereo);
    }

    #[test]
    fn lossy_quality_keeps_the_measured_fields() {
        // Lofty reports no bit depth for lossy formats; that must not throw
        // away the measured codec, rate, channels and bitrate.
        let q = TagQuality {
            codec: Codec::Mp3,
            sample_kind: None,
            sample_rate: Some(48_000),
            channels: 1,
            bitrate: Some(320_000),
        };
        let quality = q.to_quality().expect("lossy quality");
        assert_eq!(quality.codec, Codec::Mp3);
        assert_eq!(quality.sample_rate, 48_000);
        assert_eq!(quality.channels, ChannelLayout::Mono);
        assert_eq!(quality.bitrate, Some(320_000));
    }

    #[test]
    fn an_m4a_is_read_as_what_it_holds() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let read = |file: &str| {
            let tags = read_tags(&crates.join(file)).expect("tags");
            tags.quality.and_then(TagQuality::to_quality)
        };
        let aac = read("am-meta/tests/assets/aac.m4a").expect("AAC quality");
        assert_eq!(aac.codec, Codec::Aac);
        assert_eq!(aac.sample_rate, 48_000);
        assert_eq!(aac.channels, ChannelLayout::Mono);
        let alac = read("am-audio/tests/assets/noise-24.m4a").expect("ALAC quality");
        assert_eq!(alac.codec, Codec::Alac);
        assert_eq!(alac.sample_kind, SampleKind::S24);
    }

    #[test]
    fn reading_a_non_audio_file_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("x.flac");
        std::fs::write(&path, b"nope").expect("write");
        assert!(matches!(read_tags(&path), Err(MetaError::Format(_))));
    }
}
