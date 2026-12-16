//! Call detection the way OpenWhispr's `macos-mic-listener` does it: CoreAudio keeps one
//! "process object" per process that uses audio, and says whether it is taking microphone
//! input. A calling app taking input means a call is on. No polling of window titles, no
//! Teams integration, and nothing is recorded to find out.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::NonNull;

use anyhow::{bail, Result};
use objc2_core_audio::{
    kAudioHardwarePropertyProcessObjectList, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
    kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyPID, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectPropertySelector,
};
use objc2_core_foundation::{CFRetained, CFString};

use crate::platform::CallState;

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

/// Matches a bundle ID against the configured prefixes ("com.microsoft.teams" covers
/// com.microsoft.teams2 and its helper processes).
pub(crate) fn matches_app(bundle_id: &str, apps: &[String]) -> bool {
    let id = bundle_id.to_ascii_lowercase();
    apps.iter().any(|a| !a.is_empty() && id.starts_with(&a.to_ascii_lowercase()))
}

/// Looks at every process using audio and reports what the calling apps are doing.
pub fn call_state(apps: &[String]) -> Result<CallState> {
    let mut state = CallState::default();
    for object in process_objects()? {
        let Some(bundle) = read_bundle_id(object) else { continue };
        if !matches_app(&bundle, apps) {
            continue;
        }
        if read_u32(object, kAudioProcessPropertyIsRunningInput).unwrap_or(0) != 0 {
            state.in_call = true;
        }
        state.process_objects.push(object);
        if let Some(pid) = read_u32(object, kAudioProcessPropertyPID) {
            state.pids.push(pid as i32);
        }
        if !state.bundle_ids.contains(&bundle) {
            state.bundle_ids.push(bundle);
        }
    }
    Ok(state)
}
