//! Records what the Mac plays during a call (what the other people say), with a CoreAudio
//! process tap (macOS 14.4+): everything but whisp itself, as OpenWhispr does, because the
//! process that plays a call's audio is not always the one that holds the microphone. The app
//! keeps playing to the speakers or headphones as usual.
//!
//! Chain: CATapDescription → process tap → private aggregate device that carries the tap → an IO
//! block that copies the samples into a buffer. Needs the "System Audio Recording" permission
//! for the terminal app.

use std::ffi::{c_void, CStr};
use std::mem::size_of;
use std::ptr::NonNull;

use anyhow::{anyhow, bail, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapAutoStartKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey,
    kAudioTapPropertyFormat, AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID,
    AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, CATapDescription,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObject, NSString};

use crate::audio::SharedBuffer;

pub struct AppAudioTap {
    pub buffer: SharedBuffer,
    tap_id: AudioObjectID,
    aggregate_id: AudioObjectID,
    io_proc: AudioDeviceIOProcID,
    _block: RcBlock<
        dyn Fn(
            NonNull<AudioTimeStamp>,
            NonNull<AudioBufferList>,
            NonNull<AudioTimeStamp>,
            NonNull<AudioBufferList>,
            NonNull<AudioTimeStamp>,
        ),
    >,
}

// The block is only called by CoreAudio's IO thread; this struct only keeps it alive and tears
// the chain down, which CoreAudio allows from any thread.
unsafe impl Send for AppAudioTap {}

fn ns(key: &CStr) -> Retained<NSString> {
    NSString::from_str(key.to_str().unwrap_or_default())
}

fn status(what: &str, code: i32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(anyhow!("{what} failed (OSStatus {code})"))
    }
}

fn numbers(objects: &[u32]) -> Retained<NSArray<NSNumber>> {
    let numbers: Vec<Retained<NSNumber>> = objects.iter().map(|id| NSNumber::numberWithUnsignedInt(*id)).collect();
    NSArray::from_retained_slice(&numbers)
}

impl AppAudioTap {
    /// Starts capturing the given CoreAudio process objects, mixed to mono.
    #[allow(dead_code)]
    pub fn start(process_objects: &[u32]) -> Result<Self> {
        if process_objects.is_empty() {
            bail!("no app processes to record");
        }
        let desc = unsafe { CATapDescription::initMonoMixdownOfProcesses(CATapDescription::alloc(), &numbers(process_objects)) };
        Self::open(desc)
    }

    /// Starts capturing everything the Mac plays except whisp itself, mixed to mono, as
    /// OpenWhispr does: the other people on a call, whichever of the app's processes (or the
    /// web view it uses) plays them, on speakers or AirPods alike.
    pub fn start_all() -> Result<Self> {
        let own: Vec<u32> = super::calls::own_process_object().into_iter().collect();
        let desc = unsafe { CATapDescription::initMonoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &numbers(&own)) };
        Self::open(desc)
    }

    fn open(desc: Retained<CATapDescription>) -> Result<Self> {
        unsafe {
            desc.setPrivate(true);
            desc.setName(&NSString::from_str("whisp"));

            let mut tap_id: AudioObjectID = 0;
            status("creating the app audio tap", AudioHardwareCreateProcessTap(Some(&desc), &mut tap_id))?;

            let format = match tap_format(tap_id) {
                Ok(f) => f,
                Err(e) => {
                    AudioHardwareDestroyProcessTap(tap_id);
                    return Err(e);
                }
            };
            let rate = format.mSampleRate.round() as u32;
            let channels = format.mChannelsPerFrame.max(1) as usize;
            let buffer = SharedBuffer::new(rate);

            let tap_uid = desc.UUID().UUIDString();
            let device_uid = NSString::from_str(&format!("whisp-tap-{}", std::process::id()));
            let sub_tap: Retained<NSDictionary<NSString, NSObject>> = NSDictionary::from_retained_objects(
                &[&*ns(kAudioSubTapUIDKey), &*ns(kAudioSubTapDriftCompensationKey)],
                &[Retained::into_super(tap_uid), Retained::into_super(Retained::into_super(NSNumber::numberWithBool(true)))],
            );
            let taps = NSArray::from_retained_slice(&[sub_tap]);
            let yes = || Retained::into_super(Retained::into_super(NSNumber::numberWithBool(true)));
            let no = || Retained::into_super(Retained::into_super(NSNumber::numberWithBool(false)));
            let description: Retained<NSDictionary<NSString, NSObject>> = NSDictionary::from_retained_objects(
                &[
                    &*ns(kAudioAggregateDeviceNameKey),
                    &*ns(kAudioAggregateDeviceUIDKey),
                    &*ns(kAudioAggregateDeviceIsPrivateKey),
                    &*ns(kAudioAggregateDeviceIsStackedKey),
                    &*ns(kAudioAggregateDeviceTapAutoStartKey),
                    &*ns(kAudioAggregateDeviceTapListKey),
                ],
                &[
                    Retained::into_super(NSString::from_str("whisp app audio")),
                    Retained::into_super(device_uid),
                    yes(),
                    no(),
                    yes(),
                    Retained::into_super(taps),
                ],
            );
            // NSDictionary is toll-free bridged to CFDictionary.
            let cf: &CFDictionary = &*(Retained::as_ptr(&description) as *const CFDictionary);
            let mut aggregate_id: AudioObjectID = 0;
            if let Err(e) = status(
                "creating the capture device",
                AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut aggregate_id)),
            ) {
                AudioHardwareDestroyProcessTap(tap_id);
                return Err(e);
            }

            let sink = buffer.clone();
            let block = RcBlock::new(
                move |_now: NonNull<AudioTimeStamp>,
                      input: NonNull<AudioBufferList>,
                      _in_time: NonNull<AudioTimeStamp>,
                      _output: NonNull<AudioBufferList>,
                      _out_time: NonNull<AudioTimeStamp>| {
                    copy_input(input, channels, &sink);
                },
            );
            let block: RcBlock<
                dyn Fn(
                    NonNull<AudioTimeStamp>,
                    NonNull<AudioBufferList>,
                    NonNull<AudioTimeStamp>,
                    NonNull<AudioBufferList>,
                    NonNull<AudioTimeStamp>,
                ),
            > = block;
            let mut io_proc: AudioDeviceIOProcID = None;
            if let Err(e) = status(
                "attaching to the capture device",
                AudioDeviceCreateIOProcIDWithBlock(
                    NonNull::from(&mut io_proc),
                    aggregate_id,
                    None,
                    RcBlock::as_ptr(&block),
                ),
            ) {
                AudioHardwareDestroyAggregateDevice(aggregate_id);
                AudioHardwareDestroyProcessTap(tap_id);
                return Err(e);
            }
            if let Err(e) = status("starting app audio capture", AudioDeviceStart(aggregate_id, io_proc)) {
                AudioDeviceDestroyIOProcID(aggregate_id, io_proc);
                AudioHardwareDestroyAggregateDevice(aggregate_id);
                AudioHardwareDestroyProcessTap(tap_id);
                return Err(e);
            }
            log::info!("app audio tap running: {rate} Hz, {channels} channel(s)");
            Ok(Self { buffer, tap_id, aggregate_id, io_proc, _block: block })
        }
    }
}

impl Drop for AppAudioTap {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.aggregate_id, self.io_proc);
            AudioDeviceDestroyIOProcID(self.aggregate_id, self.io_proc);
            AudioHardwareDestroyAggregateDevice(self.aggregate_id);
            AudioHardwareDestroyProcessTap(self.tap_id);
        }
    }
}

unsafe fn tap_format(tap_id: AudioObjectID) -> Result<AudioStreamBasicDescription> {
    let mut addr = AudioObjectPropertyAddress {
        mSelector: kAudioTapPropertyFormat,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut asbd: AudioStreamBasicDescription = std::mem::zeroed();
    let mut size = size_of::<AudioStreamBasicDescription>() as u32;
    status(
        "reading the app audio format",
        AudioObjectGetPropertyData(
            tap_id,
            NonNull::from(&mut addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut asbd).cast::<c_void>(),
        ),
    )?;
    if asbd.mBitsPerChannel != 32 || asbd.mSampleRate <= 0.0 {
        bail!("unexpected app audio format: {} bits at {} Hz", asbd.mBitsPerChannel, asbd.mSampleRate);
    }
    Ok(asbd)
}

/// Copies float samples out of the IO callback's buffer list, mixing channels to mono.
fn copy_input(list: NonNull<AudioBufferList>, channels: usize, sink: &SharedBuffer) {
    unsafe {
        let list = list.as_ref();
        let first = list.mBuffers.as_ptr();
        let count = list.mNumberBuffers as usize;
        if count == 0 {
            return;
        }
        let buffers: &[AudioBuffer] = std::slice::from_raw_parts(first, count);
        if count == 1 {
            let b = &buffers[0];
            if b.mData.is_null() {
                return;
            }
            let ch = (b.mNumberChannels as usize).max(1).min(channels.max(1));
            let samples = std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4);
            if ch == 1 {
                sink.push(samples);
            } else {
                let mono: Vec<f32> = samples.chunks(ch).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect();
                sink.push(&mono);
            }
        } else {
            // Non-interleaved: one buffer per channel.
            let frames = buffers[0].mDataByteSize as usize / 4;
            let mut mono = vec![0f32; frames];
            let mut used = 0;
            for b in buffers {
                if b.mData.is_null() {
                    continue;
                }
                let s = std::slice::from_raw_parts(b.mData as *const f32, (b.mDataByteSize as usize / 4).min(frames));
                for (m, v) in mono.iter_mut().zip(s) {
                    *m += *v;
                }
                used += 1;
            }
            if used > 0 {
                mono.iter_mut().for_each(|m| *m /= used as f32);
                sink.push(&mono);
            }
        }
    }
}
