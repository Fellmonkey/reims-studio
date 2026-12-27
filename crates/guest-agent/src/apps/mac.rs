//! macOS platform implementation of [`Platform`].
//!
//! AppKit supplies the 256x256 icon pixmap and the Trash move, the
//! running-application list and activation; `ApplicationServices` backs
//! the Accessibility raise/resize calls (with the private window-id
//! symbol resolved dynamically so linking never depends on it). Every
//! subprocess goes through the bounded runner with an argv vector.

use std::path::Path;

use objc2::AnyThread as _;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSBitmapImageFileType, NSBitmapImageRep,
    NSBitmapImageRepPropertyKey, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext,
    NSRunningApplication, NSWorkspace,
};
use objc2_foundation::{
    NSDictionary, NSFileManager, NSFileWriteNoPermissionError, NSPoint, NSRect, NSSize, NSString,
    NSURL,
};

use crate::apps::platform::{
    AxRaiseOutcome, AxResizeOutcome, Platform, PlatformCall, PlatformReply, RunningAppInfo,
    TrashFailure, WindowBounds,
};

pub struct MacPlatform;

type CfTypeRef = *const core::ffi::c_void;
type CfStringRef = *const core::ffi::c_void;
type CfArrayRef = *const core::ffi::c_void;
type AxUiElementRef = *const core::ffi::c_void;
type AxValueRef = *const core::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CgSize {
    width: f64,
    height: f64,
}

type GetWindowFn = unsafe extern "C" fn(AxUiElementRef, *mut u32) -> i32;

#[link(name = "ApplicationServices", kind = "framework")]
#[expect(
    unsafe_code,
    reason = "declares the macOS Accessibility C API used by raise/resize"
)]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> AxUiElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AxUiElementRef,
        attribute: CfStringRef,
        value: *mut CfTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: AxUiElementRef, action: CfStringRef) -> i32;
    fn AXUIElementSetAttributeValue(
        element: AxUiElementRef,
        attribute: CfStringRef,
        value: CfTypeRef,
    ) -> i32;
    fn AXValueCreate(value_type: u32, value: *const core::ffi::c_void) -> AxValueRef;
    fn AXValueGetValue(value: AxValueRef, value_type: u32, value: *mut core::ffi::c_void) -> u8;
    static kAXWindowsAttribute: CfStringRef;
    static kAXMainAttribute: CfStringRef;
    static kAXFocusedAttribute: CfStringRef;
    static kAXRaiseAction: CfStringRef;
    static kAXPositionAttribute: CfStringRef;
    static kAXSizeAttribute: CfStringRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
#[expect(
    unsafe_code,
    reason = "declares CoreFoundation ownership helpers used with Accessibility values"
)]
unsafe extern "C" {
    fn CFRelease(value: CfTypeRef);
    fn CFArrayGetCount(array: CfArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfArrayRef, index: isize) -> *const core::ffi::c_void;
    static kCFBooleanTrue: CfTypeRef;
}

#[expect(
    unsafe_code,
    reason = "dlsym resolves the private AX window-id symbol without a link-time dependency"
)]
unsafe extern "C" {
    fn dlsym(
        handle: *mut core::ffi::c_void,
        symbol: *const core::ffi::c_char,
    ) -> *mut core::ffi::c_void;
}

fn ax_trusted() -> bool {
    #[expect(
        unsafe_code,
        reason = "AXIsProcessTrusted has no preconditions and only reads the TCC grant"
    )]
    unsafe {
        AXIsProcessTrusted() != 0
    }
}

fn icon_png(path: &str) -> Option<Vec<u8>> {
    let _ = std::fs::metadata(path).ok()?;
    let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(path));
    let empty = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    #[expect(
        unsafe_code,
        reason = "NSDeviceRGBColorSpace is an AppKit-exported static"
    )]
    let color = unsafe { NSDeviceRGBColorSpace };
    #[expect(
        unsafe_code,
        reason = "initWithBitmapDataPlanes is unsafe; null planes let the rep allocate its own buffer"
    )]
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            256,
            256,
            8,
            4,
            true,
            false,
            color,
            0,
            0,
        )?
    };
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::setCurrentContext(Some(&context));
    let target = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(256.0, 256.0));
    let source = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    image.drawInRect_fromRect_operation_fraction(
        target,
        source,
        NSCompositingOperation::SourceOver,
        1.0,
    );
    NSGraphicsContext::setCurrentContext(None);
    #[expect(
        unsafe_code,
        reason = "representationUsingType_properties is unsafe; the empty properties dictionary matches the generics"
    )]
    let data =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &empty) }?;
    Some(data.to_vec())
}

fn trash_item(path: &str) -> Result<(), TrashFailure> {
    let _ = std::fs::symlink_metadata(path);
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let manager = NSFileManager::defaultManager();
    match manager.trashItemAtURL_resultingItemURL_error(&url, None) {
        Ok(()) => Ok(()),
        Err(error) => {
            if error.code() == NSFileWriteNoPermissionError {
                Err(TrashFailure::PermissionDenied)
            } else {
                Err(TrashFailure::Failed(
                    error.localizedDescription().to_string(),
                ))
            }
        }
    }
}

fn resolve_get_window() -> Option<GetWindowFn> {
    #[expect(
        unsafe_code,
        reason = "dlsym is the documented dynamic lookup for the private AX window-id symbol"
    )]
    let symbol = unsafe {
        dlsym(
            -2_isize as *mut core::ffi::c_void,
            c"_AXUIElementGetWindow".as_ptr(),
        )
    };
    if symbol.is_null() {
        return None;
    }
    #[expect(
        unsafe_code,
        reason = "the resolved symbol has the documented AXUIElementGetWindow C signature"
    )]
    unsafe {
        Some(std::mem::transmute::<*mut core::ffi::c_void, GetWindowFn>(
            symbol,
        ))
    }
}

fn window_id_of(get_window: Option<GetWindowFn>, element: AxUiElementRef) -> Option<u32> {
    let function = get_window?;
    let mut window_id = 0_u32;
    #[expect(
        unsafe_code,
        reason = "calls the resolved AXUIElementGetWindow symbol on a live AX element"
    )]
    let status = unsafe { function(element, &mut window_id) };
    (status == 0 && window_id > 0).then_some(window_id)
}

fn ax_raise(pid: i32, window_id: Option<u32>) -> AxRaiseOutcome {
    let get_window = resolve_get_window();
    #[expect(
        unsafe_code,
        reason = "AXUIElementCreateApplication returns a +1 CF object released below"
    )]
    let app = unsafe { AXUIElementCreateApplication(pid) };
    if app.is_null() {
        return AxRaiseOutcome::Failed(String::from("AX application element unavailable"));
    }
    let mut windows: CfTypeRef = std::ptr::null();
    #[expect(
        unsafe_code,
        reason = "AXUIElementCopyAttributeValue returns a +1 CF array released below"
    )]
    let status = unsafe { AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, &mut windows) };
    if status != 0 || windows.is_null() {
        if !windows.is_null() {
            #[expect(unsafe_code, reason = "releases the +1 CF array")]
            unsafe {
                CFRelease(windows);
            }
        }
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxRaiseOutcome::Failed(format!("AX windows unavailable ({status})"));
    }
    let count = {
        #[expect(
            unsafe_code,
            reason = "reads the count of the CF array collected above"
        )]
        unsafe {
            CFArrayGetCount(windows as CfArrayRef)
        }
    };
    let mut target: Option<AxUiElementRef> = None;
    for index in 0..count {
        #[expect(unsafe_code, reason = "borrows one element from the live CF array")]
        let element =
            unsafe { CFArrayGetValueAtIndex(windows as CfArrayRef, index) } as AxUiElementRef;
        if element.is_null() {
            continue;
        }
        match window_id {
            Some(wanted) => {
                if window_id_of(get_window, element) == Some(wanted) {
                    target = Some(element);
                    break;
                }
            }
            None => {
                target = Some(element);
                break;
            }
        }
    }
    let Some(element) = target else {
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxRaiseOutcome::WindowNotFound;
    };
    if let Some(running) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        #[expect(
            deprecated,
            reason = "the protocol activation options keep ignoring-other-apps for older guests"
        )]
        let options = NSApplicationActivationOptions::ActivateAllWindows
            | NSApplicationActivationOptions::ActivateIgnoringOtherApps;
        let _ = running.activateWithOptions(options);
    }
    #[expect(
        unsafe_code,
        reason = "performs kAXRaiseAction on the located AX window element"
    )]
    let raise_status = unsafe { AXUIElementPerformAction(element, kAXRaiseAction) };
    if raise_status == 0 {
        #[expect(unsafe_code, reason = "sets kAXMainAttribute to true on the AX window")]
        unsafe {
            let _ = AXUIElementSetAttributeValue(element, kAXMainAttribute, kCFBooleanTrue);
        }
        #[expect(
            unsafe_code,
            reason = "sets kAXFocusedAttribute to true on the AX window"
        )]
        unsafe {
            let _ = AXUIElementSetAttributeValue(element, kAXFocusedAttribute, kCFBooleanTrue);
        }
    }
    #[expect(unsafe_code, reason = "releases the +1 CF array")]
    unsafe {
        CFRelease(windows);
    }
    #[expect(unsafe_code, reason = "releases the +1 AX application element")]
    unsafe {
        CFRelease(app);
    }
    if raise_status == 0 {
        AxRaiseOutcome::Raised
    } else {
        AxRaiseOutcome::Failed(format!("AX raise failed ({raise_status})"))
    }
}

fn ax_resize(pid: i32, window_id: u32, bounds: WindowBounds) -> AxResizeOutcome {
    let get_window = resolve_get_window();
    #[expect(
        unsafe_code,
        reason = "AXUIElementCreateApplication returns a +1 CF object released below"
    )]
    let app = unsafe { AXUIElementCreateApplication(pid) };
    if app.is_null() {
        return AxResizeOutcome::Failed(String::from("AX application element unavailable"));
    }
    let mut windows: CfTypeRef = std::ptr::null();
    #[expect(
        unsafe_code,
        reason = "AXUIElementCopyAttributeValue returns a +1 CF array released below"
    )]
    let status = unsafe { AXUIElementCopyAttributeValue(app, kAXWindowsAttribute, &mut windows) };
    if status != 0 || windows.is_null() {
        if !windows.is_null() {
            #[expect(unsafe_code, reason = "releases the +1 CF array")]
            unsafe {
                CFRelease(windows);
            }
        }
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::Failed(format!("AX windows unavailable ({status})"));
    }
    let count = {
        #[expect(
            unsafe_code,
            reason = "reads the count of the CF array collected above"
        )]
        unsafe {
            CFArrayGetCount(windows as CfArrayRef)
        }
    };
    let mut target: Option<AxUiElementRef> = None;
    for index in 0..count {
        #[expect(unsafe_code, reason = "borrows one element from the live CF array")]
        let element =
            unsafe { CFArrayGetValueAtIndex(windows as CfArrayRef, index) } as AxUiElementRef;
        if !element.is_null() && window_id_of(get_window, element) == Some(window_id) {
            target = Some(element);
            break;
        }
    }
    let Some(element) = target else {
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::WindowNotFound;
    };
    let size = CgSize {
        width: f64::from(bounds.w),
        height: f64::from(bounds.h),
    };
    let point = CgPoint {
        x: f64::from(bounds.x),
        y: f64::from(bounds.y),
    };
    #[expect(unsafe_code, reason = "creates an AXValue wrapping a CGSize")]
    let size_value =
        unsafe { AXValueCreate(2, (&size as *const CgSize).cast::<core::ffi::c_void>()) };
    if size_value.is_null() {
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::Failed(String::from("AXValueCreate(size) failed"));
    }
    #[expect(unsafe_code, reason = "sets kAXSizeAttribute on the AX window")]
    let set_size = unsafe { AXUIElementSetAttributeValue(element, kAXSizeAttribute, size_value) };
    #[expect(unsafe_code, reason = "releases the +1 AXValue")]
    unsafe {
        CFRelease(size_value);
    }
    #[expect(unsafe_code, reason = "creates an AXValue wrapping a CGPoint")]
    let point_value =
        unsafe { AXValueCreate(1, (&point as *const CgPoint).cast::<core::ffi::c_void>()) };
    if point_value.is_null() {
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::Failed(String::from("AXValueCreate(point) failed"));
    }
    #[expect(unsafe_code, reason = "sets kAXPositionAttribute on the AX window")]
    let set_position =
        unsafe { AXUIElementSetAttributeValue(element, kAXPositionAttribute, point_value) };
    #[expect(unsafe_code, reason = "releases the +1 AXValue")]
    unsafe {
        CFRelease(point_value);
    }
    if set_size != 0 || set_position != 0 {
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::Failed(format!(
            "AX resize failed (size {set_size}, position {set_position})"
        ));
    }
    let mut actual_point = CgPoint::default();
    let mut actual_size = CgSize::default();
    let mut actual_position: CfTypeRef = std::ptr::null();
    #[expect(
        unsafe_code,
        reason = "reads back kAXPositionAttribute from the AX window"
    )]
    let position_status = unsafe {
        AXUIElementCopyAttributeValue(element, kAXPositionAttribute, &mut actual_position)
    };
    let mut read_ok = false;
    if position_status == 0 && !actual_position.is_null() {
        #[expect(unsafe_code, reason = "decodes the AXValue CGPoint payload")]
        let decoded = unsafe {
            AXValueGetValue(
                actual_position as AxValueRef,
                1,
                (&mut actual_point as *mut CgPoint).cast::<core::ffi::c_void>(),
            )
        };
        read_ok |= decoded != 0;
        #[expect(unsafe_code, reason = "releases the +1 AXValue")]
        unsafe {
            CFRelease(actual_position);
        }
    }
    let mut actual_size_ref: CfTypeRef = std::ptr::null();
    #[expect(unsafe_code, reason = "reads back kAXSizeAttribute from the AX window")]
    let size_status =
        unsafe { AXUIElementCopyAttributeValue(element, kAXSizeAttribute, &mut actual_size_ref) };
    if size_status == 0 && !actual_size_ref.is_null() {
        #[expect(unsafe_code, reason = "decodes the AXValue CGSize payload")]
        let decoded = unsafe {
            AXValueGetValue(
                actual_size_ref as AxValueRef,
                2,
                (&mut actual_size as *mut CgSize).cast::<core::ffi::c_void>(),
            )
        };
        read_ok &= decoded != 0;
        #[expect(unsafe_code, reason = "releases the +1 AXValue")]
        unsafe {
            CFRelease(actual_size_ref);
        }
    }
    #[expect(unsafe_code, reason = "releases the +1 CF array")]
    unsafe {
        CFRelease(windows);
    }
    #[expect(unsafe_code, reason = "releases the +1 AX application element")]
    unsafe {
        CFRelease(app);
    }
    if !read_ok {
        return AxResizeOutcome::Failed(String::from("AX read-back failed"));
    }
    let round = |value: f64| -> i32 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "AX window coordinates are finite screen points far inside the i32 range"
        )]
        let rounded = value
            .round()
            .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        rounded
    };
    AxResizeOutcome::Applied(WindowBounds {
        x: round(actual_point.x),
        y: round(actual_point.y),
        w: round(actual_size.width),
        h: round(actual_size.height),
    })
}

impl Platform for MacPlatform {
    fn call(&self, call: PlatformCall) -> PlatformReply {
        match call {
            PlatformCall::Run {
                program,
                args,
                timeout_ms,
            } => {
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                PlatformReply::Command(crate::apps::exec::run_command(&program, &refs, timeout_ms))
            }
            PlatformCall::PathExists { path } => PlatformReply::Bool(Path::new(&path).exists()),
            PlatformCall::DirWritable { path } => {
                let directory = Path::new(&path);
                if !directory.is_dir() {
                    PlatformReply::Bool(false)
                } else {
                    let probe =
                        directory.join(format!(".reims-write-probe-{}", std::process::id()));
                    match std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&probe)
                    {
                        Ok(_) => {
                            let _ = std::fs::remove_file(&probe);
                            PlatformReply::Bool(true)
                        }
                        Err(_) => PlatformReply::Bool(false),
                    }
                }
            }
            PlatformCall::IconPng { path } => PlatformReply::Icon(icon_png(&path)),
            PlatformCall::TrashItem { path } => PlatformReply::Trash(trash_item(&path)),
            PlatformCall::RunningApplications => {
                let workspace = NSWorkspace::sharedWorkspace();
                let mut running = Vec::new();
                for app in workspace.runningApplications().to_vec() {
                    let pid = app.processIdentifier();
                    if pid <= 0 {
                        continue;
                    }
                    let bundle = app
                        .bundleIdentifier()
                        .map(|value| value.to_string())
                        .unwrap_or_default();
                    let path = app
                        .bundleURL()
                        .and_then(|url| url.path())
                        .map(|value| value.to_string());
                    if let Some(path) = &path {
                        let _ = std::fs::metadata(path);
                    }
                    running.push(RunningAppInfo { pid, bundle, path });
                }
                PlatformReply::Running(running)
            }
            PlatformCall::Activate { pid } => {
                let activated = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
                    .is_some_and(|app| {
                        #[expect(
                            deprecated,
                            reason = "the protocol activation options keep ignoring-other-apps for older guests"
                        )]
                        let options = NSApplicationActivationOptions::ActivateAllWindows
                            | NSApplicationActivationOptions::ActivateIgnoringOtherApps;
                        app.activateWithOptions(options)
                    });
                PlatformReply::Bool(activated)
            }
            PlatformCall::AxTrusted => PlatformReply::Bool(ax_trusted()),
            PlatformCall::AxRaise { pid, window_id } => {
                PlatformReply::Raised(ax_raise(pid, window_id))
            }
            PlatformCall::AxResize {
                pid,
                window_id,
                bounds,
            } => PlatformReply::Resized(ax_resize(pid, window_id, bounds)),
            PlatformCall::BundlePath { bundle } => {
                let path = NSWorkspace::sharedWorkspace()
                    .URLForApplicationWithBundleIdentifier(&NSString::from_str(&bundle))
                    .and_then(|url| url.path())
                    .map(|value| value.to_string());
                PlatformReply::Path(path)
            }
        }
    }
}
