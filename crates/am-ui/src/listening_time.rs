//! Time heard on this computer. The local history does not depend on the
//! rules, credentials or activity queue of a sharing service.

use std::cell::Cell;
use std::time::{Duration, Instant};

use am_db::StartedPlay;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

// Reports arrive every 100 ms. A delayed dispatcher can release two together.
const JITTER: Duration = Duration::from_millis(250);
const LONG_GAP: Duration = Duration::from_secs(2);
const MAX_WRITES: usize = 16;

#[derive(Default)]
struct Clock {
    last: Option<(u64, Instant, f32)>,
    heard: Duration,
    spare: Duration,
    // The prefix reached by advancing playback. Rewinding and hearing a
    // passage again adds time, but cannot fill a gap left by a forward seek.
    through: u64,
    last_position: u64,
    seeking: Option<(u64, Instant)>,
}

impl Clock {
    fn interrupt(&mut self) {
        self.last = None;
        self.spare = Duration::ZERO;
    }

    fn seek(&mut self, target: u64) {
        self.interrupt();
        self.seeking = Some((target, Instant::now()));
    }

    fn observe(&mut self, position: u64, now: Instant, speed: f32) {
        // Ordinary seeks have no completion event. An old position may
        // already be waiting in the channel when the slider is released.
        if let Some((target, issued)) = self.seeking {
            // A source can clamp the seek. Re-anchor instead of waiting
            // forever for a point it cannot reach.
            if position.abs_diff(target) > 1_000 && now.saturating_duration_since(issued) < LONG_GAP
            {
                return;
            }
            self.seeking = None;
        }
        self.last_position = position;
        let Some((previous, when, rate)) = self.last.replace((position, now, speed)) else {
            return;
        };
        let elapsed = now.saturating_duration_since(when);
        let delta = position.saturating_sub(previous);
        if rate != speed || delta == 0 || elapsed > LONG_GAP {
            self.spare = Duration::ZERO;
            return;
        }
        let advance = Duration::from_millis(delta).div_f64(f64::from(rate));
        if advance > elapsed + JITTER {
            self.spare = Duration::ZERO;
            return;
        }
        // Cap by both elapsed wall time and advancing audio. A small credit
        // absorbs e.g. 80/120 ms delivery of two 100 ms reports.
        let available = elapsed + self.spare;
        let heard = advance.min(available);
        self.heard += heard;
        self.spare = available.saturating_sub(heard).min(JITTER);
        if previous <= self.through.saturating_add(500) {
            self.through = self.through.max(position);
        }
    }

    fn completed(&self, natural: bool) -> bool {
        natural
            && !self.heard.is_zero()
            && self.seeking.is_none()
            && self.through >= self.last_position
    }
}

struct Occurrence {
    id: String,
    expected: Option<String>,
    /// A press on Next that needs another page before it can advance.
    waiting_for: Option<u64>,
    clock: Clock,
    row: oneshot::Receiver<StartedPlay>,
}

#[derive(PartialEq)]
enum End {
    Natural,
    Next,
    Interrupted,
}

#[derive(Default)]
pub(crate) struct ListeningTime {
    current: Option<Occurrence>,
    rate: Cell<Option<f32>>,
    writes: JoinSet<()>,
}

impl ListeningTime {
    /// One receipt for each local history insert. A failed preloaded handoff
    /// can resolve the same source a second time before it ever starts.
    pub fn begin(&mut self, id: &str, label: String) -> Option<oneshot::Sender<StartedPlay>> {
        if let Some(play) = self
            .current
            .as_mut()
            .filter(|play| play.id == id && play.expected.is_some())
        {
            play.expected = Some(label);
            return None;
        }
        self.finish(false);
        let (sender, row) = oneshot::channel();
        self.current = Some(Occurrence {
            id: id.to_owned(),
            expected: Some(label),
            waiting_for: None,
            clock: Clock::default(),
            row,
        });
        Some(sender)
    }

    pub fn rate(&self, speed: f32) {
        self.rate
            .set((speed.is_finite() && speed > 0.0).then_some(speed));
    }

    /// Keep the same play receipt when a manual handoff needs a fresh source.
    pub fn reopen(&mut self, label: &str) {
        if let Some(play) = &mut self.current {
            play.expected = Some(label.to_owned());
            play.clock.interrupt();
        }
    }

    pub fn prepared(&mut self, label: &str) {
        if let Some(play) = &mut self.current {
            if play.expected.as_deref() == Some(label) {
                play.expected = None;
            }
            // Changing outputs can prepare the same deck again.
            play.clock.interrupt();
        }
    }

    pub fn interrupt(&mut self) {
        if let Some(play) = &mut self.current {
            play.clock.interrupt();
        }
    }

    pub fn seek(&mut self, target: u64) {
        if let Some(play) = &mut self.current {
            play.clock.seek(target);
        }
    }

    pub fn position(&mut self, position: u64, playing: bool, skips_effects: bool) {
        let Some(play) = self.current.as_mut().filter(|play| play.expected.is_none()) else {
            return;
        };
        if playing {
            let rate = if skips_effects {
                1.0
            } else {
                self.rate.get().unwrap_or(1.0)
            };
            play.clock.observe(position, Instant::now(), rate);
        } else {
            play.clock.interrupt();
        }
    }

    pub fn finish(&mut self, natural: bool) {
        self.end(if natural {
            End::Natural
        } else {
            End::Interrupted
        });
    }

    pub fn skip(&mut self) {
        self.end(End::Next);
    }

    pub fn wait_for_next(&mut self, generation: u64) {
        if let Some(play) = &mut self.current {
            play.waiting_for = Some(generation);
        }
    }

    /// A background refill, an old page and an empty page aren't skips.
    pub fn advanced(&mut self, generation: u64) {
        if self
            .current
            .as_ref()
            .is_some_and(|play| play.waiting_for == Some(generation))
        {
            self.skip();
        }
    }

    /// Only track changes initiate writes. No SQL, channel or allocation
    /// on an ordinary position event or on the audio callback.
    fn end(&mut self, end: End) {
        let Some(play) = self.current.take() else {
            return;
        };
        let heard = play.clock.heard;
        if heard.as_millis() == 0 {
            return;
        }
        while let Some(result) = self.writes.try_join_next() {
            if let Err(error) = result {
                tracing::warn!(%error, "listening update stopped");
            }
        }
        if self.writes.len() >= MAX_WRITES {
            // Retain the original start when storage is unavailable.
            tracing::warn!("listening updates are still pending");
            return;
        }
        let completed = play.clock.completed(end == End::Natural);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        self.writes.spawn_on(
            async move {
                if let Ok(row) = play.row.await {
                    let result = if end == End::Next {
                        row.skipped(heard).await
                    } else {
                        row.finish(heard, completed).await
                    };
                    if let Err(error) = result {
                        tracing::warn!(%error, "could not save listening time");
                    }
                }
            },
            &runtime,
        );
    }

    /// A change of privacy settings takes effect without finalizing the
    /// current song as a complete play. The next song uses the new choice.
    pub fn cancel(&mut self) {
        self.current = None;
    }

    pub fn close(&mut self) -> JoinSet<()> {
        self.finish(false);
        std::mem::take(&mut self.writes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn wall_time_is_bounded_by_advancing_playback() {
        let mut clock = Clock::default();
        let at = Instant::now();
        clock.observe(0, at, 1.0);
        clock.observe(100, at + ms(120), 1.0);
        clock.observe(200, at + ms(200), 1.0);
        assert_eq!(clock.heard, ms(200));
        clock.observe(200, at + ms(300), 1.0);
        clock.observe(200, at + ms(800), 1.0);
        clock.observe(300, at + ms(900), 1.0);
        clock.interrupt();
        clock.observe(300, at + ms(15_000), 1.0);
        clock.observe(400, at + ms(15_100), 1.0);
        clock.observe(450, at + ms(45_000), 1.0);
        assert_eq!(clock.heard, ms(400));
        clock.observe(550, at + ms(45_100), 1.0);
        assert_eq!(clock.heard, ms(500));
        assert!(clock.completed(true));
        assert!(!clock.completed(false));
    }

    #[test]
    fn seeking_to_the_end_does_not_complete_the_play() {
        let mut clock = Clock::default();
        let at = Instant::now();
        clock.observe(0, at, 1.0);
        clock.observe(100, at + ms(100), 1.0);
        clock.seek(59_900);
        assert!(!clock.completed(true));
        clock.observe(200, at + ms(200), 1.0);
        clock.observe(59_900, at + ms(300), 1.0);
        clock.observe(60_000, at + ms(400), 1.0);
        assert_eq!(clock.heard, ms(200));
        assert!(!clock.completed(true));
        clock.seek(0);
        clock.observe(0, at + ms(500), 1.0);
        for i in 1..=600 {
            clock.observe(100 * i, at + ms(500 + 100 * i), 1.0);
        }
        assert_eq!(clock.heard, ms(60_200));
        assert!(clock.completed(true));
    }

    #[test]
    fn a_restored_offset_or_a_change_of_speed_is_not_a_time_credit() {
        let mut clock = Clock::default();
        let at = Instant::now();
        clock.observe(120_000, at, 0.5);
        clock.observe(120_050, at + ms(100), 0.5);
        clock.observe(120_100, at + ms(200), 1.5);
        clock.observe(120_250, at + ms(300), 1.5);
        assert_eq!(clock.heard, ms(200));
        assert!(!clock.completed(true));
    }

    #[test]
    fn retry_binds_the_existing_play_to_the_new_source() {
        let mut time = ListeningTime::default();
        let _receipt = time.begin("song", "queued".into()).unwrap();
        time.prepared("queued");
        time.reopen("direct");
        time.prepared("queued");
        assert_eq!(
            time.current.as_ref().unwrap().expected.as_deref(),
            Some("direct")
        );
        time.prepared("direct");
        assert_eq!(time.current.as_ref().unwrap().expected, None);
    }

    #[tokio::test]
    async fn skips_need_advancing_audio_and_an_accepted_next() {
        let db = am_db::Db::open_memory().await.unwrap();
        let mut log = ListeningTime::default();
        let at = Instant::now();
        for n in 0..7 {
            let row = db.begin_play("track", "same").await.unwrap();
            let receipt = log.begin("same", "deck".into()).unwrap();
            assert!(receipt.send(row).is_ok());
            log.prepared("deck");
            if n != 0 {
                let clock = &mut log.current.as_mut().unwrap().clock;
                clock.observe(0, at, 1.0);
                clock.observe(100, at + ms(100), 1.0);
            }
            match n {
                0 | 1 => log.skip(),
                2 => log.finish(false),
                3 => {
                    log.seek(59_900);
                    log.finish(true);
                }
                4 => {
                    log.wait_for_next(7);
                    log.advanced(6);
                    log.finish(true);
                }
                5 => {
                    log.wait_for_next(8);
                    log.advanced(8);
                    log.advanced(8);
                }
                _ => {
                    log.wait_for_next(9);
                    log.cancel();
                    log.advanced(9);
                }
            }
        }
        let mut writes = log.close();
        while let Some(result) = writes.join_next().await {
            result.unwrap();
        }
        let today = chrono::Local::now().date_naive();
        assert_eq!(
            am_db::listening::skips(&db, "track", today).await.unwrap()[0],
            2
        );
        let summary = db.play_summary("track", None, 0).await.unwrap();
        assert_eq!(
            (summary.plays, summary.listened_ms, summary.finished),
            (7, 500, 1)
        );
    }

    #[test]
    fn a_prepared_fallback_reuses_the_start_but_repeat_gets_its_own() {
        let mut log = ListeningTime::default();
        let _pending = log.begin("7", "7".into()).unwrap();
        assert!(log.begin("7", "file".into()).is_none());
        log.prepared("7");
        log.position(100, true, false);
        assert!(log.current.as_ref().unwrap().clock.last.is_none());
        log.rate(0.5);
        log.prepared("file");
        log.position(100, true, true);
        assert_eq!(log.current.as_ref().unwrap().clock.last.unwrap().2, 1.0);
        log.position(100, false, false);
        assert!(log.current.as_ref().unwrap().clock.last.is_none());
        log.position(100, true, false);
        assert_eq!(log.current.as_ref().unwrap().clock.last.unwrap().2, 0.5);
        log.finish(false);
        assert!(log.begin("7", "file".into()).is_some());
    }
}
