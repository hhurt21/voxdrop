//! Japanese text to speech on the CPU, with chibi-tts and chibi-yomi (`vendor/chibi`).
//!
//! No files, network or sound output here: the caller brings the model bytes and plays the samples.

pub mod frontend;

use chibi_core::gguf;
use chibi_tts::model::{Model as Voice, Options};
use chibi_yomi::{layer1::layer1, model::Model as Reader, words::Words};
use frontend::{Symbols, Utterance};

/// Characters spoken in one go. The model refuses much longer ones, and the sound starts sooner.
const LONGEST_PIECE: usize = 80;

/// Model bytes at an address aligned for their weights.
pub struct ModelBytes {
    words: Vec<u64>,
    len: usize,
}

impl ModelBytes {
    #[must_use]
    pub fn new(bytes: &[u8]) -> Self {
        let words = bytes
            .chunks(8)
            .map(|c| {
                let mut w = [0u8; 8];
                w[..c.len()].copy_from_slice(c);
                u64::from_ne_bytes(w)
            })
            .collect();
        Self { words, len: bytes.len() }
    }

    fn get(&self) -> &[u8] {
        // SAFETY: `words` holds at least `len` initialised bytes, and any bytes are valid u8.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast(), self.len) }
    }
}

pub struct Speaker<'a> {
    voice: Voice<'a>,
    reader: Reader<'a>,
    words: Words,
    symbols: Symbols,
}

impl<'a> Speaker<'a> {
    /// # Errors
    /// When a file is not the model it should be.
    pub fn new(voice: &'a ModelBytes, reader: &'a ModelBytes, words_tsv: &str) -> Result<Self, String> {
        let voice = Voice::new(&gguf::read(voice.get())?)?;
        let reader = Reader::new(&gguf::read(reader.get())?)?;
        let mut words = Words::default();
        words.load(words_tsv)?;
        let symbols = Symbols::new(&voice.config.symbols);
        Ok(Self { voice, reader, words, symbols })
    }

    #[must_use]
    pub fn voices(&self) -> &[String] {
        &self.voice.config.voices
    }

    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn sample_rate(&self) -> u32 {
        self.voice.config.sample_rate as u32
    }

    /// What to speak for one sentence, which must be in NFKC. Empty when it cannot be read.
    #[must_use]
    pub fn utterances(&self, sentence: &str) -> Vec<Utterance> {
        let sentence = self.words.substitute(sentence.trim());
        let mut out = Vec::new();
        for piece in frontend::pieces(&sentence, LONGEST_PIECE) {
            self.read_piece(&piece, &mut out);
        }
        out
    }

    fn read_piece(&self, text: &str, out: &mut Vec<Utterance>) {
        let config = &self.voice.config;
        let read = self.reader.read(text).and_then(|r| layer1(text, &r.tokens, &r.long));
        let Some(utterance) = read.ok().and_then(|l| self.symbols.utterance(&l.symbols, &l.pitch, config.pitch_values))
        else {
            return;
        };
        let half = text.chars().count().div_ceil(2);
        if utterance.ids.len() + 12 > config.max_tokens && half < text.chars().count() {
            for piece in frontend::pieces(text, half) {
                self.read_piece(&piece, out);
            }
        } else {
            out.push(utterance);
        }
    }

    /// The samples of one utterance, none above 1.0.
    ///
    /// # Errors
    /// When the model refuses the utterance.
    pub fn speak(&self, utterance: &Utterance, voice: usize, speed: f32) -> Result<Vec<f32>, String> {
        let options = Options { voice, speed, pitch_shift: 0.0, pitch_range: 1.0, seed: 0 };
        let mut audio = self.voice.synthesize(&utterance.ids, &utterance.stress, &options, None, None)?.audio;
        let loudest = audio.iter().fold(0f32, |m, v| m.max(v.abs()));
        if loudest > 0.99 {
            audio.iter_mut().for_each(|v| *v *= 0.99 / loudest);
        }
        Ok(audio)
    }
}
