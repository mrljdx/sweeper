#![cfg(target_os = "macos")]
#![cfg_attr(test, allow(dead_code))]

use std::ffi::{CStr, CString, OsStr, c_char, c_void};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::mpsc;

type CFAllocatorRef = *const c_void;
type CFArrayRef = *const c_void;
type CFStringRef = *const c_void;
type FSEventStreamRef = *mut c_void;
type ConstFSEventStreamRef = *const c_void;
type DispatchQueue = *mut c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_FS_EVENT_STREAM_EVENT_ID_SINCE_NOW: u64 = 0xFFFF_FFFF_FFFF_FFFF;

const K_FS_EVENT_STREAM_CREATE_FLAG_NO_DEFER: u32 = 0x0000_0002;
const K_FS_EVENT_STREAM_CREATE_FLAG_WATCH_ROOT: u32 = 0x0000_0004;
const K_FS_EVENT_STREAM_CREATE_FLAG_FILE_EVENTS: u32 = 0x0000_0010;

const K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUB_DIRS: u32 = 0x0000_0001;
const K_FS_EVENT_STREAM_EVENT_FLAG_USER_DROPPED: u32 = 0x0000_0002;
const K_FS_EVENT_STREAM_EVENT_FLAG_KERNEL_DROPPED: u32 = 0x0000_0004;
const K_FS_EVENT_STREAM_EVENT_FLAG_ROOT_CHANGED: u32 = 0x0000_0020;

#[repr(C)]
struct FSEventStreamContext {
    version: isize,
    info: *mut c_void,
    retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
    release: Option<extern "C" fn(*const c_void)>,
    copy_description: Option<extern "C" fn(*const c_void) -> *const c_void>,
}

type FSEventStreamCallback = extern "C" fn(
    stream_ref: ConstFSEventStreamRef,
    client_callback_info: *mut c_void,
    num_events: usize,
    event_paths: *mut c_void,
    event_flags: *const u32,
    event_ids: *const u64,
);

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        allocator: CFAllocatorRef,
        callback: FSEventStreamCallback,
        context: *mut FSEventStreamContext,
        paths_to_watch: CFArrayRef,
        since_when: u64,
        latency: f64,
        flags: u32,
    ) -> FSEventStreamRef;
    fn FSEventStreamSetDispatchQueue(stream: FSEventStreamRef, q: DispatchQueue);
    fn FSEventStreamStart(stream: FSEventStreamRef) -> u8;
    fn FSEventStreamStop(stream: FSEventStreamRef);
    fn FSEventStreamInvalidate(stream: FSEventStreamRef);
    fn FSEventStreamRelease(stream: FSEventStreamRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> CFStringRef;
    fn CFArrayCreate(
        allocator: CFAllocatorRef,
        values: *const *const c_void,
        num_values: isize,
        call_backs: *const c_void,
    ) -> CFArrayRef;
    fn CFRelease(cf: *const c_void);
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> DispatchQueue;
    fn dispatch_sync_f(queue: DispatchQueue, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn dispatch_release(object: DispatchQueue);
}

#[derive(Debug, Clone)]
pub struct FsEventBatch {
    pub paths: Vec<PathBuf>,
    pub must_rescan: bool,
    pub root_changed: bool,
}

struct CallbackState {
    tx: mpsc::Sender<FsEventBatch>,
    wake_kq: libc::c_int,
    wake_ident: usize,
}

extern "C" fn fs_event_callback(
    _stream_ref: ConstFSEventStreamRef,
    client_callback_info: *mut c_void,
    num_events: usize,
    event_paths: *mut c_void,
    event_flags: *const u32,
    _event_ids: *const u64,
) {
    if client_callback_info.is_null()
        || num_events == 0
        || event_paths.is_null()
        || event_flags.is_null()
    {
        return;
    }
    let state = unsafe { &*(client_callback_info as *const CallbackState) };
    let path_ptrs = event_paths as *const *const c_char;
    let mut paths = Vec::with_capacity(num_events);
    let mut must_rescan = false;
    let mut root_changed = false;

    for i in 0..num_events {
        let flags = unsafe { *event_flags.add(i) };
        if (flags
            & (K_FS_EVENT_STREAM_EVENT_FLAG_MUST_SCAN_SUB_DIRS
                | K_FS_EVENT_STREAM_EVENT_FLAG_USER_DROPPED
                | K_FS_EVENT_STREAM_EVENT_FLAG_KERNEL_DROPPED))
            != 0
        {
            must_rescan = true;
        }
        if (flags & K_FS_EVENT_STREAM_EVENT_FLAG_ROOT_CHANGED) != 0 {
            root_changed = true;
            must_rescan = true;
        }
        let c_ptr = unsafe { *path_ptrs.add(i) };
        if !c_ptr.is_null() {
            let bytes = unsafe { CStr::from_ptr(c_ptr) }.to_bytes();
            if !bytes.is_empty() {
                paths.push(PathBuf::from(OsStr::from_bytes(bytes)));
            }
        }
    }

    let _ = state.tx.send(FsEventBatch {
        paths,
        must_rescan,
        root_changed,
    });

    // Wake the main kqueue event loop immediately via EVFILT_USER (zero extra pipes/fds).
    let trigger = libc::kevent {
        ident: state.wake_ident,
        filter: libc::EVFILT_USER,
        flags: 0,
        fflags: libc::NOTE_TRIGGER,
        data: 0,
        udata: ptr::null_mut(),
    };
    unsafe {
        libc::kevent(
            state.wake_kq,
            &trigger,
            1,
            ptr::null_mut(),
            0,
            ptr::null(),
        );
    }
}

extern "C" fn drain_noop(_ctx: *mut c_void) {}

/// RAII wrapper around a macOS `FSEventStreamRef` running on a dedicated serial
/// GCD dispatch queue with `NoDefer | FileEvents | WatchRoot` and `latency = 0.0`.
pub struct FsEventsWatcher {
    stream: FSEventStreamRef,
    queue: DispatchQueue,
    state_ptr: *mut CallbackState,
}

impl FsEventsWatcher {
    pub fn start(
        root: &Path,
        tx: mpsc::Sender<FsEventBatch>,
        wake_kq: libc::c_int,
        wake_ident: usize,
    ) -> io::Result<Self> {
        let root_bytes = root.as_os_str().as_bytes();
        let cf_path = unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                root_bytes.as_ptr(),
                root_bytes.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        };
        if cf_path.is_null() {
            return Err(io::Error::other("CFStringCreateWithBytes returned null"));
        }

        let values = [cf_path];
        let cf_paths = unsafe {
            CFArrayCreate(
                ptr::null(),
                values.as_ptr(),
                1,
                ptr::addr_of!(kCFTypeArrayCallBacks),
            )
        };
        unsafe { CFRelease(cf_path) };
        if cf_paths.is_null() {
            return Err(io::Error::other("CFArrayCreate returned null"));
        }

        let state_box = Box::new(CallbackState {
            tx,
            wake_kq,
            wake_ident,
        });
        let state_ptr = Box::into_raw(state_box);

        let mut context = FSEventStreamContext {
            version: 0,
            info: state_ptr.cast(),
            retain: None,
            release: None,
            copy_description: None,
        };

        let flags = K_FS_EVENT_STREAM_CREATE_FLAG_NO_DEFER
            | K_FS_EVENT_STREAM_CREATE_FLAG_WATCH_ROOT
            | K_FS_EVENT_STREAM_CREATE_FLAG_FILE_EVENTS;

        let stream = unsafe {
            FSEventStreamCreate(
                ptr::null(),
                fs_event_callback,
                &mut context,
                cf_paths,
                K_FS_EVENT_STREAM_EVENT_ID_SINCE_NOW,
                0.0,
                flags,
            )
        };
        unsafe { CFRelease(cf_paths) };

        if stream.is_null() {
            unsafe { drop(Box::from_raw(state_ptr)) };
            return Err(io::Error::other("FSEventStreamCreate returned null"));
        }

        let label = CString::new("dev.sweeper.gemini-backup.fsevents").unwrap();
        let queue = unsafe { dispatch_queue_create(label.as_ptr(), ptr::null()) };
        if queue.is_null() {
            unsafe {
                FSEventStreamRelease(stream);
                drop(Box::from_raw(state_ptr));
            }
            return Err(io::Error::other("dispatch_queue_create returned null"));
        }

        unsafe {
            FSEventStreamSetDispatchQueue(stream, queue);
            let started = FSEventStreamStart(stream);
            if started == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                dispatch_sync_f(queue, ptr::null_mut(), drain_noop);
                dispatch_release(queue);
                drop(Box::from_raw(state_ptr));
                return Err(io::Error::other("FSEventStreamStart failed"));
            }
        }

        Ok(Self {
            stream,
            queue,
            state_ptr,
        })
    }
}

impl Drop for FsEventsWatcher {
    fn drop(&mut self) {
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            // Synchronously drain the serial dispatch queue so no in-flight callback
            // can touch `state_ptr` after we drop it.
            dispatch_sync_f(self.queue, ptr::null_mut(), drain_noop);
            dispatch_release(self.queue);
            drop(Box::from_raw(self.state_ptr));
        }
    }
}
