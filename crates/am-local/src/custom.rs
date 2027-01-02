//! Tracks added or corrected by hand: every field is what the user typed, and a
//! later scan leaves it alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use am_db::{CustomInfo, Db};
use thiserror::Error;

use crate::track_from_tags;

/// Longest side of a stored cover.
const COVER_SIZE: u32 = 1200;

/// What the user can choose for a track. Empty text means "not set".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomTrack {
    pub audio: PathBuf,
    /// A new cover image. `None` keeps the current one, or takes the one
    /// embedded in the audio file.
    pub cover: Option<PathBuf>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub composer: String,
    pub genre: String,
    pub comment: String,
    pub year: Option<u32>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
}

#[derive(Debug, Error)]
pub enum CustomError {
    #[error("database: {0}")]
    Db(#[from] am_db::DbError),
    #[error("audio file not found: {0}")]
    Missing(String),
    #[error("unsupported audio format: {0}")]
    Unsupported(String),
    #[error("invalid cover: {0}")]
    Cover(String),
}

/// An edited file may come back with a different spelling on a case-insensitive
/// volume. A folded name is only a candidate, never proof of a rename.
pub(super) struct EditedPaths(HashMap<String, Option<String>>);

impl EditedPaths {
    pub(super) async fn in_folder(db: &Db, folder: &Path) -> Result<Self, am_db::DbError> {
        let mut names = HashMap::new();
        for path in db.edited_local_paths(folder).await? {
            names
                .entry(path.to_lowercase())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(path));
        }
        Ok(Self(names))
    }

    pub(super) fn case_change<'a>(&'a self, path: &'a Path) -> Option<(&'a str, &'a str)> {
        if self.0.is_empty() {
            return None;
        }
        let name = path.to_str()?;
        let old = self.0.get(&name.to_lowercase())?.as_deref()?;
        if old == name {
            return None;
        }
        // A missing or inaccessible file isn't evidence of identity. Two
        // case-sensitive siblings also resolve to different paths.
        let saved = Path::new(old).canonicalize().ok()?;
        (saved == path.canonicalize().ok()?).then_some((old, name))
    }
}

fn filled(value: &str) -> Option<String> {
    Some(value.trim().to_string()).filter(|v| !v.is_empty())
}

/// The form of a file: what was saved before, or else what its tags say.
pub async fn load_custom(db: &Db, audio: &Path) -> Result<CustomTrack, CustomError> {
    let key = audio.display().to_string();
    let saved = db.local_track_by_path(&key).await?.map(|(row, _)| row);
    let info = db.custom_info(&key).await?.unwrap_or_default();
    let row = match saved {
        Some(row) => row,
        None => read_row(audio)?,
    };
    Ok(CustomTrack {
        audio: audio.to_path_buf(),
        cover: None,
        title: row.title,
        artist: row.artist,
        album: row.album,
        album_artist: row.album_artist.unwrap_or_default(),
        composer: info.composer.unwrap_or_default(),
        genre: row.genre.unwrap_or_default(),
        comment: info.comment.unwrap_or_default(),
        year: row.year,
        track_number: row.track_number,
        disc_number: row.disc_number,
    })
}

/// The picture inside an audio file.
pub fn embedded_cover(audio: &Path) -> Option<Vec<u8>> {
    am_meta::read_artwork(audio).map(|(bytes, _)| bytes)
}

/// The picture to show for an audio file: the one inside it, or else the cover
/// kept next to it, also when the one inside can't be shown.
pub fn cover(audio: &Path) -> Option<Vec<u8>> {
    embedded_cover(audio)
        .filter(|picture| image::load_from_memory(picture).is_ok())
        .or_else(|| std::fs::read(folder_cover(audio.parent()?)?).ok())
}

fn folder_cover(folder: &Path) -> Option<PathBuf> {
    const NAMES: [&str; 9] = [
        "cover.jpg",
        "cover.jpeg",
        "cover.png",
        "folder.jpg",
        "folder.jpeg",
        "folder.png",
        "front.jpg",
        "front.jpeg",
        "front.png",
    ];
    // Listed rather than guessed: some systems tell `Folder.jpg` from `folder.jpg`.
    let files = std::fs::read_dir(folder).ok()?.flatten();
    files
        .filter_map(|file| {
            let name = file.file_name().to_str()?.to_ascii_lowercase();
            let rank = NAMES.iter().position(|known| *known == name)?;
            Some((rank, file.path()))
        })
        .min()
        .map(|(_, path)| path)
}

fn read_row(audio: &Path) -> Result<am_db::LocalTrack, CustomError> {
    let shown = audio.display().to_string();
    let size = std::fs::metadata(audio)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .ok_or_else(|| CustomError::Missing(shown.clone()))?
        .len();
    let tags = am_meta::read_tags(audio).map_err(|_| CustomError::Unsupported(shown))?;
    Ok(track_from_tags(audio, &tags, size))
}

/// Stores the track with the user's fields. The cover is copied into
/// `covers_dir`, so it survives the original image being moved or deleted.
pub async fn save_custom(
    db: &Db,
    covers_dir: &Path,
    form: &CustomTrack,
) -> Result<i64, CustomError> {
    let mut row = read_row(&form.audio)?;
    if let Some(title) = filled(&form.title) {
        row.title = title;
    }
    if let Some(artist) = filled(&form.artist) {
        row.artist = artist;
    }
    if let Some(album) = filled(&form.album) {
        row.album = album;
    }
    row.album_artist = filled(&form.album_artist);
    row.genre = filled(&form.genre);
    row.year = form.year;
    row.track_number = form.track_number;
    row.disc_number = form.disc_number;

    let previous = db.custom_info(&row.path).await?.and_then(|info| info.cover);
    let picture = match &form.cover {
        Some(image) => Some(std::fs::read(image).map_err(|e| CustomError::Cover(e.to_string()))?),
        None if previous.is_none() => am_meta::read_artwork(&form.audio).map(|(bytes, _)| bytes),
        None => None,
    };
    let stored = match picture.map(|bytes| store_cover(covers_dir, &bytes)) {
        Some(Ok(path)) => Some(path),
        // A broken embedded picture is not worth refusing the track for.
        Some(Err(error)) if form.cover.is_some() => return Err(error),
        _ => None,
    };

    let id = db.upsert_local_track(&row).await?;
    db.set_custom_info(
        &row.path,
        &CustomInfo {
            composer: filled(&form.composer),
            comment: filled(&form.comment),
            cover: stored.clone().or_else(|| previous.clone()),
        },
    )
    .await?;
    if let (Some(_), Some(old)) = (stored, previous) {
        let _ = std::fs::remove_file(old);
    }
    Ok(id)
}

fn store_cover(dir: &Path, bytes: &[u8]) -> Result<String, CustomError> {
    let bad = |e: String| CustomError::Cover(e);
    let mut image = image::load_from_memory(bytes).map_err(|e| bad(e.to_string()))?;
    if image.width() > COVER_SIZE || image.height() > COVER_SIZE {
        image = image.thumbnail(COVER_SIZE, COVER_SIZE);
    }
    std::fs::create_dir_all(dir).map_err(|e| bad(e.to_string()))?;
    // A new name every time: the interface caches covers by their address.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let path = dir.join(format!("{stamp}.png"));
    image
        .to_rgba8()
        .save(&path)
        .map_err(|e| bad(e.to_string()))?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second of silence in a WAV file.
    fn wav(path: &Path) {
        let data = 8_000_u32 * 2;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + data).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(8_000_u32.to_le_bytes());
        bytes.extend(16_000_u32.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data.to_le_bytes());
        bytes.resize(bytes.len() + data as usize, 0);
        std::fs::write(path, bytes).expect("wav");
    }

    /// A FLAC file without sound, with `picture` as its front cover.
    fn flac(path: &Path, picture: &[u8]) {
        let mut info = vec![0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0, 0x0a, 0xc4, 0x42, 0xf0];
        info.resize(34, 0);
        let mut cover = 3_u32.to_be_bytes().to_vec();
        cover.extend(9_u32.to_be_bytes());
        cover.extend(b"image/png");
        cover.extend([0; 20]);
        cover.extend((picture.len() as u32).to_be_bytes());
        cover.extend(picture);
        let mut bytes = b"fLaC".to_vec();
        for (kind, block) in [(0_u8, info), (4, vec![0; 8]), (0x80 | 6, cover)] {
            bytes.push(kind);
            bytes.extend(&(block.len() as u32).to_be_bytes()[1..]);
            bytes.extend(block);
        }
        std::fs::write(path, bytes).expect("flac");
    }

    /// A small picture of one shade.
    fn png(shade: u8) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([shade, 0, 0, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("png");
        bytes.into_inner()
    }

    #[test]
    fn a_picture_that_cannot_be_shown_gives_way_to_the_one_of_the_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let song = dir.path().join("a.flac");
        flac(&song, b"broken");
        assert_eq!(cover(&song), None);
        std::fs::write(dir.path().join("Front.png"), png(1)).expect("picture");
        assert_eq!(cover(&song), Some(png(1)));
    }

    #[test]
    fn a_song_shows_its_own_picture_before_the_one_of_its_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (with, without) = (dir.path().join("a.flac"), dir.path().join("b.wav"));
        let inside = png(9);
        flac(&with, &inside);
        wav(&without);
        assert_eq!(cover(&with).as_ref(), Some(&inside));
        assert_eq!(cover(&without), None);

        std::fs::write(dir.path().join("folder.png"), b"second").expect("picture");
        std::fs::write(dir.path().join("Cover.JPG"), b"first").expect("picture");
        assert_eq!(cover(&with).as_ref(), Some(&inside));
        assert_eq!(cover(&without).as_deref(), Some(&b"first"[..]));
    }

    #[tokio::test]
    async fn a_change_of_case_keeps_edits_only_for_the_same_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let old = dir.path().join("song.wav");
        let new = dir.path().join("SONG.wav");
        wav(&old);
        let db = Db::open_memory().await.expect("db");
        let cover = dir.path().join("picture.png");
        image::RgbaImage::new(4, 4).save(&cover).expect("cover");
        let song = CustomTrack {
            audio: old.clone(),
            cover: Some(cover),
            title: "My title".into(),
            comment: "First take".into(),
            ..Default::default()
        };
        let id = save_custom(&db, &dir.path().join("covers"), &song)
            .await
            .expect("save");
        let artwork = db.custom_covers().await.unwrap()[&old.display().to_string()].clone();
        // Use the volume's actual case rules, including case-sensitive folders on Windows.
        let same = new.try_exists().unwrap();
        let edited = if same {
            let temp = dir.path().join("moving");
            std::fs::rename(&old, &temp).unwrap();
            std::fs::rename(&temp, &new).unwrap();
            &new
        } else {
            wav(&new);
            &old
        };

        for _ in 0..2 {
            crate::scan_folder(&db, dir.path(), &crate::ScanConfig::default())
                .await
                .expect("scan");
            let saved = db.local_track(id).await.unwrap().expect("original ID");
            assert_eq!(saved.path, edited.display().to_string());
            assert_eq!(saved.title, "My title");
            assert_eq!(
                load_custom(&db, edited).await.unwrap().comment,
                "First take"
            );
            let covers = db.custom_covers().await.unwrap();
            assert_eq!(covers.len(), 1);
            assert_eq!(covers[&saved.path], artwork);
            assert_eq!(
                db.local_track_count().await.unwrap(),
                if same { 1 } else { 2 }
            );
            if !same {
                assert_ne!(load_custom(&db, &new).await.unwrap().title, "My title");
            }
        }
    }

    #[tokio::test]
    async fn typed_fields_survive_a_new_scan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let audio = dir.path().join("song.wav");
        wav(&audio);
        let cover = dir.path().join("cover.png");
        image::RgbaImage::new(4, 4).save(&cover).expect("cover");
        let db = Db::open_memory().await.expect("db");

        let form = CustomTrack {
            audio: audio.clone(),
            cover: Some(cover),
            title: "My title".into(),
            composer: "Artist".into(),
            year: Some(1999),
            ..CustomTrack::default()
        };
        let covers = dir.path().join("covers");
        save_custom(&db, &covers, &form).await.expect("save");

        crate::scan_folder(&db, dir.path(), &crate::ScanConfig::default())
            .await
            .expect("scan");
        let loaded = load_custom(&db, &audio).await.expect("load");
        assert_eq!(loaded.title, "My title");
        assert_eq!(loaded.composer, "Artist");
        assert_eq!(loaded.year, Some(1999));
        assert_eq!(db.custom_covers().await.expect("covers").len(), 1);
    }
}
