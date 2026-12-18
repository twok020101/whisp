//! Keeps the voice of the person at the microphone and drops the rest: colleagues talking behind
//! them, a radio across the room, the office hum.
//!
//! Someone dictating sits close to the microphone. A person two metres behind them arrives about
//! 12 dB quieter (three or four times the distance), and more once the room has soaked their
//! voice up. So whisp measures how loud the person at the microphone is, keeps the stretches near
//! that level and silences the rest before Whisper hears it. Loud speech that still isn't you
//! (someone leaning over your shoulder) is left to the voiceprint check in `dictation.rs`.

use std::ops::Range;

use crate::audio::WHISPER_RATE;

/// 20 ms at 16 kHz.
pub const FRAME: usize = 320;
/// Quieter moments inside a sentence (a soft syllable, a breath) up to this long stay with it.
const BRIDGE_FRAMES: usize = 15;
/// Kept before and after each stretch, so first and last sounds aren't clipped.
const PAD_BEFORE: usize = 8;
const PAD_AFTER: usize = 12;
/// A stretch needs this much sound at your level to count: a click or a thump doesn't.
const MIN_LOUD_FRAMES: usize = 5;
/// Peaks this far above the room's quiet moments mean someone spoke; less is steady noise.
const SPEECH_CONTRAST_DB: f32 = 8.0;
/// Quieter than this is silence, whatever the room.
const SILENT_DB: f32 = -55.0;
/// How fast the remembered level of your voice drifts down while you say nothing, in dB per
/// second of audio, so a long meeting adapts if you lean back from the microphone.
const VOICE_DECAY_DB_PER_S: f32 = 1.0 / 60.0;
/// Silence put between the stretches of one dictation when they are joined.
const JOIN_GAP_S: f32 = 0.25;
/// Fade at the edges of a kept stretch, so cutting doesn't click.
const FADE: usize = 80;

fn db(rms: f32) -> f32 {
    20.0 * rms.max(1e-7).log10()
}

/// The sound without its rumble: two one-pole high-passes at about 120 Hz for 16 kHz audio, so
/// a 50 Hz hum drops by 16 dB and a knock on the desk loses most of its weight.
pub fn high_passed(samples: &[f32]) -> Vec<f32> {
    const A: f32 = 0.954;
    let (mut px, mut py, mut qy) = (0.0f32, 0.0f32, 0.0f32);
    samples
        .iter()
        .map(|&x| {
            let y = A * (py + x - px);
            let z = A * (qy + y - py);
            px = x;
            py = y;
            qy = z;
            z
        })
        .collect()
}

/// The level of each 20 ms frame in dBFS, after `high_passed`, so the rumble of air
/// conditioning or a knock on the desk doesn't count as loud.
pub fn frame_levels(samples: &[f32]) -> Vec<f32> {
    levels_of(&high_passed(samples))
}

/// The level of each 20 ms frame of sound that is already high-passed.
pub fn levels_of(clean: &[f32]) -> Vec<f32> {
    clean
        .chunks_exact(FRAME)
        .map(|frame| {
            let sum: f64 = frame.iter().map(|z| f64::from(z * z)).sum();
            db((sum / FRAME as f64).sqrt() as f32)
        })
        .collect()
}

/// The value below which `p` (0..1) of `values` fall.
pub fn percentile(values: &[f32], p: f32) -> f32 {
    if values.is_empty() {
        return f32::NEG_INFINITY;
    }
    let mut v = values.to_vec();
    v.sort_by(f32::total_cmp);
    let i = ((v.len() - 1) as f32 * p.clamp(0.0, 1.0)).round() as usize;
    v[i]
}

/// Finds the person at the microphone, chunk after chunk (one dictation, or the chunks of a
/// meeting), remembering how loud they are.
#[derive(Debug, Clone)]
pub struct Focus {
    quieter_db: f32,
    voice_db: Option<f32>,
}

impl Focus {
    /// `quieter_db`: voices at least this much quieter than yours are dropped.
    pub fn new(quieter_db: f32) -> Self {
        Self { quieter_db: quieter_db.max(3.0), voice_db: None }
    }

    /// The stretches of `samples` (16 kHz mono) spoken at the level of the person at the
    /// microphone, as sample ranges in order. When nothing stands out from the room (one steady
    /// sound) everything is kept and Whisper decides.
    pub fn find(&mut self, samples: &[f32]) -> Vec<Range<usize>> {
        let all = || if samples.is_empty() { Vec::new() } else { std::iter::once(0..samples.len()).collect() };
        let levels = frame_levels(samples);
        if levels.len() < MIN_LOUD_FRAMES {
            return all();
        }
        let floor = percentile(&levels, 0.10);
        let loud = percentile(&levels, 0.95);
        let secs = samples.len() as f32 / WHISPER_RATE as f32;
        let remembered = self.voice_db.map(|v| v - VOICE_DECAY_DB_PER_S * secs);
        self.voice_db = remembered;
        if loud < SILENT_DB || loud - floor < SPEECH_CONTRAST_DB {
            // No voice stands out. Quiet against what you sounded like before: background.
            return match remembered {
                Some(v) if loud < v - self.quieter_db => Vec::new(),
                _ => all(),
            };
        }
        let voice = remembered.map_or(loud, |v| v.max(loud));
        self.voice_db = Some(voice);
        let threshold = (voice - self.quieter_db).max(floor + 6.0).max(SILENT_DB);
        let above: Vec<bool> = levels.iter().map(|l| *l >= threshold).collect();
        stretches(&above, samples.len())
    }
}

/// Below this nothing is audible (dBFS, after the high-pass): a muted call's comfort noise sits
/// near -70, a quiet voice across a meeting room near -45.
const AUDIBLE_DB: f32 = -55.0;

/// The stretches with audible sound standing out from the rest, for audio with no person at the
/// microphone to compare with (the call's own audio). Nothing at all when it is silent: Whisper
/// invents words over silence, sometimes the names it was told to expect.
pub fn audible(samples: &[f32]) -> Vec<Range<usize>> {
    let levels = frame_levels(samples);
    if levels.is_empty() {
        return Vec::new();
    }
    let floor = percentile(&levels, 0.10);
    let threshold = (floor + SPEECH_CONTRAST_DB).max(AUDIBLE_DB);
    let above: Vec<bool> = levels.iter().map(|l| *l >= threshold).collect();
    stretches(&above, samples.len())
}

/// The share (0..1) of `span` (sample indices) that falls inside `keep`.
pub fn coverage(keep: &[Range<usize>], span: Range<usize>) -> f32 {
    if span.is_empty() {
        return 0.0;
    }
    let inside: usize = keep.iter().map(|r| r.end.min(span.end).saturating_sub(r.start.max(span.start))).sum();
    inside as f32 / span.len() as f32
}

/// Runs of loud frames, joined across short dips, dropped when too short, padded, in samples.
pub fn stretches(above: &[bool], len: usize) -> Vec<Range<usize>> {
    // (first frame, end frame, loud frames)
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < above.len() {
        if !above[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < above.len() && above[i] {
            i += 1;
        }
        match runs.last_mut() {
            Some(last) if start - last.1 <= BRIDGE_FRAMES => {
                last.1 = i;
                last.2 += i - start;
            }
            _ => runs.push((start, i, i - start)),
        }
    }
    let mut out: Vec<Range<usize>> = Vec::new();
    for (a, b, loud) in runs {
        if loud < MIN_LOUD_FRAMES {
            continue;
        }
        let s = a.saturating_sub(PAD_BEFORE) * FRAME;
        let e = ((b + PAD_AFTER) * FRAME).min(len);
        match out.last_mut() {
            Some(last) if s <= last.end => last.end = last.end.max(e),
            _ => out.push(s..e),
        }
    }
    out
}

/// Seconds of audio in `keep`.
pub fn seconds(keep: &[Range<usize>]) -> f32 {
    keep.iter().map(|r| r.len()).sum::<usize>() as f32 / WHISPER_RATE as f32
}

fn faded(samples: &[f32], r: Range<usize>) -> impl Iterator<Item = f32> + '_ {
    let n = r.len();
    samples[r].iter().enumerate().map(move |(i, s)| {
        let edge = i.min(n - 1 - i);
        if edge < FADE {
            s * edge as f32 / FADE as f32
        } else {
            *s
        }
    })
}

/// Only the kept stretches, with a short pause between them (one dictation).
pub fn join(samples: &[f32], keep: &[Range<usize>]) -> Vec<f32> {
    join_mapped(samples, keep).samples
}

/// Kept stretches joined with short pauses, remembering where each came from, so the times
/// Whisper gives can be put back on the original audio (meetings).
#[derive(Debug, Default)]
pub struct Joined {
    pub samples: Vec<f32>,
    /// (start in `samples`, start in the original audio, length) of each stretch.
    pieces: Vec<(usize, usize, usize)>,
}

impl Joined {
    /// The sample in the original audio for sample `i` of `samples`. A sample in a pause maps to
    /// the end of the stretch before it.
    pub fn original(&self, i: usize) -> usize {
        match self.pieces.iter().rev().find(|(j, _, _)| *j <= i) {
            Some(&(j, o, n)) => o + (i - j).min(n),
            None => self.pieces.first().map_or(i, |p| p.1),
        }
    }
}

/// `join`, with the map back to the original audio.
pub fn join_mapped(samples: &[f32], keep: &[Range<usize>]) -> Joined {
    let gap = (JOIN_GAP_S * WHISPER_RATE as f32) as usize;
    let mut out = Joined::default();
    for r in keep {
        let r = r.start.min(samples.len())..r.end.min(samples.len());
        if r.is_empty() {
            continue;
        }
        if !out.pieces.is_empty() {
            out.samples.extend(std::iter::repeat_n(0.0, gap));
        }
        out.pieces.push((out.samples.len(), r.start, r.len()));
        out.samples.extend(faded(samples, r));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RATE: usize = WHISPER_RATE as usize;

    /// Speech-like sound: a voiced buzz whose loudness rises and falls like syllables, with
    /// `gap` seconds of nothing every `words` seconds. `seed` changes the pitch, like another person.
    pub(crate) fn voice(secs: f32, amp: f32, seed: u32) -> Vec<f32> {
        let pitch = 110.0 + 37.0 * seed as f32;
        (0..(secs * RATE as f32) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let syllable = (std::f32::consts::PI * t * 4.0).sin().abs();
                let word = if (t % 0.9) < 0.75 { 1.0 } else { 0.05 };
                let buzz = (0..6).map(|h| ((h + 1) as f32 * pitch * t * std::f32::consts::TAU).sin() / (h + 1) as f32).sum::<f32>();
                amp * buzz * (0.25 + 0.75 * syllable) * word
            })
            .collect()
    }

    pub(crate) fn hiss(secs: f32, amp: f32) -> Vec<f32> {
        let mut x = 0x2545_f491u32;
        (0..(secs * RATE as f32) as usize)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                amp * ((x as f32 / u32::MAX as f32) * 2.0 - 1.0)
            })
            .collect()
    }

    pub(crate) fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
        (0..a.len().max(b.len())).map(|i| a.get(i).unwrap_or(&0.0) + b.get(i).unwrap_or(&0.0)).collect()
    }

    fn s(secs: f32) -> usize {
        (secs * RATE as f32) as usize
    }

    #[test]
    fn levels_are_per_20_ms_and_ignore_rumble() {
        let rumble: Vec<f32> = (0..RATE).map(|i| 0.3 * (i as f32 * 50.0 * std::f32::consts::TAU / RATE as f32).sin()).collect();
        let speech = voice(1.0, 0.3, 0);
        let (r, v) = (frame_levels(&rumble), frame_levels(&speech));
        assert_eq!(r.len(), 50);
        let diff = percentile(&v, 0.9) - percentile(&r, 0.9);
        assert!(diff > 12.0, "50 Hz hum counts much less than a voice at the same amplitude: {diff}");
    }

    #[test]
    fn a_quieter_voice_behind_you_is_dropped() {
        // You talk for 3 s, then pause while a colleague (15 dB quieter) talks for 3 s, then you again.
        let me = [voice(3.0, 0.3, 0), vec![0.0; s(3.0)], voice(2.0, 0.3, 0)].concat();
        let them = [vec![0.0; s(3.2)], voice(2.6, 0.3 * 0.18, 2)].concat();
        let audio = mix(&mix(&me, &them), &hiss(8.0, 0.001));
        let keep = Focus::new(12.0).find(&audio);
        let kept_between = keep.iter().any(|r| r.start < s(5.5) && r.end > s(4.0));
        assert!(!kept_between, "the colleague is dropped: {keep:?}");
        assert!(keep.iter().any(|r| r.start <= s(0.2)), "your first words are kept: {keep:?}");
        assert!(keep.iter().any(|r| r.end >= s(7.8)), "and your last: {keep:?}");
        let kept = seconds(&keep);
        assert!((4.5..6.5).contains(&kept), "about your 5 s of speech: {kept}");
    }

    #[test]
    fn a_voice_as_loud_as_yours_is_kept() {
        let audio = [voice(2.0, 0.3, 0), vec![0.0; s(1.0)], voice(2.0, 0.25, 3)].concat();
        let keep = Focus::new(12.0).find(&audio);
        assert!(seconds(&keep) > 3.6, "{keep:?}");
    }

    #[test]
    fn steady_noise_alone_keeps_everything_for_whisper() {
        let audio = hiss(3.0, 0.05);
        assert_eq!(Focus::new(12.0).find(&audio), vec![0..audio.len()]);
    }

    #[test]
    fn soft_syllables_inside_a_sentence_stay() {
        // A sentence whose middle word is 10 dB softer stays one stretch.
        let audio = [voice(1.0, 0.3, 0), voice(0.5, 0.095, 0), voice(1.0, 0.3, 0)].concat();
        let keep = Focus::new(12.0).find(&audio);
        assert_eq!(keep.len(), 1, "{keep:?}");
    }

    #[test]
    fn a_click_is_not_speech() {
        let mut audio = [vec![0.0; s(1.0)], voice(2.0, 0.3, 0), vec![0.0; s(1.0)]].concat();
        let click = s(3.6);
        for x in &mut audio[click..click + 200] {
            *x = 0.8;
        }
        let keep = Focus::new(12.0).find(&audio);
        assert!(keep.iter().all(|r| r.end < click || r.start > click + 200), "{keep:?}");
    }

    #[test]
    fn a_meeting_remembers_your_level_between_chunks() {
        let mut f = Focus::new(12.0);
        let you = voice(4.0, 0.3, 0);
        assert!(!f.find(&you).is_empty());
        // Next chunk: only colleagues chatting behind you, clear words but 16 dB quieter.
        let them = mix(&voice(4.0, 0.3 * 0.16, 2), &hiss(4.0, 0.0005));
        assert!(f.find(&them).is_empty(), "nothing of yours in this chunk");
    }

    #[test]
    fn a_muted_call_has_nothing_audible() {
        assert!(audible(&vec![0.0; s(30.0)]).is_empty(), "digital silence");
        assert!(audible(&hiss(30.0, 0.0005)).is_empty(), "comfort noise at -70 dB");
        let talk = [vec![0.0; s(2.0)], voice(3.0, 0.1, 1), vec![0.0; s(2.0)]].concat();
        let keep = audible(&talk);
        assert_eq!(keep.len(), 1, "{keep:?}");
        assert!(coverage(&keep, s(2.5)..s(4.5)) > 0.99);
        assert_eq!(coverage(&keep, s(6.0)..s(7.0)), 0.0);
    }

    #[test]
    fn joining_keeps_only_the_stretches() {
        let audio = vec![0.5f32; 1000];
        let keep = [100..300, 600..700];
        let joined = join(&audio, &keep);
        assert_eq!(joined.len(), 200 + 4000 + 100);
        assert_eq!(seconds(&keep), 300.0 / RATE as f32);
    }

    #[test]
    fn joined_times_map_back_to_the_original() {
        let audio = vec![0.5f32; 1000];
        let j = join_mapped(&audio, &[100..300, 600..700]);
        assert_eq!(j.samples.len(), 200 + 4000 + 100);
        assert_eq!(j.original(0), 100);
        assert_eq!(j.original(150), 250);
        assert_eq!(j.original(1000), 300, "a pause maps to the end of the stretch before it");
        assert_eq!(j.original(4200), 600);
        assert_eq!(j.original(4250), 650);
        assert_eq!(join_mapped(&audio, &[]).samples.len(), 0);
    }
}
