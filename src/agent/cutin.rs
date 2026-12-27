//! Hearing the user talk over whisp, the way a person does: fall silent as soon as it may be them,
//! then make sure. If it is, whisp keeps quiet and listens; if it was a cough, a door or a
//! colleague, it goes on where it stopped. `ears.rs` hears and decides, by the voice and, where
//! that can't tell, by the words; this feeds it the microphone and what is playing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use super::ears::{Act, Ears, Guard};
use super::overhear::{Around, Look, Reader, Said};
use super::owner::Is;
use super::speech::{Hold, Speaker};
use super::Event;
use crate::audio::MicRecorder;
use crate::voice::player::Queue;

/// The user's words so far, when they talk over whisp, and the microphone that goes on hearing
/// them.
pub struct CutIn {
    pub rec: MicRecorder,
    /// What they have said until now (16 kHz), with whisp's own voice taken out.
    pub lead: Vec<f32>,
    /// Where the microphone's sound goes on from there.
    pub from: usize,
    /// Whose voice it is, as far as it can be told.
    pub voice: Is,
    /// All they said, when that was read already and they have fallen silent.
    pub words: Option<String>,
}

/// Pairs what the microphone hears with what was playing at that moment.
struct Pairing {
    queue: Queue,
    mic_at: usize,
    played_at: Option<u64>,
}

impl Pairing {
    /// Passes on what was heard since the last time; returns how many frames.
    fn step(&mut self, heard: &[f32], ears: &mut Ears) -> usize {
        let (mic_n, played_n) = ears.frame();
        let frames = heard.len() / mic_n.max(1);
        let (total, _) = self.queue.played();
        // The newest sound heard goes with the newest played; from then on both move together.
        let newest = total.saturating_sub((frames * played_n) as u64);
        // Further apart than a fifth of a second: one of the two stood still for a while.
        let slack = (played_n * 20) as u64;
        let mut at = self.played_at.filter(|at| at.abs_diff(newest) <= slack).unwrap_or_else(|| {
            ears.realign();
            newest
        });
        let mut done = 0;
        for f in heard.chunks_exact(mic_n) {
            match self.queue.played_from(at, played_n) {
                Some(played) => ears.hear(f, &played),
                // The devices take turns: what goes with this comes in a moment.
                None if at + played_n as u64 > total && frames - done < 20 => break,
                None => ears.hear(f, &vec![0.0; played_n]),
            }
            at += played_n as u64;
            done += 1;
        }
        self.played_at = Some(at);
        self.mic_at += done * mic_n;
        done
    }
}

/// While whisp talks, listens for the user talking over it. Works on speakers and headphones,
/// with or without knowing the user's voice (`around`). `read` tells whether some words are for
/// whisp.
pub fn watch(speaker: &Speaker, mic: &str, around: &Around, read: &Reader, asking: &AtomicBool, stop: &AtomicBool, tx: &Sender<Event>) {
    let nap = || std::thread::sleep(Duration::from_millis(30));
    // Talking, not waiting for a yes or no (which has its own microphone), and not already
    // listening to the user.
    let on = || speaker.speaking() && !speaker.held(Hold::Listening) && !speaker.held(Hold::GoingOn) && !asking.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed);
    // Kept from one answer to the next: they know the room by then.
    let mut kept: Option<Ears> = None;
    let mut guard = Guard::default();
    while !stop.load(Ordering::Relaxed) {
        if !on() {
            nap();
            continue;
        }
        let rec = match MicRecorder::start_named(Some(mic)) {
            Ok(r) => r,
            Err(e) => {
                log::warn!("agent: cannot listen while talking: {e:#}");
                while on() {
                    nap();
                }
                continue;
            }
        };
        let known = around.knows();
        // The last voice looked at was somebody else's.
        let other = std::cell::Cell::new(false);
        let mut who = |sound: &[f32]| -> Option<Look> {
            let look = around.look(sound);
            other.set(look.is_some_and(|l| l.is == Is::Another));
            look
        };
        let mut pairing = Pairing { queue: speaker.audio(), mic_at: 0, played_at: None };
        guard.fresh();
        let mut lead: Option<Said> = None;
        // The words being read right now, on their own thread: the ears stay open.
        let mut reading: Option<Receiver<Option<String>>> = None;
        let mut words = None;
        while on() && lead.is_none() {
            nap();
            // Its rate is known once the speaker is open.
            let played_rate = match pairing.queue.played().1 {
                0 => 48_000,
                r => r,
            };
            let fits = |e: &Ears| e.mic_rate == rec.buffer.rate as usize && e.played_rate == played_rate as usize;
            if !kept.as_ref().is_some_and(fits) {
                kept = Some(Ears::new(rec.buffer.rate, played_rate));
                pairing.played_at = None;
            }
            let Some(ears) = kept.as_mut() else { continue };
            let frames = pairing.step(&rec.buffer.copy_from(pairing.mic_at), ears);
            if frames == 0 {
                continue;
            }
            if let Some(read) = reading.as_ref().and_then(|r| r.try_recv().ok()) {
                reading = None;
                guard.answer(read.is_some());
                words = read;
            }
            match guard.step(ears, frames, known.then_some(&mut who)) {
                Act::Nothing => {}
                Act::Hold => {
                    other.set(false);
                    speaker.hold(Hold::Checking);
                }
                Act::GoOn => {
                    log::info!("agent: paused for a sound that wasn't you, and goes on");
                    speaker.release(Hold::Checking);
                    if other.get() {
                        crate::overlay::note("Heard someone else, carrying on");
                    }
                }
                Act::Read(said) => {
                    let (tell, told) = mpsc::channel();
                    let read = read.clone();
                    let thread = std::thread::Builder::new().name("whisp-agent-overheard".into()).spawn(move || {
                        let _ = tell.send(read(&said));
                    });
                    reading = thread.is_ok().then_some(told);
                }
                Act::Listen(said) => {
                    speaker.hold(Hold::Checking);
                    lead = Some(said);
                }
            }
        }
        if let Some(ears) = kept.as_mut() {
            ears.fresh();
        }
        let from = pairing.mic_at;
        if let Some(said) = lead {
            // Read before they went on: the rest is still to come.
            let words = words.filter(|_| said.over);
            // The session takes the hold over, and lets go of this one.
            if tx.send(Event::CutIn(CutIn { rec, lead: said.sound, from, voice: said.voice, words })).is_ok() {
                while speaker.held(Hold::Checking) && !stop.load(Ordering::Relaxed) {
                    nap();
                }
            }
        }
        speaker.release(Hold::Checking);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_heard_waits_for_the_sound_played() {
        let mut ears = Ears::new(16_000, 16_000);
        let mut p = Pairing { queue: Queue::default(), mic_at: 0, played_at: Some(0) };
        assert_eq!(p.step(&[0.0; 800], &mut ears), 0, "nothing played yet");
        assert_eq!(p.mic_at, 0);
        // The speaker is closed: it doesn't wait for ever.
        assert_eq!(p.step(&[0.0; 3_250], &mut ears), 1);
        assert_eq!(p.mic_at, 160);
    }
}
