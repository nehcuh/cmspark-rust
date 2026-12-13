//! Keep an extra 300 ms when two SCK tracks can arrive out of order. Slots
//! belong to the capture clock, so a pause never shifts later captions back.
use super::{Frame, RATE};
use std::collections::VecDeque;

const STEP: usize = RATE / 50;
const PRE_ROLL: usize = RATE / 5;
const PAUSE: usize = RATE * 7 / 10;
const WINDOW: usize = RATE * 8;

pub(super) fn audible(pcm: &[f32]) -> bool {
    // A conservative energy gate, not a claim of speech detection. No
    // timeouts or device reconnect attempts are driven by microphone volume.
    pcm.iter().map(|x| x * x).sum::<f32>() > (pcm.len() as f32) * 0.003_f32.powi(2)
}

type Emit<'a> = dyn FnMut(usize, &[f32]) -> Result<(), String> + 'a;

pub(super) struct Mixer {
    lag: usize,
    cursor: Option<usize>,
    slots: VecDeque<f32>,
    segment: Vec<f32>,
    speech: usize,
    last_voice: usize,
}

impl Mixer {
    pub fn new(dual: bool) -> Self {
        Self {
            lag: if dual { RATE * 3 / 10 } else { 0 },
            cursor: None,
            slots: VecDeque::new(),
            segment: Vec::new(),
            speech: 0,
            last_voice: 0,
        }
    }

    pub fn push(&mut self, frame: Frame, emit: &mut Emit<'_>) -> Result<bool, String> {
        let mut at = *self.cursor.get_or_insert(frame.at);
        let end = at + self.slots.len();
        let gap = frame.at.saturating_sub(end);
        if gap >= RATE {
            self.flush(emit)?;
            at = frame.at;
            self.cursor = Some(at);
        }
        let skip = at.saturating_sub(frame.at);
        let late = skip > 2;
        if skip >= frame.pcm.len() {
            return Ok(late);
        }
        let offset = frame.at.saturating_sub(at);
        let incoming = &frame.pcm[skip..];
        self.slots
            .resize(self.slots.len().max(offset + incoming.len()), 0.);
        for (i, x) in incoming.iter().enumerate() {
            let v = &mut self.slots[offset + i];
            *v = (*v + x).clamp(-1., 1.);
        }
        while self.slots.len() >= self.lag + STEP {
            self.step(STEP, emit)?;
        }
        Ok(late || gap > 2)
    }

    fn step(&mut self, n: usize, emit: &mut Emit<'_>) -> Result<(), String> {
        let before = self.segment.len();
        self.segment.extend(self.slots.drain(..n));
        *self.cursor.as_mut().unwrap() += n;
        if audible(&self.segment[before..]) {
            self.speech += n;
            self.last_voice = self.segment.len();
        }
        if self.speech == 0 && self.segment.len() > PRE_ROLL {
            self.segment.drain(..self.segment.len() - PRE_ROLL);
        } else if self.segment.len() >= WINDOW
            || (self.segment.len() >= RATE && self.segment.len() - self.last_voice >= PAUSE)
        {
            self.emit(emit)?;
        }
        Ok(())
    }

    fn emit(&mut self, emit: &mut Emit<'_>) -> Result<(), String> {
        // Ignore isolated clicks and never submit a wholly silent block.
        if self.speech >= RATE / 10 {
            emit(self.cursor.unwrap() - self.segment.len(), &self.segment)?;
        }
        self.segment.clear();
        self.speech = 0;
        self.last_voice = 0;
        Ok(())
    }

    pub fn flush(&mut self, emit: &mut Emit<'_>) -> Result<(), String> {
        while !self.slots.is_empty() {
            self.step(STEP.min(self.slots.len()), emit)?;
        }
        self.emit(emit)
    }
}
