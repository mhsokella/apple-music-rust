//! Now Playing and remote media controls on macOS via `MediaPlayer.framework`:
//! `MPNowPlayingInfoCenter` and `MPRemoteCommandCenter`.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_app_kit::NSImage;
use objc2_foundation::{NSData, NSMutableDictionary, NSNumber, NSOperationQueue, NSString, NSURL};
use objc2_media_player::{
    MPChangePlaybackPositionCommandEvent, MPChangeRepeatModeCommandEvent,
    MPChangeShuffleModeCommandEvent, MPMediaItemArtwork, MPMediaItemPropertyAlbumTitle,
    MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyPlaybackDuration,
    MPMediaItemPropertyTitle, MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyDefaultPlaybackRate,
    MPNowPlayingInfoPropertyElapsedPlaybackTime, MPNowPlayingInfoPropertyMediaType,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommandCenter,
    MPRemoteCommandEvent, MPRemoteCommandHandlerStatus, MPRepeatType, MPShuffleType,
};
use parking_lot::Mutex;
use rust_glass::winit::window::Window;

use super::Shown;
use crate::{Message, Repeat};

/// Re-publish elapsed playback time periodically while playing so external
/// consumers (Control Center, Alcove, etc.) stay tightly in sync.
const REFRESH: Duration = Duration::from_secs(5);

struct Session {
    shown: Option<Shown>,
    at: Instant,
    news: Sender<Option<Shown>>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

/// Holds the opaque handler targets returned by `MPRemoteCommand::addTargetWithHandler:`
/// for the lifetime of the app so they are never unexpectedly released.
struct RemoteTargets(#[allow(dead_code)] Vec<Retained<AnyObject>>);
unsafe impl Send for RemoteTargets {}
static REMOTE_TARGETS: Mutex<Option<RemoteTargets>> = Mutex::new(None);

pub fn install(_window: &Window, send: impl Fn(Message) + Send + Sync + 'static) {
    let playing = Arc::new(AtomicBool::new(false));
    let targets = register_commands(playing.clone(), send);
    *REMOTE_TARGETS.lock() = Some(RemoteTargets(targets));

    let (news, received) = std::sync::mpsc::channel::<Option<Shown>>();
    *SESSION.lock() = Some(Session {
        shown: None,
        at: Instant::now(),
        news,
    });

    // Cover downloads and disk reads stay off the main/UI thread.
    std::thread::Builder::new()
        .name("macos-media-session".into())
        .spawn(move || {
            let mut cached_cover: Option<(String, Vec<u8>)> = None;
            for shown in received {
                let artwork_bytes = match shown.as_ref().and_then(|s| s.cover.as_deref()) {
                    Some(url) => {
                        if cached_cover.as_ref().map(|(u, _)| u.as_str()) != Some(url) {
                            cached_cover = load_cover_bytes(url).map(|b| (url.to_string(), b));
                        }
                        cached_cover.as_ref().map(|(_, b)| b.clone())
                    }
                    None => None,
                };
                playing.store(shown.as_ref().is_some_and(|s| s.playing), Ordering::Release);
                let update = shown;
                let block = RcBlock::new(move || {
                    apply_now_playing(update.as_ref(), artwork_bytes.as_deref());
                });
                let main_queue = NSOperationQueue::mainQueue();
                unsafe {
                    main_queue.addOperationWithBlock(&block);
                }
            }
        })
        .ok();
}

pub fn sync(shown: Option<Shown>) {
    let mut session = SESSION.lock();
    let Some(session) = session.as_mut() else {
        return;
    };
    let passed = session.at.elapsed();
    let same = match (&shown, &session.shown) {
        (Some(now), Some(before)) => {
            now.follows(before, passed.as_millis() as u64) && (passed < REFRESH || !now.playing)
        }
        (None, None) => true,
        _ => false,
    };
    if !same {
        session.shown.clone_from(&shown);
        session.at = Instant::now();
        let _ = session.news.send(shown);
    }
}

fn register_commands(
    playing: Arc<AtomicBool>,
    send: impl Fn(Message) + Send + Sync + 'static,
) -> Vec<Retained<AnyObject>> {
    let send = Arc::new(send);
    let mut targets = Vec::new();
    let center = unsafe { MPRemoteCommandCenter::sharedCommandCenter() };

    unsafe {
        let play_cmd = center.playCommand();
        play_cmd.setEnabled(true);
        let send_play = send.clone();
        let playing_play = playing.clone();
        let block = RcBlock::new(move |_event: NonNull<MPRemoteCommandEvent>| {
            if !playing_play.load(Ordering::Acquire) {
                send_play(Message::TogglePlay);
            }
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(play_cmd.addTargetWithHandler(&block));

        let pause_cmd = center.pauseCommand();
        pause_cmd.setEnabled(true);
        let send_pause = send.clone();
        let block = RcBlock::new(move |_event: NonNull<MPRemoteCommandEvent>| {
            send_pause(Message::Pause);
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(pause_cmd.addTargetWithHandler(&block));

        let toggle_cmd = center.togglePlayPauseCommand();
        toggle_cmd.setEnabled(true);
        let send_toggle = send.clone();
        let block = RcBlock::new(move |_event: NonNull<MPRemoteCommandEvent>| {
            send_toggle(Message::TogglePlay);
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(toggle_cmd.addTargetWithHandler(&block));

        let next_cmd = center.nextTrackCommand();
        next_cmd.setEnabled(true);
        let send_next = send.clone();
        let block = RcBlock::new(move |_event: NonNull<MPRemoteCommandEvent>| {
            send_next(Message::Next);
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(next_cmd.addTargetWithHandler(&block));

        let prev_cmd = center.previousTrackCommand();
        prev_cmd.setEnabled(true);
        let send_prev = send.clone();
        let block = RcBlock::new(move |_event: NonNull<MPRemoteCommandEvent>| {
            send_prev(Message::Previous);
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(prev_cmd.addTargetWithHandler(&block));

        let seek_cmd = center.changePlaybackPositionCommand();
        seek_cmd.setEnabled(true);
        let send_seek = send.clone();
        let block = RcBlock::new(move |event: NonNull<MPRemoteCommandEvent>| {
            let pos_event = event
                .cast::<MPChangePlaybackPositionCommandEvent>()
                .as_ref();
            let secs = pos_event.positionTime();
            send_seek(Message::Seek((secs.max(0.0) * 1000.0) as f32));
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(seek_cmd.addTargetWithHandler(&block));

        let shuffle_cmd = center.changeShuffleModeCommand();
        shuffle_cmd.setEnabled(true);
        let send_shuffle = send.clone();
        let block = RcBlock::new(move |event: NonNull<MPRemoteCommandEvent>| {
            let event = event.cast::<MPChangeShuffleModeCommandEvent>();
            let on = event.as_ref().shuffleType() != MPShuffleType::Off;
            send_shuffle(Message::SetShuffle(on));
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(shuffle_cmd.addTargetWithHandler(&block));

        let repeat_cmd = center.changeRepeatModeCommand();
        repeat_cmd.setEnabled(true);
        let block = RcBlock::new(move |event: NonNull<MPRemoteCommandEvent>| {
            let event = event.cast::<MPChangeRepeatModeCommandEvent>();
            send(Message::SetRepeat(repeat_of(event.as_ref().repeatType())));
            MPRemoteCommandHandlerStatus::Success
        });
        targets.push(repeat_cmd.addTargetWithHandler(&block));
    }

    targets
}

fn repeat_of(kind: MPRepeatType) -> Repeat {
    match kind {
        MPRepeatType::One => Repeat::One,
        MPRepeatType::All => Repeat::All,
        _ => Repeat::Off,
    }
}

fn repeat_type(repeat: Repeat) -> MPRepeatType {
    match repeat {
        Repeat::Off => MPRepeatType::Off,
        Repeat::All => MPRepeatType::All,
        Repeat::One => MPRepeatType::One,
    }
}

/// Tells the system which shuffle and repeat are on.
fn apply_modes(shown: &Shown) {
    unsafe {
        let center = MPRemoteCommandCenter::sharedCommandCenter();
        center
            .changeShuffleModeCommand()
            .setCurrentShuffleType(if shown.shuffle {
                MPShuffleType::Items
            } else {
                MPShuffleType::Off
            });
        center
            .changeRepeatModeCommand()
            .setCurrentRepeatType(repeat_type(shown.repeat));
    }
}

fn apply_now_playing(shown: Option<&Shown>, artwork_bytes: Option<&[u8]>) {
    unsafe {
        let center = MPNowPlayingInfoCenter::defaultCenter();
        let Some(shown) = shown else {
            center.setNowPlayingInfo(None);
            center.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
            return;
        };
        apply_modes(shown);

        let info: Retained<NSMutableDictionary<NSString, AnyObject>> = NSMutableDictionary::new();

        let title = NSString::from_str(&shown.title);
        info.insert(
            MPMediaItemPropertyTitle,
            &*Retained::cast_unchecked::<AnyObject>(title),
        );
        let artist = NSString::from_str(&shown.artist);
        info.insert(
            MPMediaItemPropertyArtist,
            &*Retained::cast_unchecked::<AnyObject>(artist),
        );
        let album = NSString::from_str(&shown.album);
        info.insert(
            MPMediaItemPropertyAlbumTitle,
            &*Retained::cast_unchecked::<AnyObject>(album),
        );

        let duration_secs = shown.duration as f64 / 1000.0;
        let elapsed_secs = shown.position.min(shown.duration) as f64 / 1000.0;
        let rate = if shown.playing {
            f64::from(shown.speed)
        } else {
            0.0
        };

        let duration_num = NSNumber::new_f64(duration_secs);
        info.insert(
            MPMediaItemPropertyPlaybackDuration,
            &*Retained::cast_unchecked::<AnyObject>(duration_num),
        );
        let elapsed_num = NSNumber::new_f64(elapsed_secs);
        info.insert(
            MPNowPlayingInfoPropertyElapsedPlaybackTime,
            &*Retained::cast_unchecked::<AnyObject>(elapsed_num),
        );
        let rate_num = NSNumber::new_f64(rate);
        info.insert(
            MPNowPlayingInfoPropertyPlaybackRate,
            &*Retained::cast_unchecked::<AnyObject>(rate_num),
        );
        let default_rate_num = NSNumber::new_f64(f64::from(shown.speed));
        info.insert(
            MPNowPlayingInfoPropertyDefaultPlaybackRate,
            &*Retained::cast_unchecked::<AnyObject>(default_rate_num),
        );
        // 1 == MPNowPlayingInfoMediaType::Audio
        let media_type = NSNumber::new_u32(1);
        info.insert(
            MPNowPlayingInfoPropertyMediaType,
            &*Retained::cast_unchecked::<AnyObject>(media_type),
        );

        if let Some(bytes) = artwork_bytes {
            if let Some(artwork) = make_artwork(bytes) {
                info.insert(
                    MPMediaItemPropertyArtwork,
                    &*Retained::cast_unchecked::<AnyObject>(artwork),
                );
            }
        }

        center.setNowPlayingInfo(Some(&info));
        center.setPlaybackState(if shown.playing {
            MPNowPlayingPlaybackState::Playing
        } else {
            MPNowPlayingPlaybackState::Paused
        });
    }
}

fn make_artwork(bytes: &[u8]) -> Option<Retained<MPMediaItemArtwork>> {
    let data = NSData::with_bytes(bytes);
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    let size = image.size();
    let handler = RcBlock::new(move |_requested_size: objc2_foundation::NSSize| {
        let img = image.clone();
        unsafe { NonNull::new_unchecked(Retained::autorelease_ptr(img)) }
    });
    Some(unsafe {
        MPMediaItemArtwork::initWithBoundsSize_requestHandler(
            MPMediaItemArtwork::alloc(),
            size,
            &handler,
        )
    })
}

fn load_cover_bytes(address: &str) -> Option<Vec<u8>> {
    if let Some(path) = address.strip_prefix("file:") {
        let clean = path.strip_prefix("//").unwrap_or(path);
        return std::fs::read(clean).ok();
    }
    if let Some(audio) = address.strip_prefix(am_catalog::AUDIO_ART) {
        return crate::audio_cover(audio);
    }
    let ns_url = NSString::from_str(address);
    let url = NSURL::URLWithString(&ns_url)?;
    let data = NSData::dataWithContentsOfURL(&url)?;
    Some(data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_is_told_what_it_asked_for() {
        let center = unsafe { MPRemoteCommandCenter::sharedCommandCenter() };
        for repeat in [Repeat::One, Repeat::All, Repeat::Off] {
            for shuffle in [true, false] {
                apply_modes(&Shown {
                    shuffle,
                    repeat,
                    ..Shown::default()
                });
                let (kind, mixed) = unsafe {
                    (
                        center.changeRepeatModeCommand().currentRepeatType(),
                        center.changeShuffleModeCommand().currentShuffleType(),
                    )
                };
                assert_eq!(repeat_of(kind), repeat);
                assert_eq!(mixed != MPShuffleType::Off, shuffle);
            }
        }
    }
}
