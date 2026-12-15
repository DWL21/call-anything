use std::collections::VecDeque;
use webrtc_vad::{SampleRate, Vad, VadMode};

// The C detector owns an independent Fvad instance. It has no thread affinity,
// is never shared, and all calls require exclusive access to this wrapper.
struct Detector(Vad);
unsafe impl Send for Detector {}

pub struct Gate {
    detector: Detector,
    recent: VecDeque<u8>,
    audio: Vec<u8>,
    run: usize,
    quiet: usize,
    tail: usize,
    extension: usize,
}

pub enum Action {
    Hold,
    Start,
    End(Vec<u8>),
}

impl Gate {
    pub fn new(ms: u32) -> Self {
        Self {
            detector: Detector(Vad::new_with_rate_and_mode(
                SampleRate::Rate16kHz,
                VadMode::Aggressive,
            )),
            recent: VecDeque::new(),
            audio: Vec::new(),
            run: 0,
            quiet: 0,
            tail: ms.div_ceil(20) as usize,
            extension: 0,
        }
    }
    // Repeated restarts in a single sentence suggest a slower speaking rhythm.
    pub fn resumed(&mut self, continuation: bool) {
        self.extension = if continuation {
            (self.extension + 7).min(14)
        } else {
            0
        };
    }
    pub fn push(&mut self, pcm: &[u8]) -> Action {
        let mut samples = [0i16; 320];
        for (dst, s) in samples.iter_mut().zip(pcm.chunks_exact(2)) {
            *dst = i16::from_le_bytes([s[0], s[1]]);
        }
        let speech = self.detector.0.is_voice_segment(&samples).unwrap_or(false)
            && samples.iter().any(|s| s.unsigned_abs() > 160);
        self.segment(pcm, speech)
    }
    fn segment(&mut self, pcm: &[u8], speech: bool) -> Action {
        if self.audio.is_empty() {
            self.recent.extend(pcm);
            if self.recent.len() > 16 * 640 {
                self.recent.drain(..640);
            }
            self.run = if speech { self.run + 1 } else { 0 };
            if self.run < 4 {
                return Action::Hold;
            }
            self.audio.extend(self.recent.drain(..));
            self.run = 0;
            self.quiet = 0;
            return Action::Start;
        }
        self.audio.extend_from_slice(pcm);
        self.quiet = if speech { 0 } else { self.quiet + 1 };
        if self.quiet >= self.tail + self.extension || self.audio.len() >= 32000 * 30 {
            let mut audio = std::mem::take(&mut self.audio);
            audio.truncate(
                audio
                    .len()
                    .saturating_sub(self.quiet.saturating_sub(3) * 640),
            );
            return Action::End(audio);
        }
        Action::Hold
    }
}

#[test]
fn pre_roll_and_pause() {
    let mut g = Gate::new(350);
    for _ in 0..500 {
        assert!(matches!(g.push(&[0; 640]), Action::Hold))
    }
    for _ in 0..3 {
        assert!(matches!(g.segment(&[1; 640], true), Action::Hold))
    }
    assert!(matches!(g.segment(&[1; 640], true), Action::Start));
    for _ in 0..17 {
        assert!(matches!(g.segment(&[0; 640], false), Action::Hold))
    }
    let Action::End(audio) = g.segment(&[0; 640], false) else {
        panic!()
    };
    assert_eq!(audio.len(), 19 * 640);
}

#[test]
fn resumed_speech_tolerates_a_longer_pause() {
    let mut g = Gate::new(280);
    g.resumed(true);
    for _ in 0..4 {
        g.segment(&[1; 640], true);
    }
    for _ in 0..20 {
        assert!(matches!(g.segment(&[0; 640], false), Action::Hold));
    }
    assert!(matches!(g.segment(&[0; 640], false), Action::End(_)));
    g.resumed(false);
    assert_eq!(g.extension, 0);
}
