use std::f32::consts::TAU;

use crate::model::Category;

const MAX_VOICES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceKind {
    Kick,
    Snare,
    ClosedHat,
    OpenHat,
    Clap,
    Perc,
    Bass,
    Chords,
    Lead,
}

#[derive(Debug, Clone, Copy)]
struct Voice {
    active: bool,
    releasing: bool,
    kind: VoiceKind,
    category: Category,
    pitch: u8,
    age: u64,
    amp: f32,
    env: f32,
    release_coeff: f32,
    phase: f32,
    phase2: f32,
    base_freq: f32,
    lp_state: f32,
    hp_prev_in: f32,
    hp_prev_out: f32,
    sample_idx: u32,
    pan_l: f32,
    pan_r: f32,
}

impl Voice {
    const fn inactive() -> Self {
        Self {
            active: false,
            releasing: false,
            kind: VoiceKind::Kick,
            category: Category::Drums,
            pitch: 0,
            age: 0,
            amp: 0.0,
            env: 0.0,
            release_coeff: 0.999,
            phase: 0.0,
            phase2: 0.0,
            base_freq: 440.0,
            lp_state: 0.0,
            hp_prev_in: 0.0,
            hp_prev_out: 0.0,
            sample_idx: 0,
            pan_l: 1.0,
            pan_r: 1.0,
        }
    }
}

/// Pure-Rust, zero-allocation built-in synthesizer used out of the box when no SF2 is loaded.
#[derive(Debug, Clone)]
pub struct FallbackSynth {
    sample_rate: f32,
    voices: [Voice; MAX_VOICES],
    rng_state: u32,
    age_counter: u64,
}

impl FallbackSynth {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8_000) as f32,
            voices: [Voice::inactive(); MAX_VOICES],
            rng_state: 0x9E37_79B9,
            age_counter: 0,
        }
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        // Map u32 to [-1.0, 1.0]
        ((x as f32) / (u32::MAX as f32)) * 2.0 - 1.0
    }

    fn allocate_voice_index(&mut self) -> usize {
        if let Some((idx, _)) = self.voices.iter().enumerate().find(|(_, v)| !v.active) {
            return idx;
        }
        // Steal the oldest active voice.
        let mut oldest_idx = 0;
        let mut oldest_age = u64::MAX;
        for (idx, v) in self.voices.iter().enumerate() {
            if v.age < oldest_age {
                oldest_age = v.age;
                oldest_idx = idx;
            }
        }
        oldest_idx
    }

    pub fn note_on(&mut self, category: Category, pitch: u8, velocity: u8, gain: f32) {
        if velocity == 0 || !gain.is_finite() || gain <= 0.0 {
            return;
        }
        let vel_norm = (f32::from(velocity.min(127)) / 127.0).powf(1.25);
        let amp = (vel_norm * gain.clamp(0.0, 1.5)).min(1.5);

        let kind = match category {
            Category::Drums => match pitch {
                35 | 36 => VoiceKind::Kick,
                38 | 40 => VoiceKind::Snare,
                42 | 44 => {
                    // Closed hi-hat chokes any active open hi-hat.
                    for v in &mut self.voices {
                        if v.active && v.kind == VoiceKind::OpenHat {
                            v.releasing = true;
                            v.release_coeff = exp_decay_coeff(0.008, self.sample_rate);
                        }
                    }
                    VoiceKind::ClosedHat
                }
                46 => VoiceKind::OpenHat,
                39 => VoiceKind::Clap,
                _ => VoiceKind::Perc,
            },
            Category::Bass => VoiceKind::Bass,
            Category::Chords => VoiceKind::Chords,
            Category::Lead => VoiceKind::Lead,
        };

        let idx = self.allocate_voice_index();
        self.age_counter = self.age_counter.wrapping_add(1);
        let base_freq = midi_to_hz(pitch);

        let (pan_l, pan_r) = match kind {
            VoiceKind::Chords => {
                let spread = (((i32::from(pitch) % 7) - 3) as f32) * 0.12;
                (
                    (1.0 - spread).clamp(0.5, 1.0),
                    (1.0 + spread).clamp(0.5, 1.0),
                )
            }
            VoiceKind::ClosedHat | VoiceKind::OpenHat => (0.92, 1.0),
            VoiceKind::Lead => (1.0, 0.9),
            _ => (1.0, 1.0),
        };

        let release_coeff = match kind {
            VoiceKind::Bass => exp_decay_coeff(0.045, self.sample_rate),
            VoiceKind::Chords => exp_decay_coeff(0.24, self.sample_rate),
            VoiceKind::Lead => exp_decay_coeff(0.08, self.sample_rate),
            _ => exp_decay_coeff(0.02, self.sample_rate),
        };

        let mut v = Voice::inactive();
        v.active = true;
        v.releasing = false;
        v.kind = kind;
        v.category = category;
        v.pitch = pitch;
        v.age = self.age_counter;
        v.amp = amp;
        v.env = 1.0;
        v.release_coeff = release_coeff;
        v.base_freq = base_freq;
        v.pan_l = pan_l;
        v.pan_r = pan_r;
        self.voices[idx] = v;
    }

    pub fn note_off(&mut self, category: Category, pitch: u8) {
        if category == Category::Drums {
            return;
        }
        for v in &mut self.voices {
            if v.active && v.category == category && v.pitch == pitch {
                v.releasing = true;
            }
        }
    }

    pub fn all_notes_off(&mut self, immediate: bool) {
        if immediate {
            for v in &mut self.voices {
                v.active = false;
                v.env = 0.0;
            }
        } else {
            for v in &mut self.voices {
                if v.active {
                    v.releasing = true;
                    v.release_coeff = exp_decay_coeff(0.015, self.sample_rate);
                }
            }
        }
    }

    /// Renders stereo audio into `left` and `right`, applying gentle soft limiting.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let len = left.len().min(right.len());
        let sr = self.sample_rate;

        for i in 0..len {
            let mut sum_l = 0.0_f32;
            let mut sum_r = 0.0_f32;
            let noise = self.next_noise();

            for v in &mut self.voices {
                if !v.active {
                    continue;
                }
                let t = v.sample_idx as f32 / sr;
                v.sample_idx = v.sample_idx.wrapping_add(1);

                let (sl, sr_sample) = match v.kind {
                    VoiceKind::Kick => {
                        let pitch_env = (-t / 0.032).exp();
                        let freq = 46.0 + (155.0 - 46.0) * pitch_env;
                        v.phase = (v.phase + freq / sr) % 1.0;
                        let body = (v.phase * TAU).sin();
                        let click = (-t / 0.004).exp() * 0.25;
                        let env = (-t / 0.21).exp();
                        if env < 0.0005 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = ((body + click) * env * v.amp * 1.15).tanh() * 0.72;
                            (s, s)
                        }
                    }
                    VoiceKind::Snare => {
                        let hp = high_pass_step(noise, &mut v.hp_prev_in, &mut v.hp_prev_out, 0.82);
                        let noise_env = (-t / 0.115).exp();
                        let body_env = (-t / 0.075).exp();
                        let body_freq = 110.0 + (180.0 - 110.0) * (-t / 0.025).exp();
                        v.phase = (v.phase + body_freq / sr) % 1.0;
                        let tri = triangle(v.phase);
                        if noise_env < 0.0005 && body_env < 0.0005 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = (hp * noise_env * 0.42 + tri * body_env * 0.36) * v.amp;
                            (s, s)
                        }
                    }
                    VoiceKind::ClosedHat => {
                        let metal = metallic_hat(noise, v, sr);
                        let env = if v.releasing {
                            v.env *= v.release_coeff;
                            v.env
                        } else {
                            let natural = (-t / 0.045).exp();
                            v.env = natural;
                            natural
                        };
                        if env < 0.001 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = metal * env * v.amp * 0.28;
                            (s * v.pan_l, s * v.pan_r)
                        }
                    }
                    VoiceKind::OpenHat => {
                        let metal = metallic_hat(noise, v, sr);
                        let env = if v.releasing {
                            v.env *= v.release_coeff;
                            v.env
                        } else {
                            let natural = (-t / 0.26).exp();
                            v.env = natural;
                            natural
                        };
                        if env < 0.001 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = metal * env * v.amp * 0.24;
                            (s * v.pan_l, s * v.pan_r)
                        }
                    }
                    VoiceKind::Clap => {
                        let hp = high_pass_step(noise, &mut v.hp_prev_in, &mut v.hp_prev_out, 0.80);
                        let tap_env = if t < 0.010 {
                            (-t / 0.004).exp()
                        } else if t < 0.021 {
                            (-(t - 0.010) / 0.005).exp() * 0.9
                        } else if t < 0.032 {
                            (-(t - 0.021) / 0.005).exp() * 0.85
                        } else {
                            (-(t - 0.032) / 0.14).exp() * 0.72
                        };
                        if t > 0.04 && tap_env < 0.0005 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = hp * tap_env * v.amp * 0.36;
                            (s, s)
                        }
                    }
                    VoiceKind::Perc => {
                        let freq = v.base_freq.clamp(90.0, 900.0) * (1.0 + 0.5 * (-t / 0.02).exp());
                        v.phase = (v.phase + freq / sr) % 1.0;
                        let hp = high_pass_step(noise, &mut v.hp_prev_in, &mut v.hp_prev_out, 0.85);
                        let env = (-t / 0.12).exp();
                        if env < 0.0005 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = ((v.phase * TAU).sin() * 0.45 + hp * 0.18) * env * v.amp;
                            (s, s)
                        }
                    }
                    VoiceKind::Bass => {
                        let freq = v.base_freq;
                        v.phase = (v.phase + freq / sr) % 1.0;
                        v.phase2 = (v.phase2 + (freq * 1.003) / sr) % 1.0;
                        let sub = (v.phase * TAU).sin();
                        let saw = v.phase2 * 2.0 - 1.0;
                        let raw = sub * 0.65 + saw * 0.45;
                        let cutoff_env = (-t / 0.14).exp();
                        let lp_alpha = (0.04 + 0.24 * cutoff_env).clamp(0.02, 0.5);
                        v.lp_state += lp_alpha * (raw - v.lp_state);
                        let attack = (t / 0.004).min(1.0);
                        let env = if v.releasing {
                            v.env *= v.release_coeff;
                            v.env
                        } else {
                            let sustain = 0.58 + 0.42 * (-t / 0.18).exp();
                            v.env = attack * sustain;
                            v.env
                        };
                        if v.releasing && env < 0.0005 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = v.lp_state * env * v.amp * 0.48;
                            (s, s)
                        }
                    }
                    VoiceKind::Chords => {
                        let f1 = v.base_freq * 0.996;
                        let f2 = v.base_freq * 1.004;
                        v.phase = (v.phase + f1 / sr) % 1.0;
                        v.phase2 = (v.phase2 + f2 / sr) % 1.0;
                        let osc1 = triangle(v.phase) * 0.6 + (v.phase * TAU).sin() * 0.4;
                        let osc2 = triangle(v.phase2) * 0.6 + (v.phase2 * TAU).sin() * 0.4;
                        let raw = (osc1 + osc2) * 0.5;
                        v.lp_state += 0.14 * (raw - v.lp_state);
                        let attack = (t / 0.025).min(1.0);
                        let env = if v.releasing {
                            v.env *= v.release_coeff;
                            v.env
                        } else {
                            let body = 0.72 + 0.28 * (-t / 0.5).exp();
                            v.env = attack * body;
                            v.env
                        };
                        if v.releasing && env < 0.0005 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = v.lp_state * env * v.amp * 0.24;
                            (s * v.pan_l, s * v.pan_r)
                        }
                    }
                    VoiceKind::Lead => {
                        let freq = v.base_freq;
                        v.phase = (v.phase + freq / sr) % 1.0;
                        let saw = v.phase * 2.0 - 1.0;
                        let sq = if v.phase < 0.5 { 1.0 } else { -1.0 };
                        let raw = saw * 0.6 + sq * 0.4;
                        let lp_alpha = (0.08 + 0.30 * (-t / 0.12).exp()).clamp(0.04, 0.55);
                        v.lp_state += lp_alpha * (raw - v.lp_state);
                        let attack = (t / 0.005).min(1.0);
                        let env = if v.releasing {
                            v.env *= v.release_coeff;
                            v.env
                        } else {
                            let decay = 0.35 + 0.65 * (-t / 0.16).exp();
                            v.env = attack * decay;
                            v.env
                        };
                        if v.releasing && env < 0.0005 {
                            v.active = false;
                            (0.0, 0.0)
                        } else {
                            let s = v.lp_state * env * v.amp * 0.26;
                            (s * v.pan_l, s * v.pan_r)
                        }
                    }
                };

                sum_l += sl;
                sum_r += sr_sample;
            }

            left[i] = (sum_l * 0.85).tanh();
            right[i] = (sum_r * 0.85).tanh();
        }
    }

    #[cfg(test)]
    pub(crate) fn voices_for_test(&self) -> Vec<(u8, bool, bool)> {
        self.voices
            .iter()
            .filter(|v| v.active)
            .map(|v| (v.pitch, v.active, v.releasing))
            .collect()
    }
}

#[inline]
fn midi_to_hz(pitch: u8) -> f32 {
    440.0 * 2.0_f32.powf((f32::from(pitch) - 69.0) / 12.0)
}

#[inline]
fn triangle(phase: f32) -> f32 {
    4.0 * (phase - (phase + 0.5).floor()).abs() - 1.0
}

#[inline]
fn exp_decay_coeff(time_constant_secs: f32, sample_rate: f32) -> f32 {
    (-1.0 / (time_constant_secs.max(0.001) * sample_rate)).exp()
}

#[inline]
fn high_pass_step(input: f32, prev_in: &mut f32, prev_out: &mut f32, alpha: f32) -> f32 {
    let out = alpha * (*prev_out + input - *prev_in);
    *prev_in = input;
    *prev_out = out;
    out
}

#[inline]
fn metallic_hat(noise: f32, v: &mut Voice, sr: f32) -> f32 {
    v.phase = (v.phase + 4_120.0 / sr) % 1.0;
    v.phase2 = (v.phase2 + 6_350.0 / sr) % 1.0;
    let ring = if v.phase < 0.5 { 0.5 } else { -0.5 } + if v.phase2 < 0.5 { 0.5 } else { -0.5 };
    let mixed = noise * 0.72 + ring * 0.28;
    high_pass_step(mixed, &mut v.hp_prev_in, &mut v.hp_prev_out, 0.90)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_synth_ignores_nan_gain_and_closed_hat_tracks_env() {
        let mut synth = FallbackSynth::new(44_100);
        synth.note_on(Category::Lead, 60, 100, f32::NAN);
        synth.note_on(Category::Bass, 36, 100, f32::INFINITY);
        assert!(synth.voices.iter().all(|v| !v.active));

        let mut left = vec![0.0_f32; 2205]; // ~50 ms
        let mut right = vec![0.0_f32; 2205];
        synth.note_on(Category::Drums, 42, 110, 0.9);
        synth.render(&mut left, &mut right);

        let hat = synth
            .voices
            .iter()
            .find(|v| v.active && v.kind == VoiceKind::ClosedHat)
            .expect("closed hat voice should still be active");
        assert!(
            hat.env > 0.0 && hat.env < 0.6,
            "expected tracked closed hat env to decay naturally below 0.6, got {}",
            hat.env
        );

        let prev_env = hat.env;
        synth.all_notes_off(false);
        let mut tail_l = vec![0.0_f32; 64];
        let mut tail_r = vec![0.0_f32; 64];
        synth.render(&mut tail_l, &mut tail_r);
        let hat_after = synth
            .voices
            .iter()
            .find(|v| v.kind == VoiceKind::ClosedHat)
            .expect("closed hat slot");
        assert!(
            hat_after.env <= prev_env,
            "expected env not to jump up on all_notes_off(false): before={prev_env}, after={}",
            hat_after.env
        );
    }
}
