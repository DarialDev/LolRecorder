//! Holds an average bitrate by choosing the quantiser of every frame.
//!
//! AMD's own rate control meets its target by leaving frames empty once it has
//! overspent, which looks like stutter. This one only ever trades sharpness.

use std::collections::VecDeque;

/// Raising the quantiser by this much halves the size of a frame (measured on
/// real matches; the exact value only affects how fast we converge).
const HALVING: f64 = 5.5;
const REFERENCE: f64 = 30.0;
/// Below the minimum there is nothing left to see, only bits to waste.
const RANGE: (f64, f64) = (18.0, 48.0);
/// Overspending is paid back over this long, and savings expire after it.
const HORIZON_SECONDS: f64 = 2.0;

pub struct RateControl {
    /// Target bits per frame.
    target: f64,
    fps: f64,
    /// Bits spent beyond the target; negative when there is some to spare.
    debt: f64,
    /// Smoothed size a frame would have at the reference quantiser.
    complexity: f64,
    qp: f64,
    /// Quantisers of the frames still inside the encoder.
    pending: VecDeque<f64>,
}

impl RateControl {
    pub fn new(bitrate: u32, fps: u32) -> Self {
        let target = bitrate as f64 / fps as f64;
        Self {
            target,
            fps: fps as f64,
            debt: 0.0,
            complexity: target,
            qp: REFERENCE,
            pending: VecDeque::new(),
        }
    }

    /// Quantiser for the next frame.
    pub fn next(&mut self) -> u32 {
        let repay = self.debt / (HORIZON_SECONDS * self.fps);
        let wanted = (self.target - repay).max(self.target * 0.2);
        let goal = REFERENCE + HALVING * (self.complexity / wanted).log2();
        // Rise quickly when a fight starts, recover sharpness gradually.
        self.qp = (self.qp + (goal - self.qp).clamp(-0.4, 1.0)).clamp(RANGE.0, RANGE.1);
        let qp = self.qp.round();
        self.pending.push_back(qp);
        qp as u32
    }

    /// Reports the size of the oldest frame still pending.
    pub fn encoded(&mut self, bytes: usize) {
        let bits = bytes as f64 * 8.0;
        let qp = self.pending.pop_front().unwrap_or(self.qp);
        let at_reference = bits * 2f64.powf((qp - REFERENCE) / HALVING);
        self.complexity += (at_reference - self.complexity) / self.fps;
        self.complexity = self.complexity.max(1.0);
        let most_saved = self.target * self.fps * HORIZON_SECONDS;
        self.debt = (self.debt + bits - self.target).max(-most_saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes `seconds` of footage whose frames take `size` bits at QP 30,
    /// with large key frames and a few frames of latency. Returns Mbps.
    fn run(rate: &mut RateControl, seconds: usize, size: f64) -> f64 {
        let (mut queue, mut total) = (VecDeque::new(), 0.0);
        for i in 0..seconds * 60 {
            let qp = rate.next() as f64;
            let key = if i % 120 == 0 { 8.0 } else { 1.0 };
            queue.push_back(size * key * 2f64.powf((REFERENCE - qp) / 6.0));
            if queue.len() > 4 {
                let bits: f64 = queue.pop_front().unwrap();
                total += bits;
                rate.encoded((bits / 8.0) as usize);
            }
        }
        while let Some(bits) = queue.pop_front() {
            total += bits;
            rate.encoded((bits / 8.0) as usize);
        }
        total / seconds as f64 / 1e6
    }

    #[test]
    fn holds_the_target_through_scene_changes() {
        let mut rate = RateControl::new(20_000_000, 60);
        for size in [3e5, 2e6, 1e5, 6e5] {
            let mbps = run(&mut rate, 20, size);
            assert!((16.0..23.0).contains(&mbps), "{size}: {mbps} Mbps");
        }
    }

    #[test]
    fn does_not_waste_bits_on_still_images() {
        let mut rate = RateControl::new(50_000_000, 60);
        run(&mut rate, 5, 2e4);
        assert!(run(&mut rate, 20, 2e4) < 10.0);
        // Nor does it hoard them to overspend for minutes afterwards.
        assert!(run(&mut rate, 20, 2e6) < 56.0);
    }
}
