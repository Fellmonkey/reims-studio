//! macOS platform implementation of [`Platform`].
//!
//! AppKit supplies the 256x256 icon pixmap and the Trash move, the
//! running-application list and activation; `ApplicationServices` backs
//! the Accessibility raise/resize calls. The Accessibility name
//! constants and the private window-id symbol are resolved dynamically
//! through `dlsym`, so linking only depends on the C functions and never
//! on data symbols that Apple's headers do not export consistently. Every
//! subprocess goes through the bounded runner with an argv vector.

use std::ffi::{CStr, c_char, c_int};
use std::path::Path;
use std::sync::OnceLock;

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
}

const RTLD_LAZY: c_int = 0x1;
const RTLD_GLOBAL: c_int = 0x8;
const RTLD_DEFAULT_HANDLE: *mut core::ffi::c_void = -2_isize as *mut core::ffi::c_void;
const APPLICATION_SERVICES_FRAMEWORK: &CStr =
    c"/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices";
const HISERVICES_FRAMEWORK: &CStr =
    c"/System/Library/Frameworks/ApplicationServices.framework/Frameworks/HIServices.framework/HIServices";

static APPLICATION_SERVICES_HANDLE: OnceLock<usize> = OnceLock::new();

#[expect(
    unsafe_code,
    reason = "dlopen/dlsym dynamically resolve framework data symbols without link-time references"
)]
unsafe extern "C" {
    fn dlsym(handle: *mut core::ffi::c_void, symbol: *const c_char) -> *mut core::ffi::c_void;
    fn dlopen(path: *const c_char, mode: c_int) -> *mut core::ffi::c_void;
}

fn application_services_handle() -> *mut core::ffi::c_void {
    let stored = *APPLICATION_SERVICES_HANDLE.get_or_init(|| {
        for path in [APPLICATION_SERVICES_FRAMEWORK, HISERVICES_FRAMEWORK] {
            // SAFETY: `path` is a valid NUL-terminated framework path and
            // `dlopen` only loads the already-installed framework, returning
            // a handle or null.
            #[expect(
                unsafe_code,
                reason = "dlopen obtains a handle for the already-linked framework"
            )]
            let handle = unsafe { dlopen(path.as_ptr(), RTLD_LAZY | RTLD_GLOBAL) };
            if !handle.is_null() {
                return handle as usize;
            }
        }
        0
    });
    stored as *mut core::ffi::c_void
}

fn framework_symbol(name: &CStr) -> *mut core::ffi::c_void {
    // SAFETY: `RTLD_DEFAULT_HANDLE` is the documented `RTLD_DEFAULT` value
    // for the global symbol scope and `name` is a valid NUL-terminated
    // symbol name.
    #[expect(
        unsafe_code,
        reason = "dlsym resolves framework data symbols without link-time references"
    )]
    let global = unsafe { dlsym(RTLD_DEFAULT_HANDLE, name.as_ptr()) };
    if !global.is_null() {
        return global;
    }
    let handle = application_services_handle();
    if handle.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `handle` came from a successful `dlopen` of the framework and
    // `name` is a valid NUL-terminated symbol name.
    #[expect(
        unsafe_code,
        reason = "dlsym reads a symbol address from the loaded framework handle"
    )]
    unsafe {
        dlsym(handle, name.as_ptr())
    }
}

fn resolve_string_constant(name: &CStr) -> Option<CfStringRef> {
    let symbol = framework_symbol(name);
    if symbol.is_null() {
        return None;
    }
    // SAFETY: Apple exports Accessibility name constants as
    // `CFStringRef const kAX...` data pointers; `symbol` points to that
    // pointer-sized slot owned by the loaded framework. The slot is read
    // once and the referenced CFString is never released here.
    #[expect(
        unsafe_code,
        reason = "dereferences the framework's CFStringRef constant slot after a non-null dlsym"
    )]
    let value = unsafe { *symbol.cast::<CfStringRef>() };
    (!value.is_null()).then_some(value)
}

fn resolve_boolean_true() -> Option<CfTypeRef> {
    let symbol = framework_symbol(c"kCFBooleanTrue");
    if symbol.is_null() {
        return None;
    }
    // SAFETY: CoreFoundation exports `kCFBooleanTrue` as a `CFBooleanRef`
    // data pointer; `symbol` points to that pointer-sized slot owned by
    // the framework. The referenced singleton is never released here.
    #[expect(
        unsafe_code,
        reason = "dereferences the framework's CFBooleanRef constant slot after a non-null dlsym"
    )]
    let value = unsafe { *symbol.cast::<CfTypeRef>() };
    (!value.is_null()).then_some(value)
}

fn ax_trusted() -> bool {
    // SAFETY: `AXIsProcessTrusted` takes no arguments, has no preconditions
    // and only reads this process's Accessibility TCC grant.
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
    // SAFETY: `NSDeviceRGBColorSpace` is an AppKit-exported static string
    // reference that lives for the lifetime of the process.
    #[expect(
        unsafe_code,
        reason = "NSDeviceRGBColorSpace is an AppKit-exported static"
    )]
    let color = unsafe { NSDeviceRGBColorSpace };
    // SAFETY: null planes ask `NSBitmapImageRep` to allocate its own buffer
    // for a 256x256 8-bit RGBA non-planar bitmap; all other arguments match
    // the documented initializer contract.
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
    // SAFETY: `rep` is a live NSBitmapImageRep and `empty` is the correctly
    // typed empty properties dictionary, so the encode call cannot observe
    // a mismatched generic value.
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
    let symbol = framework_symbol(c"_AXUIElementGetWindow");
    if symbol.is_null() {
        return None;
    }
    // SAFETY: the resolved symbol has the documented
    // `AXUIElementGetWindow(AXUIElementRef, *mut CGWindowID)` C signature
    // and is only called with a live AX window element below.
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
    // SAFETY: `function` is the checked AXUIElementGetWindow symbol and
    // `element` is a live AX window element borrowed from the windows array.
    #[expect(
        unsafe_code,
        reason = "calls the resolved AXUIElementGetWindow symbol on a live AX element"
    )]
    let status = unsafe { function(element, &mut window_id) };
    (status == 0 && window_id > 0).then_some(window_id)
}

fn ax_raise(pid: i32, window_id: Option<u32>) -> AxRaiseOutcome {
    let Some(windows_attribute) = resolve_string_constant(c"kAXWindowsAttribute") else {
        return AxRaiseOutcome::Failed(String::from("AX window attribute unavailable"));
    };
    let Some(raise_action) = resolve_string_constant(c"kAXRaiseAction") else {
        return AxRaiseOutcome::Failed(String::from("AX raise action unavailable"));
    };
    let main_attribute = resolve_string_constant(c"kAXMainAttribute");
    let focused_attribute = resolve_string_constant(c"kAXFocusedAttribute");
    let boolean_true = resolve_boolean_true();
    let get_window = resolve_get_window();
    // SAFETY: `AXUIElementCreateApplication` takes any pid and returns a
    // +1 CF object (or null, checked below) that is released before return.
    #[expect(
        unsafe_code,
        reason = "AXUIElementCreateApplication returns a +1 CF object released below"
    )]
    let app = unsafe { AXUIElementCreateApplication(pid) };
    if app.is_null() {
        return AxRaiseOutcome::Failed(String::from("AX application element unavailable"));
    }
    let mut windows: CfTypeRef = std::ptr::null();
    // SAFETY: `app` is a live AX application element, `windows_attribute`
    // is a resolved non-null CFStringRef and `&mut windows` is a valid
    // out-pointer for the +1 CF array released below.
    #[expect(
        unsafe_code,
        reason = "AXUIElementCopyAttributeValue returns a +1 CF array released below"
    )]
    let status = unsafe { AXUIElementCopyAttributeValue(app, windows_attribute, &mut windows) };
    if status != 0 || windows.is_null() {
        if !windows.is_null() {
            // SAFETY: `windows` is a non-null +1 CF object returned above
            // and is not used after this release.
            #[expect(unsafe_code, reason = "releases the +1 CF array")]
            unsafe {
                CFRelease(windows);
            }
        }
        // SAFETY: `app` is the non-null +1 AX application element created above.
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxRaiseOutcome::Failed(format!("AX windows unavailable ({status})"));
    }
    // SAFETY: `windows` is the live CF array returned by the successful
    // attribute copy above.
    #[expect(
        unsafe_code,
        reason = "reads the count of the CF array collected above"
    )]
    let count = unsafe { CFArrayGetCount(windows as CfArrayRef) };
    let mut target: Option<AxUiElementRef> = None;
    for index in 0..count {
        // SAFETY: `index` is within the live CF array's count and the
        // returned element is borrowed from `windows` for this loop.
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
        // SAFETY: `windows` is the non-null +1 CF array and is not used after release.
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        // SAFETY: `app` is the non-null +1 AX application element created above.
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
    // SAFETY: `element` is a live AX window borrowed from `windows` and
    // `raise_action` is the resolved non-null kAXRaiseAction CFStringRef.
    #[expect(
        unsafe_code,
        reason = "performs kAXRaiseAction on the located AX window element"
    )]
    let raise_status = unsafe { AXUIElementPerformAction(element, raise_action) };
    if raise_status == 0
        && let Some(boolean_true) = boolean_true
    {
        if let Some(main_attribute) = main_attribute {
            // SAFETY: `element` is a live AX window, `main_attribute` is the
            // resolved non-null attribute name and `boolean_true` is the
            // resolved non-null CFBoolean singleton.
            #[expect(unsafe_code, reason = "sets kAXMainAttribute to true on the AX window")]
            unsafe {
                let _ = AXUIElementSetAttributeValue(element, main_attribute, boolean_true);
            }
        }
        if let Some(focused_attribute) = focused_attribute {
            // SAFETY: `element` is a live AX window, `focused_attribute` is
            // the resolved non-null attribute name and `boolean_true` is the
            // resolved non-null CFBoolean singleton.
            #[expect(
                unsafe_code,
                reason = "sets kAXFocusedAttribute to true on the AX window"
            )]
            unsafe {
                let _ = AXUIElementSetAttributeValue(element, focused_attribute, boolean_true);
            }
        }
    }
    // SAFETY: `windows` is the non-null +1 CF array and is not used after release.
    #[expect(unsafe_code, reason = "releases the +1 CF array")]
    unsafe {
        CFRelease(windows);
    }
    // SAFETY: `app` is the non-null +1 AX application element created above.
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
    let Some(windows_attribute) = resolve_string_constant(c"kAXWindowsAttribute") else {
        return AxResizeOutcome::Failed(String::from("AX window attribute unavailable"));
    };
    let Some(size_attribute) = resolve_string_constant(c"kAXSizeAttribute") else {
        return AxResizeOutcome::Failed(String::from("AX size attribute unavailable"));
    };
    let Some(position_attribute) = resolve_string_constant(c"kAXPositionAttribute") else {
        return AxResizeOutcome::Failed(String::from("AX position attribute unavailable"));
    };
    let get_window = resolve_get_window();
    // SAFETY: `AXUIElementCreateApplication` takes any pid and returns a
    // +1 CF object (or null, checked below) that is released before return.
    #[expect(
        unsafe_code,
        reason = "AXUIElementCreateApplication returns a +1 CF object released below"
    )]
    let app = unsafe { AXUIElementCreateApplication(pid) };
    if app.is_null() {
        return AxResizeOutcome::Failed(String::from("AX application element unavailable"));
    }
    let mut windows: CfTypeRef = std::ptr::null();
    // SAFETY: `app` is a live AX application element, `windows_attribute`
    // is a resolved non-null CFStringRef and `&mut windows` is a valid
    // out-pointer for the +1 CF array released below.
    #[expect(
        unsafe_code,
        reason = "AXUIElementCopyAttributeValue returns a +1 CF array released below"
    )]
    let status = unsafe { AXUIElementCopyAttributeValue(app, windows_attribute, &mut windows) };
    if status != 0 || windows.is_null() {
        if !windows.is_null() {
            // SAFETY: `windows` is a non-null +1 CF object returned above
            // and is not used after this release.
            #[expect(unsafe_code, reason = "releases the +1 CF array")]
            unsafe {
                CFRelease(windows);
            }
        }
        // SAFETY: `app` is the non-null +1 AX application element created above.
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::Failed(format!("AX windows unavailable ({status})"));
    }
    // SAFETY: `windows` is the live CF array returned by the successful
    // attribute copy above.
    #[expect(
        unsafe_code,
        reason = "reads the count of the CF array collected above"
    )]
    let count = unsafe { CFArrayGetCount(windows as CfArrayRef) };
    let mut target: Option<AxUiElementRef> = None;
    for index in 0..count {
        // SAFETY: `index` is within the live CF array's count and the
        // returned element is borrowed from `windows` for this loop.
        #[expect(unsafe_code, reason = "borrows one element from the live CF array")]
        let element =
            unsafe { CFArrayGetValueAtIndex(windows as CfArrayRef, index) } as AxUiElementRef;
        if !element.is_null() && window_id_of(get_window, element) == Some(window_id) {
            target = Some(element);
            break;
        }
    }
    let Some(element) = target else {
        // SAFETY: `windows` is the non-null +1 CF array and is not used after release.
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        // SAFETY: `app` is the non-null +1 AX application element created above.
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
    // SAFETY: `AXValueCreate` with type 2 wraps a pointer to the live stack
    // `CgSize` and returns a +1 CF value (or null, checked below).
    #[expect(unsafe_code, reason = "creates an AXValue wrapping a CGSize")]
    let size_value =
        unsafe { AXValueCreate(2, (&size as *const CgSize).cast::<core::ffi::c_void>()) };
    if size_value.is_null() {
        // SAFETY: `windows` is the non-null +1 CF array and is not used after release.
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        // SAFETY: `app` is the non-null +1 AX application element created above.
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::Failed(String::from("AXValueCreate(size) failed"));
    }
    // SAFETY: `element` is a live AX window, `size_attribute` is the
    // resolved non-null kAXSizeAttribute CFStringRef and `size_value` is the
    // live +1 AXValue created above.
    #[expect(unsafe_code, reason = "sets kAXSizeAttribute on the AX window")]
    let set_size = unsafe { AXUIElementSetAttributeValue(element, size_attribute, size_value) };
    // SAFETY: `size_value` is the +1 AXValue created above and is not used
    // after this release.
    #[expect(unsafe_code, reason = "releases the +1 AXValue")]
    unsafe {
        CFRelease(size_value);
    }
    // SAFETY: `AXValueCreate` with type 1 wraps a pointer to the live stack
    // `CgPoint` and returns a +1 CF value (or null, checked below).
    #[expect(unsafe_code, reason = "creates an AXValue wrapping a CGPoint")]
    let point_value =
        unsafe { AXValueCreate(1, (&point as *const CgPoint).cast::<core::ffi::c_void>()) };
    if point_value.is_null() {
        // SAFETY: `windows` is the non-null +1 CF array and is not used after release.
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        // SAFETY: `app` is the non-null +1 AX application element created above.
        #[expect(unsafe_code, reason = "releases the +1 AX application element")]
        unsafe {
            CFRelease(app);
        }
        return AxResizeOutcome::Failed(String::from("AXValueCreate(point) failed"));
    }
    // SAFETY: `element` is a live AX window, `position_attribute` is the
    // resolved non-null kAXPositionAttribute CFStringRef and `point_value`
    // is the live +1 AXValue created above.
    #[expect(unsafe_code, reason = "sets kAXPositionAttribute on the AX window")]
    let set_position =
        unsafe { AXUIElementSetAttributeValue(element, position_attribute, point_value) };
    // SAFETY: `point_value` is the +1 AXValue created above and is not used
    // after this release.
    #[expect(unsafe_code, reason = "releases the +1 AXValue")]
    unsafe {
        CFRelease(point_value);
    }
    if set_size != 0 || set_position != 0 {
        // SAFETY: `windows` is the non-null +1 CF array and is not used after release.
        #[expect(unsafe_code, reason = "releases the +1 CF array")]
        unsafe {
            CFRelease(windows);
        }
        // SAFETY: `app` is the non-null +1 AX application element created above.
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
    // SAFETY: `element` is a live AX window, `position_attribute` is the
    // resolved non-null attribute name and `&mut actual_position` is a valid
    // out-pointer for the +1 CF value released below.
    #[expect(
        unsafe_code,
        reason = "reads back kAXPositionAttribute from the AX window"
    )]
    let position_status =
        unsafe { AXUIElementCopyAttributeValue(element, position_attribute, &mut actual_position) };
    let mut read_ok = false;
    if position_status == 0 && !actual_position.is_null() {
        // SAFETY: `actual_position` is the +1 AXValue returned above and
        // `&mut actual_point` is a valid out-pointer for its CGPoint payload.
        #[expect(unsafe_code, reason = "decodes the AXValue CGPoint payload")]
        let decoded = unsafe {
            AXValueGetValue(
                actual_position as AxValueRef,
                1,
                (&mut actual_point as *mut CgPoint).cast::<core::ffi::c_void>(),
            )
        };
        read_ok |= decoded != 0;
        // SAFETY: `actual_position` is a non-null +1 CF object and is not
        // used after this release.
        #[expect(unsafe_code, reason = "releases the +1 AXValue")]
        unsafe {
            CFRelease(actual_position);
        }
    }
    let mut actual_size_ref: CfTypeRef = std::ptr::null();
    // SAFETY: `element` is a live AX window, `size_attribute` is the
    // resolved non-null attribute name and `&mut actual_size_ref` is a valid
    // out-pointer for the +1 CF value released below.
    #[expect(unsafe_code, reason = "reads back kAXSizeAttribute from the AX window")]
    let size_status =
        unsafe { AXUIElementCopyAttributeValue(element, size_attribute, &mut actual_size_ref) };
    if size_status == 0 && !actual_size_ref.is_null() {
        // SAFETY: `actual_size_ref` is the +1 AXValue returned above and
        // `&mut actual_size` is a valid out-pointer for its CGSize payload.
        #[expect(unsafe_code, reason = "decodes the AXValue CGSize payload")]
        let decoded = unsafe {
            AXValueGetValue(
                actual_size_ref as AxValueRef,
                2,
                (&mut actual_size as *mut CgSize).cast::<core::ffi::c_void>(),
            )
        };
        read_ok &= decoded != 0;
        // SAFETY: `actual_size_ref` is a non-null +1 CF object and is not
        // used after this release.
        #[expect(unsafe_code, reason = "releases the +1 AXValue")]
        unsafe {
            CFRelease(actual_size_ref);
        }
    }
    // SAFETY: `windows` is the non-null +1 CF array and is not used after release.
    #[expect(unsafe_code, reason = "releases the +1 CF array")]
    unsafe {
        CFRelease(windows);
    }
    // SAFETY: `app` is the non-null +1 AX application element created above.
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
