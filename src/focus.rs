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
/// The soft words of a sentence are up to this much quieter than its loud ones. Whole phrases of
/// people far from the microphone were left out before: 1 word in 15 of one recording.
const SOFT_DB: f32 = 12.0;

/// The stretches with audible sound standing out from the rest, for audio with no person at the
/// microphone to compare with (the call's own audio). Nothing at all when it is silent: Whisper
/// invents words over silence, sometimes the names it was told to expect.
pub fn audible(samples: &[f32]) -> Vec<Range<usize>> {
    let levels = frame_levels(samples);
    if levels.is_empty() {
        return Vec::new();
    }
    let (floor, loud) = (percentile(&levels, 0.10), percentile(&levels, 0.90));
    let mut threshold = floor + SPEECH_CONTRAST_DB;
    if loud - floor >= SPEECH_CONTRAST_DB {
        // Someone talks most of the time: without a pause the quietest tenth is talk too.
        threshold = threshold.min(loud - SOFT_DB);
    }
    let above: Vec<bool> = levels.iter().map(|l| *l >= threshold.max(AUDIBLE_DB)).collect();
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
    /// The part `r` of `samples`, still knowing where it came from.
    pub fn part(&self, r: Range<usize>) -> Joined {
        let pieces = self
            .pieces
            .iter()
            .filter(|(j, _, n)| *j < r.end && j + n > r.start)
            .map(|&(j, o, n)| {
                let skipped = r.start.saturating_sub(j);
                (j + skipped - r.start, o + skipped, n.min(r.end - j) - skipped)
            })
            .collect();
        Joined { samples: self.samples[r].to_vec(), pieces }
    }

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

/// A phrase is at least this long and at most that long, in frames: long enough to tell its
/// language, short enough that people taking turns mostly get one each.
const PHRASE_FRAMES: Range<usize> = 100..250;
/// A pause is judged over this many frames, so a gap between two syllables isn't one.
const PAUSE_FRAMES: usize = 15;

/// The level around each frame, over `PAUSE_FRAMES` of them.
fn smoothed(levels: &[f32]) -> Vec<f32> {
    let half = PAUSE_FRAMES / 2;
    (0..levels.len())
        .map(|i| {
            let around = &levels[i.saturating_sub(half)..(i + half + 1).min(levels.len())];
            around.iter().sum::<f32>() / around.len() as f32
        })
        .collect()
}

/// The first of the quietest values.
fn quietest(levels: &[f32]) -> Option<usize> {
    levels.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i)
}

/// `samples` cut into phrases of 2 to 5 seconds, each cut at the quietest moment there is.
pub fn phrases(samples: &[f32]) -> Vec<Range<usize>> {
    cut_in_pauses(samples, PHRASE_FRAMES)
}

/// How much of a clip may be left empty to find a pause for its end in, in frames.
const CLIP_CHOICE: usize = (1.5 * WHISPER_RATE as f32) as usize / FRAME;

/// `samples` cut into as few pieces of up to `most_s` seconds as leave a second and a half to find a
/// pause for each cut in.
pub fn clips(samples: &[f32], most_s: f32) -> Vec<Range<usize>> {
    let most = (most_s * WHISPER_RATE as f32) as usize / FRAME;
    let len = samples.len() / FRAME;
    let choice = CLIP_CHOICE;
    // How much shorter than the most each piece may be, for the rest to fit still.
    let spare = |pieces: usize| (pieces * most - len) / (pieces - 1).max(1);
    let mut pieces = len.div_ceil(most).max(1);
    if pieces > 1 && spare(pieces) < choice {
        pieces += 1;
    }
    cut_in_pauses(samples, most - spare(pieces).min(most * 3 / 4)..most)
}

/// The most of so many samples that `clips` has no nearly empty piece for.
pub fn filling(samples: usize, most_s: f32) -> usize {
    let most = (most_s * WHISPER_RATE as f32) as usize / FRAME;
    match (samples / FRAME).saturating_sub(CLIP_CHOICE) / (most - CLIP_CHOICE) {
        0 => samples,
        pieces => (pieces * (most - CLIP_CHOICE) + CLIP_CHOICE) * FRAME,
    }
}

/// `samples` in pieces that are so many frames long, each cut at the quietest moment there is.
fn cut_in_pauses(samples: &[f32], frames: Range<usize>) -> Vec<Range<usize>> {
    let levels = smoothed(&frame_levels(samples));
    let (mut out, mut from) = (Vec::new(), 0);
    while levels.len() - from > frames.end {
        let window = from + frames.start..from + frames.end;
        let cut = window.start + quietest(&levels[window]).unwrap_or(0);
        out.push(from * FRAME..cut * FRAME);
        from = cut;
    }
    out.push(from * FRAME..samples.len());
    out
}

/// Where to stop reading two tracks on one clock so no word is cut in two: the last of the
/// quietest moments in the final `within_s` seconds.
pub fn pause_near_end(a: &[f32], b: &[f32], within_s: f32) -> usize {
    let len = a.len().max(b.len());
    let from = len.saturating_sub((within_s * WHISPER_RATE as f32) as usize) / FRAME * FRAME;
    let tail = |t: &[f32]| frame_levels(t.get(from..).unwrap_or_default());
    let (a, b) = (tail(a), tail(b));
    let louder: Vec<f32> = (0..a.len().max(b.len()))
        .map(|i| a.get(i).copied().unwrap_or(f32::MIN).max(b.get(i).copied().unwrap_or(f32::MIN)))
        .collect();
    let mut levels = smoothed(&louder);
    levels.reverse();
    match quietest(&levels) {
        Some(back) => from + (levels.len() - back) * FRAME,
        None => len,
    }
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
    fn soft_words_in_talk_without_a_pause_are_audible() {
        // Far from the microphone, so the room is only 14 dB quieter than the talk.
        let talk = [voice(6.0, 0.1, 0), voice(2.0, 0.045, 0), voice(6.0, 0.1, 0)].concat();
        let audio = mix(&talk, &hiss(14.0, 0.025));
        let levels = frame_levels(&audio);
        let above_the_room = percentile(&levels, 0.9) - percentile(&levels, 0.1);
        assert!((11.0..16.0).contains(&above_the_room), "{above_the_room}");
        let keep = audible(&audio);
        assert!(keep.iter().any(|r| r.start <= s(6.0) && r.end >= s(8.0)), "{keep:?}");
        // A pause of someone near is still a pause.
        let audio = mix(&[voice(5.0, 0.3, 0), vec![0.0; s(3.0)], voice(5.0, 0.3, 0)].concat(), &hiss(13.0, 0.03));
        let between = audible(&audio).iter().map(|r| r.end.min(s(7.5)).saturating_sub(r.start.max(s(5.5)))).sum::<usize>();
        assert_eq!(between, 0, "{:?}", audible(&audio));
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

    #[test]
    fn phrases_are_cut_in_the_pauses() {
        let audio = [voice(3.0, 0.3, 0), vec![0.0; s(0.5)], voice(3.4, 0.3, 2), vec![0.0; s(0.5)], voice(3.0, 0.3, 1)].concat();
        let got = phrases(&audio);
        assert_eq!(got.len(), 3, "{got:?}");
        assert!((s(3.0)..s(3.5)).contains(&got[0].end), "{got:?}");
        assert!((s(6.9)..s(7.4)).contains(&got[1].end), "{got:?}");
        assert_eq!((got[0].start, got[2].end), (0, audio.len()));
        assert!(got.windows(2).all(|w| w[0].end == w[1].start), "nothing is lost: {got:?}");
        assert_eq!(phrases(&audio[..s(4.0)]), vec![0..s(4.0)], "too short to cut");
        assert_eq!(phrases(&[]), vec![0..0]);
    }

    #[test]
    fn clips_are_few_and_full() {
        for (talk, pieces) in [(3.0, 1), (7.9, 1), (9.0, 2), (14.0, 2), (15.5, 3), (22.0, 3), (40.0, 6)] {
            let audio = voice(talk, 0.3, 0);
            let got = clips(&audio, 8.0);
            assert_eq!(got.len(), pieces, "{talk} s: {got:?}");
            assert!(got.iter().all(|r| r.len() <= s(8.0)), "{talk} s: {got:?}");
            assert_eq!((got[0].start, got[pieces - 1].end), (0, audio.len()));
        }
        let audio = [voice(7.0, 0.3, 0), vec![0.0; s(0.5)], voice(6.5, 0.3, 2)].concat();
        assert!((s(7.0)..s(7.5)).contains(&clips(&audio, 8.0)[0].end), "cut in the pause");
        assert_eq!(clips(&[], 8.0), vec![0..0]);
    }

    #[test]
    fn what_would_begin_a_nearly_empty_clip_waits() {
        for (talk, now, pieces) in [(3.0, 3.0, 1), (7.9, 7.9, 1), (12.0, 8.0, 1), (15.0, 14.5, 2), (22.0, 21.0, 3), (40.0, 34.0, 5)] {
            assert_eq!(filling(s(talk), 8.0), s(now), "{talk} s");
            assert_eq!(clips(&voice(now, 0.3, 0), 8.0).len(), pieces, "{talk} s");
        }
        assert_eq!(filling(0, 8.0), 0);
    }

    #[test]
    fn a_part_of_what_was_joined_knows_its_place() {
        let audio = vec![0.1; s(10.0)];
        let joined = join_mapped(&audio, &[s(1.0)..s(3.0), s(6.0)..s(9.0)]);
        // The second stretch starts at 2.25 s of what was joined: 2 s of speech, a 0.25 s pause.
        let part = joined.part(s(1.0)..s(3.25));
        assert_eq!(part.samples.len(), s(2.25));
        assert_eq!(part.original(0), s(2.0));
        assert_eq!(part.original(s(1.5)), s(6.25));
        assert_eq!(joined.part(s(2.25)..s(5.25)).original(s(1.0)), s(7.0));
    }

    #[test]
    fn reading_stops_in_a_pause_of_both_tracks() {
        let them = [voice(11.0, 0.3, 0), vec![0.0; s(1.0)], voice(3.0, 0.3, 0)].concat();
        let end = pause_near_end(&vec![0.0; them.len()], &them, 5.0);
        assert!((s(11.5)..=s(12.1)).contains(&end), "{}", end as f32 / RATE as f32);
        let me = [vec![0.0; s(10.8)], voice(1.4, 0.3, 1), vec![0.0; s(2.8)]].concat();
        let end = pause_near_end(&me, &them, 5.0);
        assert!(!(s(11.0)..s(12.0)).contains(&end), "I talk in their pause: {}", end as f32 / RATE as f32);
        assert_eq!(pause_near_end(&[], &[], 5.0), 0);
        assert_eq!(pause_near_end(&vec![0.0; s(15.0)], &[], 5.0), s(15.0), "silence to the end is read");
    }
}
