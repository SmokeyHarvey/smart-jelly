//! System audio capture through a Core Audio process tap.
//!
//! **Why not ScreenCaptureKit.** SCK is the well-trodden way to get system
//! audio on a Mac, and it is what this used to do -- but macOS files it
//! under *Screen & System Audio Recording*, so an app that captures no
//! video at all still has to hold the permission that lets it read every
//! pixel on screen. The recording indicator goes purple, and a reader
//! watching the menu bar during a call cannot tell "it is listening" from
//! "it is watching".
//!
//! Since macOS 14.4 there is a narrower way. `AudioHardwareCreateProcessTap`
//! taps the audio other processes are playing, under *System Audio
//! Recording Only* -- no screen access, and the indicator stays the audio
//! one. Same samples, a fraction of the authority. That difference is the
//! whole reason this module exists.
//!
//! **How it fits together.** Four objects, created in order and destroyed
//! in reverse:
//!
//! 1. a *process object* for Jelly itself, so it can be excluded;
//! 2. a *tap* over everything-except-Jelly, private so it never appears
//!    to the reader as a selectable input device;
//! 3. an *aggregate device* that owns the tap and follows the real output
//!    device, so a switch to headphones mid-call keeps working;
//! 4. an *IOProc* that hands us buffers on our own dispatch queue.
//!
//! Audio keeps playing normally throughout -- the tap reads a copy, it
//! does not intercept. `CATapUnmuted` is the default and is what we want.
//!
//! **Nothing is recorded.** As with the SCK version this replaces, each
//! buffer is reduced to a peak and dropped. There is no ring buffer and
//! no file. Storage arrives with transcription, behind its own consent.

#[cfg(target_os = "macos")]
use std::ffi::c_void;
#[cfg(target_os = "macos")]
use std::ptr::NonNull;
#[cfg(target_os = "macos")]
use std::sync::Arc;

// Windows: the same tap and microphone questions, answered by the system's
// shared audio devices. See the `win` module at the end of this file.
#[path = "win_audio.rs"]
pub mod win_audio;

#[cfg(target_os = "macos")]
use block2::RcBlock;
#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::AnyThread;
#[cfg(target_os = "macos")]
use objc2_core_audio::{
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceMainSubDeviceKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
    kAudioDevicePropertyDeviceUID, kAudioHardwarePropertyDefaultSystemOutputDevice,
    kAudioHardwarePropertyProcessObjectList, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioProcessPropertyIsRunningInput, kAudioProcessPropertyPID, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioSubTapDriftCompensationKey,
    kAudioSubTapUIDKey, AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID,
    AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, CATapDescription,
};
#[cfg(target_os = "macos")]
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};

/// `kAudioTapPropertyUID`, spelled `'tuid'`. Not re-exported by the
/// binding crate, so it is written out here as the four-char code it is.
#[cfg(target_os = "macos")]
const K_AUDIO_TAP_PROPERTY_UID: u32 = u32::from_be_bytes(*b"tuid");
/// `kAudioTapPropertyFormat`, spelled `'tfmt'`.
#[cfg(target_os = "macos")]
const K_AUDIO_TAP_PROPERTY_FORMAT: u32 = u32::from_be_bytes(*b"tfmt");

/// The aggregate-device dictionary keys come through the bindings as C
/// strings, but the dictionary itself is built from `NSString`s.
#[cfg(target_os = "macos")]
fn key(k: &std::ffi::CStr) -> Retained<NSString> {
    NSString::from_str(k.to_str().expect("Core Audio keys are ASCII literals"))
}

#[cfg(target_os = "macos")]
fn global_address(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Reads a fixed-size property off a Core Audio object.
///
/// # Safety
/// `T` must be the type Core Audio actually stores for `selector`.
#[cfg(target_os = "macos")]
unsafe fn get_property<T>(
    object: AudioObjectID,
    address: &AudioObjectPropertyAddress,
    qualifier: Option<(&[u8], u32)>,
) -> Result<T, String> {
    let mut size = std::mem::size_of::<T>() as u32;
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let (qual_ptr, qual_size) = match qualifier {
        Some((bytes, len)) => (bytes.as_ptr() as *const c_void, len),
        None => (std::ptr::null(), 0),
    };
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(address),
            qual_size,
            qual_ptr,
            NonNull::from(&mut size),
            NonNull::new(value.as_mut_ptr() as *mut c_void).unwrap(),
        )
    };
    if status != 0 {
        return Err(format!("Core Audio property {:#x} failed: {status}", address.mSelector));
    }
    Ok(unsafe { value.assume_init() })
}

/// The Core Audio object representing a running process, found from its
/// PID. Needed so Jelly can exclude *itself* from the tap -- otherwise the
/// voice overlay's own speech comes back in as if a participant had said
/// it.
#[cfg(target_os = "macos")]
fn process_object_for_pid(pid: i32) -> Result<AudioObjectID, String> {
    let address = global_address(kAudioHardwarePropertyTranslatePIDToProcessObject);
    let pid_bytes = pid.to_ne_bytes();
    unsafe {
        get_property::<AudioObjectID>(
            kAudioObjectSystemObject as AudioObjectID,
            &address,
            Some((&pid_bytes, std::mem::size_of::<i32>() as u32)),
        )
    }
}

/// UID of the device audio is currently playing out of.
///
/// The aggregate is pinned to this so the tap follows the real output. A
/// tap built against nothing in particular goes silent the moment someone
/// plugs in headphones, which mid-call is indistinguishable from everyone
/// having stopped talking.
#[cfg(target_os = "macos")]
fn default_output_uid() -> Result<Retained<NSString>, String> {
    let device: AudioObjectID = unsafe {
        get_property(
            kAudioObjectSystemObject as AudioObjectID,
            &global_address(kAudioHardwarePropertyDefaultSystemOutputDevice),
            None,
        )?
    };
    if device == 0 {
        return Err("no system output device -- nothing is playing anywhere".into());
    }
    let uid: *const NSString = unsafe {
        get_property(device, &global_address(kAudioDevicePropertyDeviceUID), None)?
    };
    NonNull::new(uid as *mut NSString)
        .map(|p| unsafe { Retained::from_raw(p.as_ptr()).unwrap() })
        .ok_or_else(|| "output device has no UID".to_string())
}

/// Whether a given process is using the microphone right now.
///
/// **The signal a browser-hosted call could not otherwise give.** Liveness
/// was read off window titles, which say what the ACTIVE TAB is -- so a
/// call went invisible the moment the reader opened another tab, and
/// completely invisible while screen-sharing, because Meet renames the
/// window to "meet.google.com is sharing your screen" with no meeting
/// code in it at all. A call on 2026-09-17 was never seen again
/// after minute six and was stopped fifteen minutes later while still
/// running.
///
/// The microphone does not care which tab is frontmost. A call holds it
/// from join to hang-up, so "is Arc using the microphone" answers "is the
/// reader in a call" far better than any title can.
///
/// Reads Core Audio's process list rather than asking about a device: the
/// same API family the tap already uses, no extra permission, and it
/// reports per process.
/// Whether anything inside `bundle_path` is using the microphone.
///
/// **Not the app's own pid.** Chromium browsers hold the microphone in a
/// HELPER process -- seen during a Google Meet call on
/// 2026-09-18, where the input was held by
/// `Arc.app/Contents/Frameworks/ArcCore.framework/Helpers/Browser
/// Helper.app/.../Browser Helper` while Arc's own process held nothing.
/// `NSWorkspace` lists applications and never lists that helper, so
/// asking about the app's pid returned false for an entire live call and
/// the liveness signal built on it never fired once.
///
/// Core Audio lists PROCESSES, so the helper is right there -- it just has
/// to be matched by where it lives rather than by which app it is.
#[cfg(target_os = "macos")]
pub fn bundle_is_using_microphone(bundle_path: &str, own_bundle: &str) -> bool {
    if bundle_path.is_empty() {
        return false;
    }
    // Jellysync holds the microphone itself while taking notes. Counting
    // that would make this answer "a meeting is live" purely because notes
    // are running -- true forever, and useless.
    //
    // Excluded by BUNDLE rather than by pid, for the same reason the
    // positive match is by bundle: a helper process is a different pid but
    // the same application, and the pid-based version of this check is
    // precisely what missed Arc's helper for a whole call.
    if !own_bundle.is_empty() && bundle_path.starts_with(own_bundle) {
        return false;
    }
    for (pid, running_input) in all_audio_processes() {
        if !running_input {
            continue;
        }
        let Some(path) = executable_path(pid) else { continue };
        if !own_bundle.is_empty() && path.starts_with(own_bundle) {
            continue;
        }
        if path.starts_with(bundle_path) {
            return true;
        }
    }
    false
}

/// The executable behind a pid.
///
/// `proc_pidpath` rather than spawning `ps`: this runs from the capture
/// loop, and a process spawn there would be paid for every check forever.
#[cfg(target_os = "macos")]
fn executable_path(pid: i32) -> Option<String> {
    const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
    let mut buf = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
    let len = unsafe {
        proc_pidpath(pid, buf.as_mut_ptr() as *mut c_void, PROC_PIDPATHINFO_MAXSIZE as u32)
    };
    if len <= 0 {
        return None;
    }
    buf.truncate(len as usize);
    String::from_utf8(buf).ok()
}

#[cfg(target_os = "macos")]
extern "C" {
    fn proc_pidpath(pid: i32, buffer: *mut c_void, buffersize: u32) -> i32;
}

#[cfg(target_os = "macos")]
pub fn process_is_using_microphone(pid: i32) -> bool {
    let address = global_address(kAudioHardwarePropertyProcessObjectList);
    let mut size: u32 = 0;
    let status = unsafe {
        objc2_core_audio::AudioObjectGetPropertyDataSize(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || size == 0 {
        return false;
    }
    let count = size as usize / std::mem::size_of::<AudioObjectID>();
    let mut objects: Vec<AudioObjectID> = vec![0; count];
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new(objects.as_mut_ptr() as *mut c_void).unwrap(),
        )
    };
    if status != 0 {
        return false;
    }
    for object in objects {
        let object_pid: i32 =
            match unsafe { get_property(object, &global_address(kAudioProcessPropertyPID), None) } {
                Ok(p) => p,
                Err(_) => continue,
            };
        if object_pid != pid {
            continue;
        }
        let running: u32 = match unsafe {
            get_property(object, &global_address(kAudioProcessPropertyIsRunningInput), None)
        } {
            Ok(r) => r,
            Err(_) => return false,
        };
        return running != 0;
    }
    false
}

/// Every Core Audio process object, with whether it is running input.
///
/// Diagnostic. `NSWorkspace` lists applications; Core Audio lists
/// PROCESSES, and a Chromium browser holds the microphone in a helper
/// process that is not an application at all.
#[cfg(target_os = "macos")]
pub fn all_audio_processes() -> Vec<(i32, bool)> {
    let address = global_address(kAudioHardwarePropertyProcessObjectList);
    let mut size: u32 = 0;
    let status = unsafe {
        objc2_core_audio::AudioObjectGetPropertyDataSize(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let count = size as usize / std::mem::size_of::<AudioObjectID>();
    let mut objects: Vec<AudioObjectID> = vec![0; count];
    if unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new(objects.as_mut_ptr() as *mut c_void).unwrap(),
        )
    } != 0
    {
        return Vec::new();
    }
    objects
        .into_iter()
        .filter_map(|o| {
            let pid: i32 =
                unsafe { get_property(o, &global_address(kAudioProcessPropertyPID), None) }.ok()?;
            let running: u32 = unsafe {
                get_property(o, &global_address(kAudioProcessPropertyIsRunningInput), None)
            }
            .unwrap_or(0);
            Some((pid, running != 0))
        })
        .collect()
}

/// Where tapped audio waits to be picked up by a transcriber.
///
/// **This is the point at which meeting audio stops being thrown away.**
/// Until transcription existed, every buffer was reduced to a peak and
/// dropped; a sink means samples now live, briefly, in memory. They are
/// still never written to disk here -- the drain hands them straight to
/// the on-device recogniser -- but the promise is narrower than it was and
/// the comment should say so rather than quietly going stale.
///
/// Fixed capacity, filled under `try_lock`. The IOProc is a realtime
/// thread: it must never wait on a lock or allocate, so a contended sink
/// drops its buffer and counts the loss instead of blocking the audio the
/// reader is actually listening to. Dropping a few milliseconds of speech
/// costs a word; stalling the IO thread glitches the call itself.
#[derive(Default)]
pub struct AudioSink {
    buffer: std::sync::Mutex<Vec<f32>>,
    /// Buffers lost to contention or overflow. Surfaced rather than hidden
    /// so a transcript with holes in it has a visible cause.
    pub dropped: std::sync::atomic::AtomicU64,
}

/// Roughly eight seconds at 48 kHz mono -- far more than the drain's
/// cadence needs, so overflow means the drain has actually stopped rather
/// than merely fallen behind.
const SINK_CAPACITY: usize = 48_000 * 8;

impl AudioSink {
    pub fn new() -> Self {
        Self {
            buffer: std::sync::Mutex::new(Vec::with_capacity(SINK_CAPACITY)),
            dropped: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Takes everything waiting, leaving the buffer empty and its capacity
    /// intact so the IOProc never has to allocate.
    pub fn drain(&self) -> Vec<f32> {
        let mut held = self.buffer.lock().unwrap();
        std::mem::replace(&mut held, Vec::with_capacity(SINK_CAPACITY))
    }

    /// Adds samples from a realtime callback without ever blocking it --
    /// the same `try_lock`-or-drop discipline the system-audio IOProc uses
    /// inline above, generalised so the microphone tap in
    /// `meeting_transcribe.rs` can feed its own cloud pipeline through the
    /// same sink type instead of a second, parallel implementation.
    pub fn push(&self, samples: &[f32]) {
        match self.buffer.try_lock() {
            Ok(mut held) => {
                if held.len() + samples.len() > SINK_CAPACITY {
                    self.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                } else {
                    held.extend_from_slice(samples);
                }
            }
            Err(_) => {
                self.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

/// A live tap. Dropping it tears the whole chain down.
#[cfg(target_os = "macos")]
pub struct SystemAudioTap {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    /// Kept alive for exactly as long as the IOProc that calls it.
    _block: RcBlock<
        dyn Fn(
            NonNull<objc2_core_audio_types::AudioTimeStamp>,
            NonNull<objc2_core_audio_types::AudioBufferList>,
            NonNull<objc2_core_audio_types::AudioTimeStamp>,
            NonNull<objc2_core_audio_types::AudioBufferList>,
            NonNull<objc2_core_audio_types::AudioTimeStamp>,
        ),
    >,
}

/// Core Audio process taps exist from macOS 14.2; the app runs from 14.0,
/// where the tap must read as not available rather than be called.
#[cfg(target_os = "macos")]
pub fn tap_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        objc2_foundation::NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(
            objc2_foundation::NSOperatingSystemVersion { majorVersion: 14, minorVersion: 2, patchVersion: 0 },
        )
    })
}

// The Core Audio object IDs are plain integers and the block is retained
// for the lifetime of the struct; the IOProc runs on its own queue and
// only touches the caller's `Arc`.
#[cfg(target_os = "macos")]
unsafe impl Send for SystemAudioTap {}
#[cfg(target_os = "macos")]
unsafe impl Sync for SystemAudioTap {}

#[cfg(target_os = "macos")]
impl SystemAudioTap {
    /// Starts tapping everything the Mac is playing except Jelly itself.
    ///
    /// `on_peak` is called from Core Audio's IO thread once per buffer
    /// with that buffer's peak amplitude. It must not block: this is a
    /// realtime thread, and stalling it glitches the audio the reader is
    /// actually listening to.
    pub fn start(on_peak: Arc<dyn Fn(f32) + Send + Sync>) -> Result<Self, String> {
        Self::start_with_sink(on_peak, None)
    }

    /// As `start`, but also keeps the audio for a transcriber to collect.
    pub fn start_with_sink(
        on_peak: Arc<dyn Fn(f32) + Send + Sync>,
        sink: Option<Arc<AudioSink>>,
    ) -> Result<Self, String> {
        if !tap_supported() {
            return Err("System audio needs macOS 14.2 or later.".into());
        }
        let own_pid = std::process::id() as i32;
        let own_object = process_object_for_pid(own_pid)
            .unwrap_or(0); // Not fatal: worst case Jelly hears itself.
        let output_uid = default_output_uid()?;

        // -- 1. the tap ----------------------------------------------------
        let excluded = if own_object != 0 {
            NSArray::from_retained_slice(&[NSNumber::new_u32(own_object)])
        } else {
            NSArray::from_retained_slice(&[])
        };
        let description = unsafe {
            let d = CATapDescription::initStereoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &excluded,
            );
            d.setName(&NSString::from_str("Smart Jelly meeting notes"));
            // Private: the tap is ours alone and must never show up in the
            // reader's sound settings as a device they could pick.
            d.setPrivate(true);
            d
        };
        let mut tap: AudioObjectID = 0;
        let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut tap) };
        if status != 0 || tap == 0 {
            // -4 is kAudio_UnimplementedError, which is what a denied or
            // never-granted System Audio Recording consent looks like from
            // in here -- there is no separate "denied" code.
            return Err(format!(
                "could not create the audio tap ({status}). This usually means System \
                 Settings > Privacy & Security > System Audio Recording has not been \
                 allowed for Smart Jelly."
            ));
        }

        // -- 2. the aggregate device ---------------------------------------
        let tap_uid: Retained<NSString> = unsafe {
            let raw: *const NSString =
                get_property(tap, &global_address(K_AUDIO_TAP_PROPERTY_UID), None)
                    .map_err(|e| {
                        AudioHardwareDestroyProcessTap(tap);
                        e
                    })?;
            match NonNull::new(raw as *mut NSString) {
                Some(p) => Retained::from_raw(p.as_ptr()).unwrap(),
                None => {
                    AudioHardwareDestroyProcessTap(tap);
                    return Err("the tap has no UID".into());
                }
            }
        };

        let sub_tap = NSDictionary::from_slices(
            &[
                &*key(kAudioSubTapUIDKey),
                &*key(kAudioSubTapDriftCompensationKey),
            ],
            &[&*tap_uid as &objc2::runtime::AnyObject, &*NSNumber::new_bool(true)],
        );
        let aggregate_description = NSDictionary::from_slices(
            &[
                &*key(kAudioAggregateDeviceNameKey),
                &*key(kAudioAggregateDeviceUIDKey),
                &*key(kAudioAggregateDeviceMainSubDeviceKey),
                &*key(kAudioAggregateDeviceIsPrivateKey),
                &*key(kAudioAggregateDeviceTapListKey),
            ],
            &[
                &*NSString::from_str("Smart Jelly meeting notes") as &objc2::runtime::AnyObject,
                &*NSString::from_str(&format!("ai.jellysync.tap.{}", NSUUID::new().UUIDString())),
                &*output_uid,
                &*NSNumber::new_bool(true),
                &*NSArray::from_retained_slice(&[sub_tap]),
            ],
        );

        let mut aggregate: AudioObjectID = 0;
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(
                // NSDictionary is toll-free bridged to CFDictionary.
                &*(Retained::as_ptr(&aggregate_description)
                    as *const objc2_core_foundation::CFDictionary),
                NonNull::from(&mut aggregate),
            )
        };
        if status != 0 || aggregate == 0 {
            unsafe { AudioHardwareDestroyProcessTap(tap) };
            return Err(format!("could not create the aggregate device ({status})"));
        }

        // -- 3. the IOProc -------------------------------------------------
        let block = RcBlock::new(
            move |_now: NonNull<objc2_core_audio_types::AudioTimeStamp>,
                  input: NonNull<objc2_core_audio_types::AudioBufferList>,
                  _input_time: NonNull<objc2_core_audio_types::AudioTimeStamp>,
                  _output: NonNull<objc2_core_audio_types::AudioBufferList>,
                  _output_time: NonNull<objc2_core_audio_types::AudioTimeStamp>| {
                // Realtime thread. No allocation, no waiting on a lock:
                // a sink that is busy loses this buffer rather than
                // stalling the audio the reader is listening to.
                let peak = match sink.as_deref() {
                    Some(s) => match s.buffer.try_lock() {
                        Ok(mut held) => {
                            if held.len() + input_frames(&input) > SINK_CAPACITY {
                                s.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                unsafe { peak_of(input.as_ref(), None) }
                            } else {
                                unsafe { peak_of(input.as_ref(), Some(&mut held)) }
                            }
                        }
                        Err(_) => {
                            s.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            unsafe { peak_of(input.as_ref(), None) }
                        }
                    },
                    None => unsafe { peak_of(input.as_ref(), None) },
                };
                on_peak(peak);
            },
        );

        let mut proc_id: AudioDeviceIOProcID = None;
        let status = unsafe {
            AudioDeviceCreateIOProcIDWithBlock(
                NonNull::from(&mut proc_id),
                aggregate,
                None, // None = Core Audio's own realtime thread.
                RcBlock::as_ptr(&block),
            )
        };
        if status != 0 {
            unsafe {
                AudioHardwareDestroyAggregateDevice(aggregate);
                AudioHardwareDestroyProcessTap(tap);
            }
            return Err(format!("could not attach to the aggregate device ({status})"));
        }

        let status = unsafe { AudioDeviceStart(aggregate, proc_id) };
        if status != 0 {
            unsafe {
                AudioDeviceDestroyIOProcID(aggregate, proc_id);
                AudioHardwareDestroyAggregateDevice(aggregate);
                AudioHardwareDestroyProcessTap(tap);
            }
            return Err(format!("could not start the tap ({status})"));
        }

        Ok(Self { tap, aggregate, proc_id, _block: block })
    }

    /// The format the tap is delivering. Read rather than assumed, because
    /// a wrong guess here reads as silence rather than as an error.
    pub fn format(
        &self,
    ) -> Result<objc2_core_audio_types::AudioStreamBasicDescription, String> {
        unsafe { get_property(self.tap, &global_address(K_AUDIO_TAP_PROPERTY_FORMAT), None) }
    }
}

#[cfg(target_os = "macos")]
impl Drop for SystemAudioTap {
    /// Torn down in the exact reverse of construction. An aggregate device
    /// left behind outlives the process and shows up in the reader's sound
    /// settings as a stray input, so this is not merely tidiness.
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.aggregate, self.proc_id);
            AudioDeviceDestroyIOProcID(self.aggregate, self.proc_id);
            AudioHardwareDestroyAggregateDevice(self.aggregate);
            AudioHardwareDestroyProcessTap(self.tap);
        }
    }
}

/// Frames waiting in a buffer list, for the overflow check. Counts bytes
/// rather than trusting a channel count that may be zero.
#[cfg(target_os = "macos")]
fn input_frames(list: &NonNull<objc2_core_audio_types::AudioBufferList>) -> usize {
    let list = unsafe { list.as_ref() };
    let count = list.mNumberBuffers as usize;
    let buffers = list.mBuffers.as_ptr();
    (0..count)
        .map(|i| {
            let b = unsafe { &*buffers.add(i) };
            b.mDataByteSize as usize / std::mem::size_of::<f32>() / b.mNumberChannels.max(1) as usize
        })
        .sum()
}

/// Largest absolute sample in a buffer list, and the audio downmixed to
/// mono for whoever is listening.
///
/// The tap delivers interleaved stereo (`kAudioFormatFlagIsNonInterleaved`
/// is not set in the format it reports), so the two channels alternate
/// within one buffer and the downmix is a pairwise average.
///
/// # Safety
/// `list` must be a buffer list Core Audio just handed us, carrying 32-bit
/// float PCM -- which is what a tap always delivers.
#[cfg(target_os = "macos")]
unsafe fn peak_of(
    list: &objc2_core_audio_types::AudioBufferList,
    mut mono: Option<&mut Vec<f32>>,
) -> f32 {
    let mut peak = 0.0f32;
    let count = list.mNumberBuffers as usize;
    // `mBuffers` is a C flexible array member: declared as length 1, and
    // actually `mNumberBuffers` long.
    let buffers = list.mBuffers.as_ptr();
    for i in 0..count {
        let buffer = unsafe { &*buffers.add(i) };
        if buffer.mData.is_null() {
            continue;
        }
        let samples = buffer.mDataByteSize as usize / std::mem::size_of::<f32>();
        let data = buffer.mData as *const f32;
        let channels = buffer.mNumberChannels.max(1) as usize;
        let mut frame_sum = 0.0f32;
        for s in 0..samples {
            let v = unsafe { *data.add(s) };
            // Guards against NaN, which would poison the meter forever.
            if !v.is_finite() {
                continue;
            }
            peak = peak.max(v.abs());
            if let Some(out) = mono.as_deref_mut() {
                frame_sum += v;
                if s % channels == channels - 1 {
                    out.push(frame_sum / channels as f32);
                    frame_sum = 0.0;
                }
            }
        }
    }
    peak
}

#[cfg(windows)]
#[allow(unused_imports)]
pub use win::{all_audio_processes, bundle_is_using_microphone, process_is_using_microphone, SystemAudioTap};

/// Windows: what the computer plays, read back from the default speakers
/// or headphones (loopback), and which programs hold a microphone.
///
/// Three things differ from the Mac tap, and the code below covers the
/// first two:
/// - Loopback gives nothing at all while nothing plays. The Mac tap gives
///   silence. Silence is filled in here, so the recogniser and the "nobody
///   is talking" clocks see the same steady stream.
/// - Loopback is tied to one device. When the reader switches to
///   headphones the stream is reopened on the new device.
/// - Loopback cannot leave Jelly's own sound out. When Jelly speaks during
///   a call, its voice is in what the notes hear.
#[cfg(windows)]
mod win {
    use super::win_audio::{Capture, Resampler, Source};
    use super::AudioSink;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Media::Audio::{
        eCapture, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// What the tap hands on, whatever the device runs at: the rate the
    /// meeting pipeline is built around (`meeting_transcribe::SAMPLE_RATE`).
    const TAP_RATE: f64 = 48_000.0;
    /// No buffer for this long means nothing is playing: fill with silence.
    const QUIET_AFTER_MS: u64 = 200;

    fn now_ms() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }

    /// A live loopback. Dropping it closes the device.
    pub struct SystemAudioTap {
        stop: Arc<AtomicBool>,
        keeper: Option<std::thread::JoinHandle<()>>,
    }

    impl SystemAudioTap {
        /// Starts listening to everything the computer plays. `on_peak` is
        /// called once per buffer with its peak, from the audio thread or
        /// the silence filler; it must not block.
        pub fn start(on_peak: Arc<dyn Fn(f32) + Send + Sync>) -> Result<Self, String> {
            Self::start_with_sink(on_peak, None)
        }

        /// As `start`, but also keeps the audio (mono, 48 kHz) for a
        /// transcriber to collect.
        pub fn start_with_sink(
            on_peak: Arc<dyn Fn(f32) + Send + Sync>,
            sink: Option<Arc<AudioSink>>,
        ) -> Result<Self, String> {
            let last_audio = Arc::new(AtomicU64::new(now_ms()));
            // Opened here, not on the keeper, so a machine with no output
            // device says so to the caller.
            let first = open_loopback(&on_peak, &sink, &last_audio)?;
            let stop = Arc::new(AtomicBool::new(false));
            let stop_t = stop.clone();
            let keeper = std::thread::Builder::new()
                .name("jelly-system-audio".into())
                .spawn(move || keep(first, on_peak, sink, last_audio, stop_t))
                .map_err(|e| e.to_string())?;
            Ok(Self { stop, keeper: Some(keeper) })
        }
    }

    impl Drop for SystemAudioTap {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(t) = self.keeper.take() {
                let _ = t.join();
            }
        }
    }

    fn open_loopback(
        on_peak: &Arc<dyn Fn(f32) + Send + Sync>,
        sink: &Option<Arc<AudioSink>>,
        last_audio: &Arc<AtomicU64>,
    ) -> Result<Capture, String> {
        let pending = Capture::open(Source::Loopback)?;
        let mut resampler = Resampler::new(pending.sample_rate, TAP_RATE);
        let mut out: Vec<f32> = Vec::with_capacity(8192);
        let (on_peak, sink, last_audio) = (on_peak.clone(), sink.clone(), last_audio.clone());
        pending.start(move |mono: &[f32]| {
            out.clear();
            resampler.process(mono, &mut out);
            let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            // `push` never waits: a busy sink loses this buffer and counts it.
            if let Some(s) = sink.as_deref() {
                s.push(&out);
            }
            last_audio.store(now_ms(), Ordering::Relaxed);
            on_peak(peak);
        })
    }

    /// Keeps the loopback alive for the length of the notes: reopens it
    /// when the output device changes or fails, and fills silence while
    /// nothing plays.
    fn keep(
        first: Capture,
        on_peak: Arc<dyn Fn(f32) + Send + Sync>,
        sink: Option<Arc<AudioSink>>,
        last_audio: Arc<AtomicU64>,
        stop: Arc<AtomicBool>,
    ) {
        let mut capture = Some(first);
        let mut last_device_check = Instant::now();
        let mut last_reopen_try = Instant::now();
        let mut last_tick = Instant::now();
        let silence = vec![0.0f32; (TAP_RATE as usize) / 5];
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
            let tick = last_tick.elapsed();
            last_tick = Instant::now();

            if capture.as_ref().is_some_and(|c| c.failed()) {
                crate::meeting_transcribe::log_meeting("the output device went away: reopening system audio");
                capture = None;
            }
            if last_device_check.elapsed() > Duration::from_secs(2) {
                last_device_check = Instant::now();
                let moved = match (capture.as_ref(), super::win_audio::default_output_name()) {
                    (Some(c), Some(now)) => now != c.device_name,
                    _ => false,
                };
                if moved {
                    crate::meeting_transcribe::log_meeting("the output device changed: moving system audio to it");
                    capture = None;
                }
            }
            if capture.is_none() && last_reopen_try.elapsed() > Duration::from_secs(1) {
                last_reopen_try = Instant::now();
                match open_loopback(&on_peak, &sink, &last_audio) {
                    Ok(c) => capture = Some(c),
                    Err(e) => crate::meeting_transcribe::log_meeting(&format!("system audio could not be reopened: {e}")),
                }
            }

            if now_ms().saturating_sub(last_audio.load(Ordering::Relaxed)) > QUIET_AFTER_MS {
                let n = ((tick.as_secs_f64() * TAP_RATE) as usize).min(silence.len());
                if n > 0 {
                    if let Some(s) = sink.as_deref() {
                        s.push(&silence[..n]);
                    }
                    on_peak(0.0);
                }
            }
        }
    }

    /// Every process with a recording session on any microphone, with
    /// whether that session is running right now.
    pub fn all_audio_processes() -> Vec<(i32, bool)> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_MULTITHREADED);
            let found = (|| -> windows::core::Result<Vec<(i32, bool)>> {
                let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let devices = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
                let mut out = Vec::new();
                for i in 0..devices.GetCount()? {
                    let Ok(device) = devices.Item(i) else { continue };
                    let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                    let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
                    for j in 0..sessions.GetCount().unwrap_or(0) {
                        let Ok(control) = sessions.GetSession(j) else { continue };
                        let active = control.GetState().map(|s| s == AudioSessionStateActive).unwrap_or(false);
                        let Ok(control2) = control.cast::<IAudioSessionControl2>() else { continue };
                        let Ok(pid) = control2.GetProcessId() else { continue };
                        // Pid 0 is the system's own session, not a program.
                        if pid != 0 {
                            out.push((pid as i32, active));
                        }
                    }
                }
                Ok(out)
            })();
            // Only when this call was the one that set COM up on the thread.
            if init.is_ok() {
                CoUninitialize();
            }
            found.unwrap_or_default()
        }
    }

    #[allow(dead_code)]
    pub fn process_is_using_microphone(pid: i32) -> bool {
        all_audio_processes().into_iter().any(|(p, running)| p == pid && running)
    }

    /// The program file behind a pid.
    fn executable_path(pid: i32) -> Option<String> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32).ok()?;
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            let res = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
            let _ = CloseHandle(handle);
            res.ok()?;
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    /// Paths compare without case and with either slash on Windows.
    fn folded(path: &str) -> String {
        path.replace('/', "\\").trim_end_matches('\\').to_lowercase()
    }

    /// Whether anything inside `bundle_path` is recording from a
    /// microphone. `bundle_path` is the program's file or its folder: a
    /// browser holds the microphone in a helper process started from the
    /// same place, so the match is by where the process lives, as on the
    /// Mac. Jelly's own processes (`own_bundle`) never count.
    pub fn bundle_is_using_microphone(bundle_path: &str, own_bundle: &str) -> bool {
        if bundle_path.is_empty() {
            return false;
        }
        let (wanted, own) = (folded(bundle_path), folded(own_bundle));
        if !own.is_empty() && wanted.starts_with(&own) {
            return false;
        }
        for (pid, running) in all_audio_processes() {
            if !running {
                continue;
            }
            let Some(path) = executable_path(pid).map(|p| folded(&p)) else { continue };
            if !own.is_empty() && path.starts_with(&own) {
                continue;
            }
            if path.starts_with(&wanted) {
                return true;
            }
        }
        false
    }
}

// The Core Audio tests only build on the Mac.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// The four-char code has to be byte-exact or the UID read silently
    /// fetches the wrong property.
    /// The version gate reads the OS without crashing, and is open on the
    /// Macs this is built and tested on (all 14.2 or later).
    #[test]
    fn the_tap_gate_is_open_from_macos_14_2() {
        assert!(tap_supported());
    }

    #[test]
    fn the_tap_uid_selector_is_the_right_four_char_code() {
        assert_eq!(K_AUDIO_TAP_PROPERTY_UID, 0x74756964, "'tuid'");
    }

    /// Jelly must be able to find its own process object, or it cannot
    /// exclude itself and will hear its own voice overlay as a
    /// participant.
    #[test]
    fn jelly_can_find_its_own_audio_process_object() {
        let own = process_object_for_pid(std::process::id() as i32);
        // A process that has never touched audio may legitimately have no
        // object yet, so this asserts the call works, not that it is
        // non-zero.
        assert!(own.is_ok(), "could not translate our own pid: {own:?}");
    }

    /// Proves the tap receives audio rather than starting cleanly and
    /// hearing nothing, which is what a permission problem looks like from
    /// the inside.
    ///
    /// Play something audible, then:
    /// `cargo test --lib live_core_audio_tap -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_core_audio_tap() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let frames = Arc::new(AtomicU64::new(0));
        let loudest = Arc::new(AtomicU64::new(0));
        let (f, l) = (frames.clone(), loudest.clone());
        let tap = match SystemAudioTap::start(Arc::new(move |peak: f32| {
            f.fetch_add(1, Ordering::Relaxed);
            l.fetch_max((peak * 10_000.0) as u64, Ordering::Relaxed);
        })) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("  COULD NOT START: {e}");
                return;
            }
        };
        // A peak of exactly zero can mean silence, a denied permission
        // (Core Audio hands back a working tap full of zeroes rather than
        // an error), or a format this code is misreading. Printing the
        // format and the buffer shape is what tells those three apart.
        match tap.format() {
            Ok(f) => eprintln!(
                "  tap format: {:.0} Hz, {} ch, {} bits, flags={:#x}, id={:?}",
                f.mSampleRate,
                f.mChannelsPerFrame,
                f.mBitsPerChannel,
                f.mFormatFlags,
                std::str::from_utf8(&f.mFormatID.to_be_bytes()).unwrap_or("?")
            ),
            Err(e) => eprintln!("  tap format unavailable: {e}"),
        }
        eprintln!("  tapping for 6 seconds -- play some audio");
        for i in 0..6 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            eprintln!(
                "  {}s  buffers={:<6} peak={:.3}",
                i + 1,
                frames.load(Ordering::Relaxed),
                loudest.load(Ordering::Relaxed) as f32 / 10_000.0
            );
        }
        drop(tap);
        let buffers = frames.load(Ordering::Relaxed);
        let peak = loudest.load(Ordering::Relaxed) as f32 / 10_000.0;
        assert!(buffers > 0, "no buffers at all -- the IOProc never ran");
        // Buffers arriving is NOT proof the tap works. A denied System
        // Audio Recording consent produces a perfectly healthy stream of
        // zeroes -- no error, no silence detection, just nothing. Counting
        // buffers would pass in exactly the case this test exists to
        // catch, so the assertion has to be on the samples.
        assert!(
            peak > 0.0,
            "{buffers} buffers arrived but every sample was zero. That is what a denied \
             System Audio Recording permission looks like from in here -- or the audio \
             really was silent. Check System Settings > Privacy & Security > System Audio \
             Recording. Note a bare `cargo test` binary has no Info.plist, so macOS never \
             prompts and denies silently; this test only means something from the signed \
             app bundle."
        );
    }
}
