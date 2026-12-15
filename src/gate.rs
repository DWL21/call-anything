// Suppress only near-silence. Gemini still decides where a turn ends.
use std::collections::VecDeque;

const PRE_ROLL: usize = 12; // 240 ms before the first loud frame
pub struct Gate {
    recent: VecDeque<u8>,
    remaining: usize,
    tail: usize,
}

pub enum Action {
    Hold,
    Send(Vec<u8>),
    End,
}

impl Gate {
    pub fn new(silence_ms: u32) -> Self {
        Self {
            recent: VecDeque::with_capacity(PRE_ROLL * 640),
            remaining: 0,
            tail: silence_ms.div_ceil(20) as usize + 12,
        }
    }

    pub fn push(&mut self, pcm: &[u8]) -> Action {
        let audible = pcm
            .chunks_exact(2)
            .map(|s| {
                let x = i64::from(i16::from_le_bytes([s[0], s[1]]));
                x * x
            })
            .sum::<i64>()
            > 320 * 32 * 32;
        if audible {
            self.remaining = self.tail;
        } else if self.remaining > 0 {
            self.remaining -= 1;
            if self.remaining == 0 {
                return Action::End;
            }
        } else {
            if self.recent.len() >= PRE_ROLL * 640 {
                self.recent.drain(..640);
            }
            self.recent.extend(pcm);
            return Action::Hold;
        }
        let mut data = Vec::with_capacity(self.recent.len() + pcm.len());
        data.extend(self.recent.drain(..));
        data.extend_from_slice(pcm);
        Action::Send(data)
    }
}

#[test]
fn bounded_silence_and_resume() {
    let mut gate = Gate::new(350);
    for _ in 0..500 {
        assert!(matches!(gate.push(&[0; 640]), Action::Hold));
    }
    let Action::Send(data) = gate.push(&[2; 640]) else {
        panic!()
    };
    assert_eq!(data.len(), 13 * 640);
    for _ in 0..29 {
        assert!(matches!(gate.push(&[0; 640]), Action::Send(_)));
    }
    assert!(matches!(gate.push(&[0; 640]), Action::End));
    assert!(matches!(gate.push(&[0; 640]), Action::Hold));
    assert!(matches!(gate.push(&[2; 640]), Action::Send(_)));
}
