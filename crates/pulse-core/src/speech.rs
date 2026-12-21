//! Voice with Wren: what to read aloud of a written answer, and when the owner is speaking.
//! Pure logic; recording and playback are in `WrenVoice.kt`, the hub's side in its `voice.rs`.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::collections::VecDeque;

// ---- read aloud ----

/// A written answer as something worth hearing: no Markdown, code, tables, web addresses or emoji.
pub fn spoken(md: &str) -> String {
    let mut out = String::new();
    // Depth inside something that is only worth reading on the screen.
    let mut skip = 0u32;
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for ev in Parser::new_ext(md, opts) {
        match ev {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_) | CodeBlockKind::Indented)) => {
                stop(&mut out);
                out.push_str("The code is in the chat. ");
                skip += 1;
            }
            Event::Start(Tag::Table(_)) => {
                stop(&mut out);
                out.push_str("The table is in the chat. ");
                skip += 1;
            }
            Event::Start(Tag::Image { .. } | Tag::HtmlBlock) => skip += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Table | TagEnd::Image | TagEnd::HtmlBlock) => {
                skip = skip.saturating_sub(1)
            }
            _ if skip > 0 => {}
            Event::Text(t) => out.extend(t.chars().filter(|c| !emoji(*c))),
            Event::Code(c) if c.chars().count() <= 40 => out.push_str(&c),
            Event::Code(_) => out.push_str("the code in the chat"),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            Event::Start(Tag::Item) | Event::Rule => stop(&mut out),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item) => stop(&mut out),
            _ => {}
        }
    }
    let words = out.split_whitespace().map(|w| {
        let bare = w.trim_start_matches(['(', '<', '"', '\'']);
        if bare.starts_with("www.") || bare.contains("://") {
            let end = w.trim_end_matches(['.', ',', '!', '?', ';', ':']);
            return format!("the link in the chat{}", &w[end.len()..]);
        }
        w.to_string()
    });
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Ends a heading, list item or paragraph, so the voice pauses there.
fn stop(out: &mut String) {
    out.truncate(out.trim_end().len());
    if out.ends_with(|c: char| c.is_alphanumeric() || ")\"'%".contains(c)) {
        out.push('.');
    }
    if !out.is_empty() {
        out.push(' ');
    }
}

fn emoji(c: char) -> bool {
    matches!(c, '\u{2600}'..='\u{27BF}' | '\u{1F000}'..='\u{1FAFF}' | '\u{FE0F}' | '\u{200D}')
}

/// Cuts speakable text between sentences: the first piece short (at most `first` characters), so
/// it is heard soon, the others up to `rest`. A longer sentence is cut at a comma or a space.
pub fn pieces(text: &str, first: usize, rest: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut left = text.trim();
    while !left.is_empty() {
        let max = if out.is_empty() { first } else { rest }.max(1);
        // End of the last sentence, clause and word that fit.
        let (mut sentence, mut clause, mut word) = (0, 0, 0);
        let mut fits = left.len();
        let mut prev = ' ';
        for (n, (i, c)) in left.char_indices().enumerate() {
            if n == max {
                fits = i;
            }
            if c.is_whitespace() {
                word = i;
                match prev {
                    '.' | '!' | '?' | '…' if !abbreviation(&left[..i]) => sentence = i,
                    ',' | ';' | ':' => clause = i,
                    _ => {}
                }
            }
            if n == max {
                break;
            }
            prev = c;
        }
        let cut = match fits == left.len() {
            true => fits,
            false => [sentence, clause, word, fits]
                .into_iter()
                .find(|c| *c > 0)
                .unwrap_or(fits),
        };
        let (head, tail) = left.split_at(cut);
        out.push(head.trim().to_string());
        left = tail.trim_start();
    }
    out
}

fn abbreviation(s: &str) -> bool {
    let w = s.rsplit([' ', '(']).next().unwrap_or("");
    matches!(
        w.to_lowercase().as_str(),
        "e.g." | "i.e." | "vs." | "dr." | "mr." | "mrs." | "ms." | "st." | "no." | "approx."
    )
}

// ---- listening ----

/// Samples a second, mono, 16 bits: what the phone records.
pub const RATE: usize = 16_000;
/// 20 ms.
const FRAME: usize = RATE / 50;

const fn frames(ms: usize) -> usize {
    ms / 20
}

// Margins, buckets and limits follow Vela's calls, where they have proven themselves.
/// Speech starts this far above the noise floor, and stays on down to `STAY_DB`.
const START_DB: f32 = 12.0;
const STAY_DB: f32 = 8.0;
/// Never speech below this, however quiet the room.
const MIN_DB: f32 = -62.0;
/// Longer than any click or key press.
const ONSET: usize = frames(60);
/// The floor is the quietest of these buckets, so a new fan is learnt within 3 s and pauses
/// between words keep it low while someone talks.
const BUCKET: usize = frames(140);
const BUCKETS: usize = 21;
/// A pause this long ends the turn.
const END_QUIET: usize = frames(2_000);
const MAX_TURN: usize = frames(30_000);
/// Less voice than this in a turn was a noise.
const MIN_VOICE: usize = frames(240);
/// A hum is steady (peaks 0.5 dB over its average); speech is not, even over a loud fan (1.8 dB).
const MIN_PEAK_DB: f32 = 1.2;
/// Kept from before the detected start, so no first word is lost.
const PRE_ROLL: usize = RATE;
/// Nobody spoke: hands-free ends.
const IDLE: usize = frames(180_000);
/// The voice service hears 180 s at most.
const MAX_DICTATION: usize = frames(170_000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Something was said and is over: take it with [`Ear::take`].
    Turn,
    /// Nobody has spoken for minutes.
    Idle,
}

/// Listens to a recording as it arrives. Hands-free it finds the turns itself; for dictation it
/// keeps everything until the owner is done.
pub struct Ear {
    hands_free: bool,
    audio: Vec<i16>,
    /// Samples at the end of `audio` that don't fill a frame yet.
    part: usize,
    filter: HighPass,
    level: f32,
    bucket: (usize, f32),
    buckets: VecDeque<f32>,
    loud: usize,
    speaking: bool,
    quiet: usize,
    turn: usize,
    voiced: usize,
    sum: f32,
    peak: f32,
    idle: usize,
}

impl Ear {
    pub fn new(hands_free: bool) -> Self {
        Ear {
            hands_free,
            audio: Vec::new(),
            part: 0,
            filter: HighPass::default(),
            level: 0.0,
            bucket: (0, 0.0),
            buckets: VecDeque::new(),
            loud: 0,
            speaking: false,
            quiet: 0,
            turn: 0,
            voiced: 0,
            sum: 0.0,
            peak: MIN_DB,
            idle: 0,
        }
    }

    /// Loudness for the meter, 0 to 1.
    pub fn level(&self) -> f32 {
        self.level
    }

    /// The recording so far (hands-free: the turn). Keeps the noise floor and the idle time.
    pub fn take(&mut self) -> Vec<i16> {
        self.part = 0;
        self.rest();
        std::mem::take(&mut self.audio)
    }

    /// The owner was heard: the idle time starts again.
    pub fn heard(&mut self) {
        self.idle = 0;
    }

    /// Adds sound; `Some` when the recording should end.
    pub fn push(&mut self, pcm: &[i16]) -> Option<Stop> {
        for s in pcm {
            self.audio.push(*s);
            self.part += 1;
            if self.part == FRAME {
                self.part = 0;
                if let Some(stop) = self.frame() {
                    return Some(stop);
                }
            }
        }
        None
    }

    fn frame(&mut self) -> Option<Stop> {
        let frame = &self.audio[self.audio.len() - FRAME..];
        let power: f32 = frame
            .iter()
            .map(|s| self.filter.next(f32::from(*s) / 32768.0).powi(2))
            .sum::<f32>()
            / FRAME as f32;
        let db = 10.0 * power.max(1e-10).log10();
        self.level = ((db + 60.0) / 45.0).clamp(0.0, 1.0);
        self.turn += 1;
        if !self.hands_free {
            return (self.turn >= MAX_DICTATION).then_some(Stop::Turn);
        }

        self.bucket = match self.bucket {
            (0, _) => (1, db),
            (n, min) => (n + 1, min.min(db)),
        };
        let floor = self.buckets.iter().copied().fold(self.bucket.1, f32::min);
        if self.bucket.0 == BUCKET {
            self.buckets.push_back(self.bucket.1);
            if self.buckets.len() > BUCKETS {
                self.buckets.pop_front();
            }
            self.bucket.0 = 0;
        }

        let margin = if self.speaking { STAY_DB } else { START_DB };
        if db > MIN_DB && db > floor + margin {
            self.loud += 1;
            self.quiet = 0;
            self.voiced += 1;
            self.sum += db;
            self.peak = self.peak.max(db);
        } else {
            self.loud = 0;
            self.quiet += 1;
        }
        self.idle += 1;
        if !self.speaking {
            if self.loud >= ONSET {
                self.speaking = true;
            } else {
                if self.loud == 0 {
                    self.rest();
                }
                let old = self.audio.len().saturating_sub(PRE_ROLL);
                self.audio.drain(..old);
                return (self.idle >= IDLE).then_some(Stop::Idle);
            }
        }
        if self.quiet < END_QUIET && self.turn < MAX_TURN {
            return None;
        }
        let speech =
            self.voiced >= MIN_VOICE && self.peak - self.sum / self.voiced as f32 >= MIN_PEAK_DB;
        self.rest();
        speech.then_some(Stop::Turn)
    }

    fn rest(&mut self) {
        (self.loud, self.quiet, self.turn, self.voiced) = (0, 0, 0, 0);
        (self.speaking, self.sum, self.peak) = (false, 0.0, MIN_DB);
    }
}

/// Second-order Butterworth high-pass at 250 Hz: below it is fan and traffic rumble.
#[derive(Default)]
struct HighPass {
    x: [f32; 2],
    y: [f32; 2],
}

impl HighPass {
    fn next(&mut self, x: f32) -> f32 {
        let k = (std::f32::consts::PI * 250.0 / RATE as f32).tan();
        let n = 1.0 / (1.0 + std::f32::consts::SQRT_2 * k + k * k);
        let y = n * (x - 2.0 * self.x[0] + self.x[1])
            - 2.0 * (k * k - 1.0) * n * self.y[0]
            - (1.0 - std::f32::consts::SQRT_2 * k + k * k) * n * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// A 16 kHz mono recording as a WAV file.
pub fn wav(pcm: &[i16]) -> Vec<u8> {
    let data = pcm.len() as u32 * 2;
    let mut w = Vec::with_capacity(44 + data as usize);
    w.extend(b"RIFF");
    w.extend((36 + data).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); // PCM
    w.extend(1u16.to_le_bytes()); // mono
    w.extend((RATE as u32).to_le_bytes());
    w.extend((RATE as u32 * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(data.to_le_bytes());
    w.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_speech() {
        let md = "# Plan\n\nBuy **milk** and `eggs`, see [the list](https://x.org/a?b=1).\n\n\
                  - one\n- two 🎉\n\n```sh\nrm -rf . # boom\n```\nMore at https://example.com/x.y, ok?\n\n\
                  | a | b |\n|---|---|\n| 1 | 2 |\n\n![cat](c.png)<b>bold</b>\n";
        assert_eq!(
            spoken(md),
            "Plan. Buy milk and eggs, see the list. one. two. The code is in the chat. \
             More at the link in the chat, ok? The table is in the chat. bold."
        );
        // Cleaning twice (phone, then hub) changes nothing.
        assert_eq!(spoken(&spoken(md)), spoken(md));
        assert_eq!(spoken("![x](y.png)"), "");
        assert_eq!(
            spoken("It is 3.5 km, snake_case."),
            "It is 3.5 km, snake_case."
        );
    }

    #[test]
    fn pieces_end_at_sentences_and_lose_nothing() {
        let t = "First one. Second one is here! See Dr. Smith, e.g. on Monday. Third?";
        assert_eq!(
            pieces(t, 12, 40),
            [
                "First one.",
                "Second one is here!",
                "See Dr. Smith, e.g. on Monday. Third?"
            ]
        );
        for (first, rest) in [(1, 1), (5, 9), (30, 60), (500, 500)] {
            let p = pieces(t, first, rest);
            assert!(p[0].chars().count() <= first);
            assert!(
                p.iter()
                    .all(|x| !x.is_empty() && x.chars().count() <= rest.max(first))
            );
            let all = |s: &str| s.split_whitespace().collect::<String>();
            assert_eq!(all(&p.concat()), all(t), "{first} {rest}");
        }
        assert_eq!(pieces("ééééé", 2, 2), ["éé", "éé", "é"]);
        assert_eq!(pieces("  ", 9, 9), [""; 0]);
    }

    /// xorshift, so every run hears the same noise.
    struct Sound(u32, f32);

    impl Sound {
        fn noise(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }

        /// `ms` of noise at `fan` (peak), plus syllables at `voice`: 170 ms of a 150 Hz buzz with
        /// harmonics, rising and falling, with gaps of 60 ms and now and then 200 ms.
        fn make(&mut self, ms: usize, fan: f32, voice: f32) -> Vec<i16> {
            (0..ms * RATE / 1000)
                .map(|i| {
                    let t = i as f32 / RATE as f32;
                    let at = i * 1000 / RATE % 1060;
                    let syllable = if at < 920 { at % 230 } else { 999 };
                    let shape = match syllable < 170 {
                        true => (syllable as f32 / 170.0 * std::f32::consts::PI).sin(),
                        false => 0.0,
                    };
                    let buzz: f32 = (1..20)
                        .map(|h| (t * 150.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32)
                        .sum();
                    self.1 += 0.02 * (self.noise() - self.1); // rumble
                    let x = fan * (self.noise() + 4.0 * self.1) + voice * shape * buzz * 0.5;
                    (x.clamp(-1.0, 1.0) * 32767.0) as i16
                })
                .collect()
        }
    }

    const ROOM: f32 = 0.002;

    /// When it stopped (ms), and why.
    fn run(ear: &mut Ear, pcm: &[i16]) -> Option<(usize, Stop)> {
        pcm.chunks(640)
            .enumerate()
            .find_map(|(i, c)| ear.push(c).map(|s| ((i + 1) * 40, s)))
    }

    #[test]
    fn a_sentence_is_one_turn_that_ends_after_a_pause() {
        for fan in [0.0, ROOM, 0.02] {
            let mut s = Sound(7, 0.0);
            let mut pcm = s.make(1_500, fan, 0.0);
            pcm.extend(s.make(6_000, fan, 0.3));
            pcm.extend(s.make(1_200, fan, 0.0)); // thinking
            pcm.extend(s.make(2_000, fan, 0.3));
            pcm.extend(s.make(4_000, fan, 0.0));
            let mut ear = Ear::new(true);
            let (at, why) = run(&mut ear, &pcm).expect("a turn");
            assert_eq!(why, Stop::Turn);
            assert!((12_400..13_000).contains(&at), "fan {fan}: ended at {at}");
            // All of it, with a little from before the first word.
            let ms = ear.take().len() * 1000 / RATE;
            assert!((at - 1_500..=at - 400).contains(&ms), "fan {fan}: {ms} ms");
        }
    }

    #[test]
    fn quiet_speech_is_heard() {
        let mut s = Sound(3, 0.0);
        let mut pcm = s.make(1_000, 0.0005, 0.0);
        pcm.extend(s.make(2_000, 0.0005, 0.02));
        pcm.extend(s.make(3_000, 0.0005, 0.0));
        assert_eq!(
            run(&mut Ear::new(true), &pcm).map(|r| r.1),
            Some(Stop::Turn)
        );
    }

    #[test]
    fn fans_and_clicks_are_not_speech() {
        let mut s = Sound(11, 0.0);
        for fan in [0.0, ROOM, 0.05, 0.3] {
            assert_eq!(
                run(&mut Ear::new(true), &s.make(40_000, fan, 0.0)),
                None,
                "{fan}"
            );
        }
        // A fan switched on later.
        let mut pcm = s.make(3_000, ROOM, 0.0);
        pcm.extend(s.make(20_000, 0.1, 0.0));
        let mut ear = Ear::new(true);
        assert_eq!(run(&mut ear, &pcm), None);
        // ... and speech over it is still found.
        let mut pcm = s.make(3_000, 0.1, 0.9);
        pcm.extend(s.make(4_000, 0.1, 0.0));
        assert_eq!(run(&mut ear, &pcm).map(|r| r.1), Some(Stop::Turn));
        // Key presses: 10 ms, loud.
        let mut pcm = s.make(20_000, ROOM, 0.0);
        for k in 0..60 {
            for x in &mut pcm[k * 5_300..][..160] {
                *x = (s.noise() * 20_000.0) as i16;
            }
        }
        assert_eq!(run(&mut Ear::new(true), &pcm), None);
    }

    #[test]
    fn endless_talk_ends_at_the_maximum() {
        let pcm = Sound(5, 0.0).make(40_000, ROOM, 0.3);
        let (at, why) = run(&mut Ear::new(true), &pcm).expect("a turn");
        assert_eq!(why, Stop::Turn);
        assert!((29_000..31_000).contains(&at), "{at}");
    }

    #[test]
    fn minutes_of_silence_end_it() {
        let mut s = Sound(9, 0.0);
        let minute = s.make(60_000, ROOM, 0.0);
        let mut ear = Ear::new(true);
        assert_eq!(run(&mut ear, &minute), None);
        assert_eq!(run(&mut ear, &minute), None);
        assert!(ear.audio.len() <= PRE_ROLL + FRAME, "silence is not kept");
        // A noise that turned out to hold no words doesn't start the time again.
        ear.take();
        assert_eq!(run(&mut ear, &minute), Some((60_000, Stop::Idle)));
        ear.heard();
        assert_eq!(run(&mut ear, &minute), None);
    }

    #[test]
    fn dictation_keeps_everything_up_to_the_limit() {
        let mut ear = Ear::new(false);
        let pcm = Sound(2, 0.0).make(10_000, ROOM, 0.0);
        assert_eq!(run(&mut ear, &pcm), None);
        assert!(ear.level() < 0.2);
        for _ in 0..15 {
            assert_eq!(run(&mut ear, &pcm), None);
        }
        assert_eq!(run(&mut ear, &pcm), Some((10_000, Stop::Turn)));
        assert_eq!(ear.take().len(), 170 * RATE);
    }

    #[test]
    fn wav_header_matches_the_samples() {
        let w = wav(&[1, -1, 256]);
        assert_eq!(w.len(), 50);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 42);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(&w[40..], [6, 0, 0, 0, 1, 0, 255, 255, 0, 1]);
    }
}
