// Ported to Rust from the AMR-NB and AMR-WB decoders of OpenCORE (opencore-amr 0.1.6): what they do when nobody talks.
// Copyright (C) 1998-2009 PacketVideo; portions (C) 3GPP Organizational Partners. It has changes: it is written again in
// another language. Under the Apache License 2.0, which is in LICENSES/OpenCORE.txt

//! When nobody talks, only a frame now and then says what the noise is like (DTX)

use super::Received;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum State {
    Speech,
    Noise,
    /// It has been too long without news, so the noise goes down
    Fading,
}

pub(super) struct Pauses {
    pub state: State,
    /// Frames since the last one that said what the noise is like
    pub since: i16,
    /// The frame is about the noise
    pub has_news: bool,
    /// It also says what the noise is like
    pub has_data: bool,
    /// The last frames of voice were already of the noise
    pub hangover_added: bool,
    /// There has been a frame about the noise
    pub updated: bool,
    hangover: i16,
    since_speech: i16,
}

impl Pauses {
    pub fn new() -> Self {
        Self {
            state: State::Noise,
            since: 0,
            has_news: false,
            has_data: false,
            hangover_added: false,
            updated: false,
            hangover: 7,
            since_speech: 32767,
        }
    }

    /// What to do with a frame. The wideband decoder is a little different
    pub fn next(&mut self, received: Received, wide: bool) -> State {
        use Received::*;
        let about_noise = matches!(received, NoiseFirst | NoiseUpdate | NoiseBad);
        let nothing = matches!(received, Nothing | Lost | SpeechBad);
        let mut state = State::Speech;
        if about_noise || self.state != State::Speech && nothing {
            state = State::Noise;
            if self.state == State::Fading && matches!(received, NoiseBad | NoiseFirst | Nothing | Lost) {
                state = State::Fading;
            }
            self.since = self.since.saturating_add(1);
            if (wide || received != NoiseUpdate) && self.since > 50 {
                state = State::Fading;
            }
        } else {
            self.since = 0;
        }
        // Whether the encoder has added some frames of voice at the end, which are of the noise
        if !self.updated && received == NoiseUpdate {
            self.since_speech = 0;
        }
        self.since_speech = self.since_speech.saturating_add(1);
        self.hangover_added = false;
        if about_noise || received == Nothing && (wide || state != State::Speech) {
            if self.since_speech > 30 {
                self.hangover_added = true;
                self.since_speech = 0;
                self.hangover = 0;
            } else if self.hangover == 0 {
                self.since_speech = 0;
            } else {
                self.hangover -= 1;
            }
        } else {
            self.hangover = 7;
        }
        if state != State::Speech {
            self.has_news = about_noise;
            self.has_data = received == NoiseUpdate;
            self.hangover_added &= received != NoiseBad;
        }
        state
    }

    /// After a frame of noise
    pub fn end(&mut self) {
        if self.has_news && (self.has_data || self.hangover_added) {
            self.since = 0;
            self.updated = true;
        }
    }
}
