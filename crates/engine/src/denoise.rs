//! Takes the background noise out of speech, with the RNNoise network.

use std::collections::VecDeque;

use nnnoiseless::DenoiseState;

const FRAME: usize = DenoiseState::FRAME_SIZE;

/// Works on 48 kHz stereo and gives back as much as it takes, 10 ms later.
pub struct Denoiser {
    state: Box<DenoiseState<'static>>,
    /// One channel: microphones rarely have more.
    input: Vec<f32>,
    output: VecDeque<i16>,
}

impl Denoiser {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            input: Vec::with_capacity(2 * FRAME),
            output: VecDeque::from(vec![0; FRAME]),
        }
    }

    pub fn apply(&mut self, samples: &[i16]) -> Vec<i16> {
        let frames = samples.as_chunks::<2>().0;
        self.input
            .extend(frames.iter().map(|f| (f[0] as f32 + f[1] as f32) / 2.0));
        let mut clean = [0.0; FRAME];
        let whole = self.input.len() / FRAME * FRAME;
        for frame in self.input[..whole].chunks(FRAME) {
            self.state.process_frame(&mut clean, frame);
            self.output.extend(clean.iter().map(|s| *s as i16));
        }
        self.input.drain(..whole);
        let ready = self.output.drain(..frames.len());
        ready.flat_map(|s| [s, s]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiets_noise_and_keeps_the_length() {
        let mut denoiser = Denoiser::new();
        let mut random = 1u32;
        let mut noise = |n: usize| -> Vec<i16> {
            let mut next = || {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (random >> 21) as i16 - 1024
            };
            (0..n).flat_map(|_| [next(); 2]).collect()
        };
        let power = |s: &[i16]| s.iter().map(|v| (*v as f64).powi(2)).sum::<f64>();
        for n in [1, 479, 480, 481, 1000] {
            assert_eq!(denoiser.apply(&noise(n)).len(), 2 * n);
        }
        // It takes a few seconds to get used to a noise.
        denoiser.apply(&noise(240_000));
        let input = noise(48_000);
        assert!(power(&denoiser.apply(&input)) < power(&input) / 20.0);
    }
}
