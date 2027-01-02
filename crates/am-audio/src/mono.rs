//! Real-time stereo-to-mono downmix stage.
//!
//! Sums the front left and right channels with `M = 0.5 * (L + R)` and writes
//! `M` back to both channels. Smoothly ramps the wet mix factor between `0.0`
//! and `1.0` over [`RAMP_SECS`] (10 ms) to prevent pops, clicks, and zipper
//! noise when toggled mid-track.
//!
//! Holds only scalar state: zero heap allocations or locks on the audio thread.

/// Linear ramp duration when toggling Mono Audio on or off, in seconds (10 ms).
pub const RAMP_SECS: f64 = 0.010;

/// Zero-allocation stereo-to-mono downmixer with linear crossfade smoothing.
#[derive(Debug, Clone, Default)]
pub(crate) struct MonoDownmix {
    rate: u32,
    mix_step: f64,
    /// Current wet/dry blend (`0.0` = bypassed, `1.0` = full mono).
    mix: f64,
}

impl MonoDownmix {
    /// True while mono blending is active, including the fade-out ramp to `0.0`.
    #[cfg(test)]
    pub(crate) fn is_active(&self) -> bool {
        self.mix > 0.0
    }

    #[cfg(test)]
    pub(crate) fn mix(&self) -> f64 {
        self.mix
    }

    /// Updates sample-rate-dependent step size without resetting `mix`, so
    /// sample-rate changes mid-ramp do not click.
    fn configure(&mut self, rate: u32) {
        if self.rate == rate {
            return;
        }
        self.rate = rate;
        self.mix_step = 1.0 / (RAMP_SECS * f64::from(rate));
    }

    /// Processes `got` interleaved 32-bit float frames in place.
    ///
    /// Self-bypasses without touching any bytes only when `enabled` is `false`
    /// and the ramp has already settled at `0.0`. For mono/empty channel layouts
    /// (`channels < 2`), snaps `mix` to the target without modifying samples so
    /// switching back to stereo never leaves a stale ramp state. For multichannel
    /// outputs (`channels > 2`), only the front left/right pair is summed.
    pub(crate) fn apply(
        &mut self,
        sound: &mut [u8],
        got: usize,
        (channels, rate): (usize, u32),
        enabled: bool,
    ) {
        if got == 0 || rate == 0 || (!enabled && self.mix == 0.0) {
            return;
        }
        if channels < 2 {
            self.mix = if enabled { 1.0 } else { 0.0 };
            return;
        }
        self.configure(rate);
        let width = channels * 4;
        let goal = if enabled { 1.0 } else { 0.0 };

        for frame in sound.chunks_exact_mut(width).take(got) {
            if (goal - self.mix).abs() <= self.mix_step {
                self.mix = goal;
            } else if goal > self.mix {
                self.mix += self.mix_step;
            } else {
                self.mix -= self.mix_step;
            }

            if self.mix == 0.0 {
                if !enabled {
                    break;
                }
                continue;
            }

            let raw_l = f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
            let raw_r = f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]);
            let left = if raw_l.is_finite() {
                f64::from(raw_l)
            } else {
                0.0
            };
            let right = if raw_r.is_finite() {
                f64::from(raw_r)
            } else {
                0.0
            };
            let mid = 0.5 * (left + right);
            let (out_l, out_r) = if self.mix >= 1.0 {
                (mid, mid)
            } else {
                (
                    left + (mid - left) * self.mix,
                    right + (mid - right) * self.mix,
                )
            };
            frame[0..4].copy_from_slice(&(out_l as f32).to_le_bytes());
            frame[4..8].copy_from_slice(&(out_r as f32).to_le_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const RAMP_FRAMES: usize = (RAMP_SECS * RATE as f64) as usize; // 480

    fn to_bytes(samples: &[f32]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn from_bytes(bytes: &[u8]) -> Vec<f32> {
        bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    }

    fn constant_stereo(left: f32, right: f32, frames: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            out.push(left);
            out.push(right);
        }
        out
    }

    #[test]
    fn off_state_is_bit_identical_passthrough() {
        let mut mono = MonoDownmix::default();
        let input = vec![0.25_f32, -0.75, f32::from_bits(0x8000_0000), 0.123_456_79];
        let original = to_bytes(&input);
        let mut buf = original.clone();
        mono.apply(&mut buf, 2, (2, RATE), false);
        assert_eq!(buf, original);
        assert!(!mono.is_active());
    }

    #[test]
    fn downmix_math_writes_half_sum_to_both_channels() {
        let mut mono = MonoDownmix::default();
        let total = RAMP_FRAMES + 16;
        let input = constant_stereo(0.8, -0.2, total);
        let mut buf = to_bytes(&input);
        mono.apply(&mut buf, total, (2, RATE), true);
        let out = from_bytes(&buf);
        let settled = &out[RAMP_FRAMES * 2..];
        let expected = 0.5_f32 * (0.8 - 0.2);
        for pair in settled.chunks_exact(2) {
            assert!((pair[0] - expected).abs() < 1e-6, "L={}", pair[0]);
            assert!((pair[1] - expected).abs() < 1e-6, "R={}", pair[1]);
            assert_eq!(pair[0].to_bits(), pair[1].to_bits());
        }
        assert_eq!(mono.mix(), 1.0);
        assert!(mono.is_active());
    }

    #[test]
    fn smooth_ramp_is_continuous_on_enable_and_disable() {
        let mut mono = MonoDownmix::default();
        let frames = RAMP_FRAMES + 100;
        let input = constant_stereo(1.0, -1.0, frames);

        // Ramp up 0.0 -> 1.0: L glides smoothly from 1.0 down to 0.0, R from -1.0 up to 0.0.
        let mut on_buf = to_bytes(&input);
        mono.apply(&mut on_buf, frames, (2, RATE), true);
        let on_out = from_bytes(&on_buf);
        let max_expected_step = 1.0 / RAMP_FRAMES as f32 + 1e-5;
        let mut prev_l = 1.0_f32;
        let mut prev_r = -1.0_f32;
        for (idx, pair) in on_out.chunks_exact(2).enumerate() {
            assert!(pair[0] <= prev_l + 1e-6, "non-monotonic L at {idx}");
            assert!(pair[1] >= prev_r - 1e-6, "non-monotonic R at {idx}");
            assert!(
                (pair[0] - prev_l).abs() <= max_expected_step,
                "step jump L at {idx}: {} -> {}",
                prev_l,
                pair[0]
            );
            assert!(
                (pair[1] - prev_r).abs() <= max_expected_step,
                "step jump R at {idx}: {} -> {}",
                prev_r,
                pair[1]
            );
            prev_l = pair[0];
            prev_r = pair[1];
        }
        assert_eq!(on_out[(RAMP_FRAMES + 10) * 2], 0.0);
        assert_eq!(on_out[(RAMP_FRAMES + 10) * 2 + 1], 0.0);

        // Ramp down 1.0 -> 0.0: L glides smoothly from 0.0 back up to 1.0.
        let mut off_buf = to_bytes(&input);
        mono.apply(&mut off_buf, frames, (2, RATE), false);
        let off_out = from_bytes(&off_buf);
        prev_l = 0.0;
        prev_r = 0.0;
        for (idx, pair) in off_out.chunks_exact(2).enumerate() {
            assert!(pair[0] >= prev_l - 1e-6, "non-monotonic L down at {idx}");
            assert!(pair[1] <= prev_r + 1e-6, "non-monotonic R down at {idx}");
            assert!(
                (pair[0] - prev_l).abs() <= max_expected_step,
                "step jump L down at {idx}: {} -> {}",
                prev_l,
                pair[0]
            );
            prev_l = pair[0];
            prev_r = pair[1];
        }
        assert!(!mono.is_active());
    }

    #[test]
    fn ramp_completes_before_bypassing() {
        let mut mono = MonoDownmix::default();
        let half = RAMP_FRAMES / 2;

        // Fully engage mono first.
        let mut warm = to_bytes(&constant_stereo(1.0, 0.0, RAMP_FRAMES + 10));
        mono.apply(&mut warm, RAMP_FRAMES + 10, (2, RATE), true);
        assert_eq!(mono.mix(), 1.0);

        // Disable for only half the ramp: must NOT cut mid-ramp or bypass early.
        let orig_half = to_bytes(&constant_stereo(1.0, 0.0, half));
        let mut mid = orig_half.clone();
        mono.apply(&mut mid, half, (2, RATE), false);
        assert!(mono.is_active(), "must remain active mid-ramp");
        assert!(
            mono.mix() > 0.4 && mono.mix() < 0.6,
            "unexpected mix={}",
            mono.mix()
        );
        let mid_out = from_bytes(&mid);
        let last_l = mid_out[(half - 1) * 2];
        let last_r = mid_out[(half - 1) * 2 + 1];
        assert!(last_l < 0.8 && last_l > 0.6, "last_l={last_l}");
        assert!(last_r > 0.2 && last_r < 0.4, "last_r={last_r}");

        // Finish the remaining half + extra frames: settles at 0.0 and bypasses tail.
        let rest_frames = half + 32;
        let orig_rest = to_bytes(&constant_stereo(1.0, 0.0, rest_frames));
        let mut rest = orig_rest.clone();
        mono.apply(&mut rest, rest_frames, (2, RATE), false);
        assert!(!mono.is_active());
        assert_eq!(mono.mix(), 0.0);

        // Frames strictly after settle are bit-identical to input.
        let tail_start = (half + 2) * 8;
        assert_eq!(&rest[tail_start..], &orig_rest[tail_start..]);
    }

    #[test]
    fn channel_count_switch_snaps_mix_without_touching_mono_samples() {
        let mut mono = MonoDownmix::default();

        // 2ch (on, mix=1.0) -> 1ch (toggle off) -> 2ch (off): must bypass with no stale mix.
        let mut stereo_on = to_bytes(&constant_stereo(0.8, -0.2, RAMP_FRAMES + 8));
        mono.apply(&mut stereo_on, RAMP_FRAMES + 8, (2, RATE), true);
        assert_eq!(mono.mix(), 1.0);

        let mono_orig = to_bytes(&[0.25_f32, -0.75, 0.5, f32::from_bits(0x8000_0000)]);
        let mut mono_buf = mono_orig.clone();
        mono.apply(&mut mono_buf, 4, (1, RATE), false);
        assert_eq!(mono_buf, mono_orig);
        assert_eq!(mono.mix(), 0.0);
        assert!(!mono.is_active());

        let stereo_orig = to_bytes(&constant_stereo(0.9, -0.3, 4));
        let mut stereo_off = stereo_orig.clone();
        mono.apply(&mut stereo_off, 4, (2, RATE), false);
        assert_eq!(stereo_off, stereo_orig);

        // 2ch (off, mix=0.0) -> 1ch (toggle on) -> 2ch (on): must start settled at 1.0.
        let mut mono_buf_on = mono_orig.clone();
        mono.apply(&mut mono_buf_on, 4, (1, RATE), true);
        assert_eq!(mono_buf_on, mono_orig);
        assert_eq!(mono.mix(), 1.0);
        assert!(mono.is_active());

        let mut stereo_resumed = stereo_orig.clone();
        mono.apply(&mut stereo_resumed, 4, (2, RATE), true);
        let out = from_bytes(&stereo_resumed);
        let expected = 0.5_f32 * (0.9 - 0.3);
        for pair in out.chunks_exact(2) {
            assert_eq!(pair[0].to_bits(), pair[1].to_bits());
            assert!((pair[0] - expected).abs() < 1e-6);
        }
    }
}
