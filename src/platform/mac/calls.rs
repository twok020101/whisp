//! Call detection the way OpenWhispr's `macos-mic-listener` does it: CoreAudio keeps one
//! "process object" per process that uses audio, and says whether it is taking microphone
//! input or playing sound. `crate::calls` decides from that whether a call is on. Nothing is
//! recorded to find out, and only a browser using the microphone has its window titles read.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::NonNull;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use accessibility_sys::{AXUIElementCreateApplication, AXUIElementSetMessagingTimeout};
use anyhow::{bail, Result};
use objc2_core_audio::{
    kAudioHardwarePropertyProcessObjectList, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector,
};
use objc2_core_foundation::{CFRetained, CFString};

use super::probe::{as_text, copy_attr, elements, pids_named, Element};
use crate::calls::{self, AudioProcess, Browser, CallState, SeenSites};

fn address(selector: AudioObjectPropertySelector) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

fn process_objects() -> Result<Vec<AudioObjectID>> {
    let mut addr = address(kAudioHardwarePropertyProcessObjectList);
    let system = kAudioObjectSystemObject as AudioObjectID;
    let mut size: u32 = 0;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(system, NonNull::from(&mut addr), 0, std::ptr::null(), NonNull::from(&mut size))
    };
    if status != 0 {
        bail!("CoreAudio process list unavailable (status {status}); macOS 14.2 or later is needed");
    }
    let count = size as usize / size_of::<AudioObjectID>();
    let mut ids: Vec<AudioObjectID> = vec![0; count];
    if count == 0 {
        return Ok(ids);
    }
    let status = unsafe {
        AudioObjectGetPropertyData(
            system,
            NonNull::from(&mut addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new_unchecked(ids.as_mut_ptr().cast::<c_void>()),
        )
    };
    if status != 0 {
        bail!("reading the CoreAudio process list failed (status {status})");
    }
    ids.truncate(size as usize / size_of::<AudioObjectID>());
    Ok(ids)
}

fn read_u32(object: AudioObjectID, selector: AudioObjectPropertySelector) -> Option<u32> {
    let mut addr = address(selector);
    let mut value: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0).then_some(value)
}

fn read_bundle_id(object: AudioObjectID) -> Option<String> {
    let mut addr = address(kAudioProcessPropertyBundleID);
    let mut value: *const CFString = std::ptr::null();
    let mut size = size_of::<*const CFString>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&mut addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    if status != 0 {
        return None;
    }
    // The property follows the Copy rule: we own the returned string.
    let string = unsafe { CFRetained::from_raw(NonNull::new(value as *mut CFString)?) };
    Some(string.to_string())
}

/// whisp's own CoreAudio process object, to leave it out of what is recorded.
pub(crate) fn own_process_object() -> Option<AudioObjectID> {
    let mut addr = address(kAudioHardwarePropertyTranslatePIDToProcessObject);
    let pid: i32 = std::process::id() as i32;
    let mut object: AudioObjectID = 0;
    let mut size = size_of::<AudioObjectID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&mut addr),
            size_of::<i32>() as u32,
            (&pid as *const i32).cast::<c_void>(),
            NonNull::from(&mut size),
            NonNull::from(&mut object).cast(),
        )
    };
    (status == 0 && object != 0).then_some(object)
}

/// Every process CoreAudio lists, and whether it takes microphone input or plays sound.
fn audio_processes() -> Result<Vec<AudioProcess>> {
    Ok(process_objects()?
        .into_iter()
        .filter_map(|object| {
            let on = |selector| read_u32(object, selector).unwrap_or(0) != 0;
            Some(AudioProcess {
                object,
                pid: read_u32(object, kAudioProcessPropertyPID).unwrap_or(0) as i32,
                bundle_id: read_bundle_id(object)?,
                mic: on(kAudioProcessPropertyIsRunningInput),
                sound: on(kAudioProcessPropertyIsRunningOutput),
            })
        })
        .collect())
}

/// The titles of a browser's windows, nothing inside them. Empty without the Accessibility
/// permission.
fn window_titles(browser: &Browser) -> Vec<String> {
    if !super::accessibility_trusted(false) {
        return Vec::new();
    }
    let mut titles = Vec::new();
    for pid in pids_named(browser.processes) {
        let app = Element(unsafe { AXUIElementCreateApplication(pid) });
        unsafe { AXUIElementSetMessagingTimeout(app.0, 0.25) };
        titles.extend(elements(app.0, "AXWindows").iter().filter_map(|w| copy_attr(w.0, "AXTitle").as_ref().and_then(as_text)));
    }
    titles
}

/// Calls seen in browsers, shared by everyone who asks (the recorder, the agent).
static SEEN: LazyLock<Mutex<SeenSites>> = LazyLock::new(Default::default);

/// Looks at every process using audio and reports what the calling apps are doing.
pub fn call_state(apps: &[String]) -> Result<CallState> {
    let processes = audio_processes()?;
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    Ok(calls::call_state(&processes, apps, &mut seen, window_titles, Instant::now()))
}
