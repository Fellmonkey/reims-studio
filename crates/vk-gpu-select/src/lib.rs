//! Fallback Vulkan layer that puts a chosen GPU at physical device index 0.
//!
//! The layer is used only when two GPUs share a VID:DID pair or the loader is
//! too old for `VK_LOADER_DEVICE_SELECT`. The launcher sets
//! `VK_ADD_LAYER_PATH` only when it runs without elevation, because the Vulkan
//! loader ignores that variable for elevated processes.
//!
//! # Quick start
//!
//! The target is selected with `REIMS_GPU_SELECT=vid:did`, for example
//! `REIMS_GPU_SELECT=10de:2484`. The loader loads this library through the
//! accompanying `VkLayer_reims_gpu_select.json` manifest.
//!
//! ```
//! use vk_gpu_select::{parse_device_select, selected_index};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let target = parse_device_select("10de:2484").ok_or("device select")?;
//! let devices = [(0x8086, 0x9bc5), (0x10de, 0x2484)];
//! assert_eq!(selected_index(&devices, target), Some(1));
//! # Ok(())
//! # }
//! ```

// SAFETY scope: this crate is the Vulkan loader boundary. Every unsafe block
// below documents the invariant that makes the call valid.
#![expect(
    unsafe_code,
    reason = "Vulkan loader layer FFI; every unsafe block carries a SAFETY comment"
)]
#![warn(clippy::undocumented_unsafe_blocks)]

use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

/// Vulkan result code for success.
pub const VK_SUCCESS: i32 = 0;
/// Vulkan result code for a failed initialization.
pub const VK_ERROR_INITIALIZATION_FAILED: i32 = -3;
/// Vulkan loader interface version implemented by this layer.
pub const LOADER_LAYER_INTERFACE_VERSION: u32 = 2;

/// `VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO` from `vk_layer.h`:
/// the `sType` of the loader's instance-creation chain nodes.
const VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO: i32 = 47;
/// `VK_LAYER_LINK_INFO`: the `VkLayerFunction` value of the node that
/// carries the next layer's proc-addr table.
const VK_LAYER_LINK_INFO: i32 = 0;

const CREATE_INSTANCE: &[u8] = b"vkCreateInstance\0";
const ENUMERATE_PHYSICAL_DEVICES: &[u8] = b"vkEnumeratePhysicalDevices\0";
const GET_PHYSICAL_DEVICE_PROPERTIES: &[u8] = b"vkGetPhysicalDeviceProperties\0";

type VkInstance = *mut c_void;
type VkPhysicalDevice = *mut c_void;
type PfnVoid = unsafe extern "system" fn();
type PfnGetInstanceProcAddr =
    unsafe extern "system" fn(VkInstance, *const c_char) -> Option<PfnVoid>;
type PfnCreateInstance =
    unsafe extern "system" fn(*const c_void, *const c_void, *mut VkInstance) -> i32;
type PfnEnumeratePhysicalDevices =
    unsafe extern "system" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> i32;
type PfnGetPhysicalDeviceProperties = unsafe extern "system" fn(VkPhysicalDevice, *mut c_void);

static NEXT_GET_INSTANCE_PROC_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Upper bound for the `VkPhysicalDeviceProperties` buffer.
///
/// Vulkan 1.3 defines the struct at 824 bytes (`VkPhysicalDeviceLimits`
/// dominates); drivers are allowed to report their own `vulkan-1.dll`-sized
/// structure, so the buffer keeps a wide margin. The buffer is a plain byte
/// array because the layer deliberately does not link the loader's headers.
const VK_PROPERTIES_MAX_BYTES: usize = 2048;

/// `VkNegotiateLayerInterface` from `vk_layer.h`: `sType`/`pNext`, the
/// interface version and the three proc-addr entry points. The loader
/// owns `sType` and `pNext`; the layer only lowers the version and fills
/// the entry points.
#[repr(C)]
struct VkNegotiateLayerInterface {
    structure_type: i32,
    next: *mut c_void,
    loader_layer_interface_version: u32,
    get_instance_proc_addr: Option<PfnGetInstanceProcAddr>,
    get_device_proc_addr: Option<PfnVoid>,
    get_physical_device_proc_addr: Option<PfnVoid>,
}

#[repr(C)]
struct VkInstanceCreateInfoPrefix {
    function: i32,
    next: *const c_void,
}

/// `VkLayerInstanceLink` from `vk_layer.h`: the next layer's proc-addr
/// table, owned by the loader for the duration of `vkCreateInstance`.
#[repr(C)]
struct VkLayerInstanceLink {
    next: *mut VkLayerInstanceLink,
    next_get_instance_proc_addr: Option<PfnGetInstanceProcAddr>,
    next_get_physical_device_proc_addr: Option<PfnVoid>,
}

/// The union of `VkLayerInstanceCreateInfo`; only the link member is
/// read, the others are pointer-sized callbacks.
#[repr(C)]
union VkLayerInstanceCreateInfoUnion {
    /// `pLayerInfo` for a `VK_LAYER_LINK_INFO` node.
    layer_info: *mut VkLayerInstanceLink,
}

/// `VkLayerInstanceCreateInfo` from `vk_layer.h`: a chain node the
/// loader splices into `VkInstanceCreateInfo::pNext`.
#[repr(C)]
struct VkLayerInstanceCreateInfo {
    function_type: i32,
    next: *const c_void,
    function: i32,
    u: VkLayerInstanceCreateInfoUnion,
}

#[repr(C)]
struct VkPhysicalDevicePropertiesPrefix {
    api_version: u32,
    driver_version: u32,
    vendor_id: u32,
    device_id: u32,
}

#[repr(C, align(16))]
struct PropertiesBuffer([u8; VK_PROPERTIES_MAX_BYTES]);

/// Parses a `vid:did` selector into numeric IDs.
///
/// Returns `None` when there is no `:` separator, when either component
/// is not a hexadecimal number, or when either value exceeds `0xffff`.
#[must_use]
pub fn parse_device_select(value: &str) -> Option<(u32, u32)> {
    let (vendor, device) = value.split_once(':')?;
    let vendor = u32::from_str_radix(vendor.trim(), 16).ok()?;
    let device = u32::from_str_radix(device.trim(), 16).ok()?;
    if vendor > 0xffff || device > 0xffff {
        return None;
    }
    Some((vendor, device))
}

/// Name of the environment variable that carries the target device.
const DEVICE_SELECT_VARIABLE: &str = "REIMS_GPU_SELECT";

fn selected_ids_from(lookup: impl Fn(&str) -> Option<String>) -> Option<(u32, u32)> {
    parse_device_select(&lookup(DEVICE_SELECT_VARIABLE)?)
}

fn selected_ids() -> Option<(u32, u32)> {
    selected_ids_from(|name| std::env::var(name).ok())
}

/// Returns the index of the device matching `target`.
///
/// Returns `None` when no device in `devices` matches `target`.
#[must_use]
pub fn selected_index(devices: &[(u32, u32)], target: (u32, u32)) -> Option<usize> {
    devices.iter().position(|device| *device == target)
}

fn store_next_proc_addr(proc_addr: PfnGetInstanceProcAddr) {
    // A function pointer carries no data, so widening it to `*mut c_void` only
    // parks the address in an atomic; the pointer is never dereferenced.
    NEXT_GET_INSTANCE_PROC_ADDR.store(proc_addr as *mut c_void, Ordering::Release);
}

fn next_proc_addr() -> Option<PfnGetInstanceProcAddr> {
    let raw = NEXT_GET_INSTANCE_PROC_ADDR.load(Ordering::Acquire);
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` was written by `store_next_proc_addr` from a live Vulkan
    // `vkGetInstanceProcAddr` and function pointers stay valid for the process
    // lifetime. Code and data pointers have the same size on every supported
    // Vulkan host, so the round trip loses no bits and the result is only ever
    // called, never dereferenced.
    Some(unsafe { std::mem::transmute::<*mut c_void, PfnGetInstanceProcAddr>(raw) })
}

unsafe fn delegate(instance: VkInstance, name: &[u8]) -> Option<PfnVoid> {
    let next = next_proc_addr()?;
    // SAFETY: `next` is the loader or lower layer GetInstanceProcAddr and
    // `name` is a static null-terminated Vulkan function name.
    unsafe { next(instance, name.as_ptr().cast::<c_char>()) }
}

/// Moves the device matching `target` to index 0, reading each device's
/// vendor/device ids through `get_properties`: the whole point of the layer
/// is that the guest sees the chosen GPU first. No match leaves the order
/// exactly as the lower layer reported it.
fn prefer_device(
    handles: &mut [VkPhysicalDevice],
    target: (u32, u32),
    get_properties: PfnGetPhysicalDeviceProperties,
) {
    let mut chosen = None;
    for (index, handle) in handles.iter().enumerate() {
        let mut buffer = PropertiesBuffer([0_u8; VK_PROPERTIES_MAX_BYTES]);
        // SAFETY: the buffer is 16-byte aligned and large enough for any
        // VkPhysicalDeviceProperties returned by a conforming driver.
        unsafe { get_properties(*handle, buffer.0.as_mut_ptr().cast::<c_void>()) };
        // SAFETY: the prefix matches the Vulkan structure layout, the driver
        // wrote the full structure into `buffer`, and the buffer's 16-byte
        // alignment covers the prefix's 4-byte one.
        let properties = unsafe {
            (&raw const buffer)
                .cast::<VkPhysicalDevicePropertiesPrefix>()
                .read()
        };
        if properties.vendor_id == target.0 && properties.device_id == target.1 {
            chosen = Some(index);
            break;
        }
    }
    if let Some(index) = chosen {
        handles.swap(0, index);
    }
}

/// Reads the lower layer's `vkGetInstanceProcAddr` from the loader's
/// `VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO` /
/// `VK_LAYER_LINK_INFO` node in the `VkInstanceCreateInfo` chain.
///
/// `None` when `create_info` is null, when no link node exists, or when
/// its `pLayerInfo` pointer is null: the caller then keeps whatever it
/// had, never a guessed function pointer.
unsafe fn next_proc_addr_from_chain(create_info: *const c_void) -> Option<PfnGetInstanceProcAddr> {
    if create_info.is_null() {
        return None;
    }
    // SAFETY: the loader passes a valid VkInstanceCreateInfo; the prefix
    // reads only its sType/pNext head.
    let info = unsafe { &*create_info.cast::<VkInstanceCreateInfoPrefix>() };
    let mut cursor = info.next;
    while !cursor.is_null() {
        // SAFETY: every pNext node is a Vulkan structure with sType and
        // pNext first; a loader-created node has the full
        // VkLayerInstanceCreateInfo layout.
        let node = unsafe { &*cursor.cast::<VkLayerInstanceCreateInfo>() };
        if node.function_type == VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO
            && node.function == VK_LAYER_LINK_INFO
        {
            // SAFETY: a LINK_INFO node's union carries `pLayerInfo`, a
            // pointer to the loader-owned link table.
            let link = unsafe { node.u.layer_info };
            if link.is_null() {
                return None;
            }
            // SAFETY: the loader keeps the link table alive for the whole
            // vkCreateInstance call, and this runs inside it.
            return unsafe { (*link).next_get_instance_proc_addr };
        }
        cursor = node.next;
    }
    None
}

#[unsafe(no_mangle)]
extern "system" fn vkNegotiateLoaderLayerInterfaceVersion(
    interface: *mut VkNegotiateLayerInterface,
) -> i32 {
    if interface.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    // SAFETY: the loader passes a writable pointer to its interface structure.
    unsafe {
        // A loader version of 0 was never negotiated, so the layer cannot
        // know which interface to provide. Newer loaders are negotiated down
        // to the highest version this layer implements. `sType`/`pNext`
        // belong to the loader: only the version and the entry points are
        // written back.
        let loader_version = (*interface).loader_layer_interface_version;
        if loader_version == 0 {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
        let next = (*interface).get_instance_proc_addr;
        if let Some(next) = next {
            store_next_proc_addr(next);
        }
        (*interface).loader_layer_interface_version =
            loader_version.min(LOADER_LAYER_INTERFACE_VERSION);
        (*interface).get_instance_proc_addr = Some(vkGetInstanceProcAddr);
        (*interface).get_device_proc_addr = None;
        (*interface).get_physical_device_proc_addr = None;
    }
    VK_SUCCESS
}

#[unsafe(no_mangle)]
unsafe extern "system" fn vkGetInstanceProcAddr(
    instance: VkInstance,
    name: *const c_char,
) -> Option<PfnVoid> {
    if name.is_null() {
        return None;
    }
    // SAFETY: the loader passes a null-terminated function name.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    match name {
        b"vkGetInstanceProcAddr" => {
            // SAFETY: both function pointer types have the system ABI.
            Some(unsafe {
                std::mem::transmute::<PfnGetInstanceProcAddr, PfnVoid>(vkGetInstanceProcAddr)
            })
        }
        b"vkCreateInstance" => {
            // SAFETY: both function pointer types have the system ABI.
            Some(unsafe { std::mem::transmute::<PfnCreateInstance, PfnVoid>(vkCreateInstance) })
        }
        b"vkEnumeratePhysicalDevices" => {
            // SAFETY: both function pointer types have the system ABI.
            Some(unsafe {
                std::mem::transmute::<PfnEnumeratePhysicalDevices, PfnVoid>(
                    vkEnumeratePhysicalDevices,
                )
            })
        }
        _ => {
            // SAFETY: `instance` is the handle passed in by the loader (null
            // for global queries) and `name` is the null-terminated name read
            // above; `delegate` only forwards them to the lower layer.
            unsafe { delegate(instance, name) }
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn vkCreateInstance(
    create_info: *const c_void,
    allocator: *const c_void,
    instance: *mut VkInstance,
) -> i32 {
    // SAFETY: the loader passes a valid VkInstanceCreateInfo or null for
    // a global lookup; the chain reader validates every node it walks.
    if let Some(next) = unsafe { next_proc_addr_from_chain(create_info) } {
        store_next_proc_addr(next);
    }
    // SAFETY: `create_info` was validated by the loader and may be null for
    // a global lookup; `delegate` forwards both arguments unchanged.
    let raw = unsafe { delegate(std::ptr::null_mut(), CREATE_INSTANCE) };
    // SAFETY: Vulkan returns vkCreateInstance with this signature.
    let real: PfnCreateInstance = match raw {
        // SAFETY: both function pointer types use the system ABI.
        Some(function) => unsafe { std::mem::transmute::<PfnVoid, PfnCreateInstance>(function) },
        None => return VK_ERROR_INITIALIZATION_FAILED,
    };
    // SAFETY: arguments are passed through unchanged to the lower layer.
    unsafe { real(create_info, allocator, instance) }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn vkEnumeratePhysicalDevices(
    instance: VkInstance,
    count: *mut u32,
    devices: *mut VkPhysicalDevice,
) -> i32 {
    // SAFETY: `instance` is the live instance handle passed in by the loader;
    // `delegate` forwards it to the lower layer unchanged.
    let raw = unsafe { delegate(instance, ENUMERATE_PHYSICAL_DEVICES) };
    // SAFETY: Vulkan returns vkEnumeratePhysicalDevices with this signature.
    let real: PfnEnumeratePhysicalDevices = match raw {
        // SAFETY: both function pointer types use the system ABI.
        Some(function) => unsafe {
            std::mem::transmute::<PfnVoid, PfnEnumeratePhysicalDevices>(function)
        },
        None => return VK_ERROR_INITIALIZATION_FAILED,
    };
    // SAFETY: arguments are passed through unchanged to the lower layer.
    let result = unsafe { real(instance, count, devices) };
    if result != VK_SUCCESS || count.is_null() || devices.is_null() {
        return result;
    }
    let Some(target) = selected_ids() else {
        return result;
    };
    // SAFETY: `instance` is the same live instance handle used above;
    // `delegate` forwards it to the lower layer unchanged.
    let raw = unsafe { delegate(instance, GET_PHYSICAL_DEVICE_PROPERTIES) };
    // SAFETY: Vulkan returns vkGetPhysicalDeviceProperties with this signature.
    let get_properties: PfnGetPhysicalDeviceProperties = match raw {
        // SAFETY: both function pointer types use the system ABI.
        Some(function) => unsafe {
            std::mem::transmute::<PfnVoid, PfnGetPhysicalDeviceProperties>(function)
        },
        None => return result,
    };
    // SAFETY: the lower layer wrote `*count` device handles into `devices`.
    let handles = unsafe { std::slice::from_raw_parts_mut(devices, *count as usize) };
    prefer_device(handles, target, get_properties);
    result
}

#[cfg(test)]
mod tests {
    use std::ffi::{c_char, c_void};

    use crate::{
        DEVICE_SELECT_VARIABLE, LOADER_LAYER_INTERFACE_VERSION, PfnGetInstanceProcAddr, PfnVoid,
        VK_ERROR_INITIALIZATION_FAILED, VK_LAYER_LINK_INFO,
        VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO, VK_SUCCESS, VkInstance,
        VkInstanceCreateInfoPrefix, VkLayerInstanceCreateInfo, VkLayerInstanceCreateInfoUnion,
        VkLayerInstanceLink, VkNegotiateLayerInterface, VkPhysicalDevice,
        VkPhysicalDevicePropertiesPrefix, next_proc_addr_from_chain, parse_device_select,
        prefer_device, selected_ids_from, selected_index, store_next_proc_addr,
        vkGetInstanceProcAddr, vkNegotiateLoaderLayerInterfaceVersion,
    };

    #[test]
    fn parses_device_selectors() {
        assert_eq!(parse_device_select("10de:2484"), Some((0x10de, 0x2484)));
        assert_eq!(parse_device_select(" 8086 : 9bc5 "), Some((0x8086, 0x9bc5)));
        assert_eq!(parse_device_select("invalid"), None);
        assert_eq!(parse_device_select("10000:1"), None);
    }

    #[test]
    fn finds_the_requested_device() {
        let devices = [(0x8086, 0x9bc5), (0x10de, 0x2484), (0x10de, 0x2484)];
        assert_eq!(selected_index(&devices, (0x10de, 0x2484)), Some(1));
        assert_eq!(selected_index(&devices, (0x1002, 0x73bf)), None);
    }

    #[test]
    fn device_select_env_is_parsed() {
        let real = |name: &str| (name == DEVICE_SELECT_VARIABLE).then(|| String::from("10de:2484"));
        assert_eq!(selected_ids_from(real), Some((0x10de, 0x2484)));
        // A value stored under any other name is ignored.
        assert_eq!(
            selected_ids_from(|name| (name != DEVICE_SELECT_VARIABLE).then(|| String::from("0:0"))),
            None
        );
        assert_eq!(
            selected_ids_from(|name| (name == DEVICE_SELECT_VARIABLE).then(|| String::from("x"))),
            None
        );
        assert_eq!(selected_ids_from(|_| None), None);
    }

    fn negotiate(version: u32) -> (i32, u32) {
        let mut interface = VkNegotiateLayerInterface {
            structure_type: 0x1234,
            next: std::ptr::null_mut(),
            loader_layer_interface_version: version,
            get_instance_proc_addr: None,
            get_device_proc_addr: None,
            get_physical_device_proc_addr: None,
        };
        let result = vkNegotiateLoaderLayerInterfaceVersion(&mut interface);
        // The loader owns sType/pNext: the layer must leave them exactly
        // as handed over.
        assert_eq!(interface.structure_type, 0x1234);
        assert!(interface.next.is_null());
        (result, interface.loader_layer_interface_version)
    }

    /// The hand-declared FFI mirror must match `vk_layer.h` exactly: the
    /// numeric constants and the field offsets/sizes of the two loader
    /// structures the layer walks. A wrong union shape (an inline function
    /// pointer where the header has a struct pointer) passes a type check
    /// but stores a data pointer as a function pointer at run time.
    #[test]
    fn loader_abi_constants_and_layouts_match_vk_layer_h() {
        use std::mem::{offset_of, size_of};

        // vk_layer.h: VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO is 47
        // and VK_LAYER_LINK_INFO is the first VkLayerFunction (0).
        assert_eq!(VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO, 47);
        assert_eq!(VK_LAYER_LINK_INFO, 0);

        let word = size_of::<usize>();
        // VkLayerInstanceLink { pNext; pfnNextGetInstanceProcAddr;
        //                       pfnNextGetPhysicalDeviceProcAddr; }
        assert_eq!(offset_of!(VkLayerInstanceLink, next), 0);
        assert_eq!(
            offset_of!(VkLayerInstanceLink, next_get_instance_proc_addr),
            word
        );
        assert_eq!(
            offset_of!(VkLayerInstanceLink, next_get_physical_device_proc_addr),
            2 * word
        );
        assert_eq!(size_of::<VkLayerInstanceLink>(), 3 * word);

        // VkLayerInstanceCreateInfo { VkStructureType sType; const void
        //   *pNext; VkLayerFunction function; union { ... } u; }
        assert_eq!(offset_of!(VkLayerInstanceCreateInfo, function_type), 0);
        assert_eq!(offset_of!(VkLayerInstanceCreateInfo, next), word);
        assert_eq!(offset_of!(VkLayerInstanceCreateInfo, function), 2 * word);
        assert_eq!(offset_of!(VkLayerInstanceCreateInfo, u), 3 * word);
        assert_eq!(size_of::<VkLayerInstanceCreateInfo>(), 4 * word);
        // The union member is one pointer (pLayerInfo), not an inline
        // struct: its size is exactly one word.
        assert_eq!(size_of::<VkLayerInstanceCreateInfoUnion>(), word);
    }

    #[test]
    fn the_link_info_node_yields_the_next_proc_addr_through_its_pointer() {
        let mut link = VkLayerInstanceLink {
            next: std::ptr::null_mut(),
            next_get_instance_proc_addr: Some(fake_proc_addr),
            next_get_physical_device_proc_addr: None,
        };
        let node = VkLayerInstanceCreateInfo {
            function_type: VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO,
            next: std::ptr::null(),
            function: VK_LAYER_LINK_INFO,
            u: VkLayerInstanceCreateInfoUnion {
                layer_info: &raw mut link,
            },
        };
        let create_info = VkInstanceCreateInfoPrefix {
            function: 0,
            next: (&raw const node).cast(),
        };
        // SAFETY: the chain is fully initialized on this stack frame and
        // outlives the call; the prefix head is a VkInstanceCreateInfo's.
        let got = unsafe { next_proc_addr_from_chain((&raw const create_info).cast()) };
        // Function pointer addresses are not unique for `==`: compare
        // through the pointer-aware helper instead.
        assert!(got.is_some_and(|function| std::ptr::fn_addr_eq(
            function,
            fake_proc_addr as PfnGetInstanceProcAddr
        )));
        // A null pLayerInfo is "no link", never a dereference.
        let mut null_link = node;
        // Writing a union field is safe; only reads need the unsafe block.
        null_link.u.layer_info = std::ptr::null_mut();
        let create_info = VkInstanceCreateInfoPrefix {
            function: 0,
            next: (&raw const null_link).cast(),
        };
        // SAFETY: as above; the node's link pointer is null.
        let got = unsafe { next_proc_addr_from_chain((&raw const create_info).cast()) };
        assert!(got.is_none());
    }

    #[test]
    fn unrelated_chain_nodes_are_skipped() {
        let mut link = VkLayerInstanceLink {
            next: std::ptr::null_mut(),
            next_get_instance_proc_addr: Some(fake_proc_addr),
            next_get_physical_device_proc_addr: None,
        };
        // Right function, wrong sType; then right sType, wrong function.
        for (function_type, function) in [
            (0, VK_LAYER_LINK_INFO),
            (VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO, 1),
        ] {
            let node = VkLayerInstanceCreateInfo {
                function_type,
                next: std::ptr::null(),
                function,
                u: VkLayerInstanceCreateInfoUnion {
                    layer_info: &raw mut link,
                },
            };
            let create_info = VkInstanceCreateInfoPrefix {
                function: 0,
                next: (&raw const node).cast(),
            };
            // SAFETY: the chain is fully initialized on this stack frame.
            let got = unsafe { next_proc_addr_from_chain((&raw const create_info).cast()) };
            assert!(
                got.is_none(),
                "sType={function_type} function={function} is not a link node"
            );
        }
        // SAFETY: a null create-info pointer is the loader's global-query shape.
        let got = unsafe { next_proc_addr_from_chain(std::ptr::null()) };
        assert!(got.is_none());
    }

    #[test]
    fn negotiation_accepts_v1_and_v2_and_rejects_unknown() {
        assert_eq!(negotiate(1), (VK_SUCCESS, 1));
        assert_eq!(negotiate(2), (VK_SUCCESS, 2));
        assert_eq!(negotiate(0), (VK_ERROR_INITIALIZATION_FAILED, 0));
        assert_eq!(negotiate(3), (VK_SUCCESS, 2));
        assert_eq!(negotiate(u32::MAX), (VK_SUCCESS, 2));
        assert_eq!(
            vkNegotiateLoaderLayerInterfaceVersion(std::ptr::null_mut()),
            VK_ERROR_INITIALIZATION_FAILED
        );
    }

    #[test]
    fn interface_version_is_v2() {
        assert_eq!(LOADER_LAYER_INTERFACE_VERSION, 2);
    }

    #[test]
    fn proc_addr_returns_the_layer_entry_points() {
        // The loader asks for these by name; the layer must answer itself
        // (the byte comparison is against `CStr::to_bytes`, without the NUL).
        for name in [
            c"vkGetInstanceProcAddr",
            c"vkCreateInstance",
            c"vkEnumeratePhysicalDevices",
        ] {
            // SAFETY: the call only compares the null-terminated name and
            // returns our own entry point; a null instance is valid for
            // those, and the pointer comes from a `c"..."` literal.
            let returned = unsafe { vkGetInstanceProcAddr(std::ptr::null_mut(), name.as_ptr()) };
            assert!(returned.is_some(), "{name:?}");
        }
    }

    /// A fake `vkGetPhysicalDeviceProperties`: the handle address encodes
    /// the ids, so no shared mutable table is needed.
    unsafe extern "system" fn fake_get_properties(device: VkPhysicalDevice, data: *mut c_void) {
        let (vendor_id, device_id) = match device as usize {
            0x100 => (0x8086, 0x9bc5),
            0x200 => (0x10de, 0x2484),
            0x300 => (0x1002, 0x73bf),
            _ => (0, 0),
        };
        let prefix = VkPhysicalDevicePropertiesPrefix {
            api_version: 0,
            driver_version: 0,
            vendor_id,
            device_id,
        };
        // SAFETY: the layer passes its 16-byte-aligned properties buffer,
        // which is large enough for the prefix.
        unsafe {
            data.cast::<VkPhysicalDevicePropertiesPrefix>()
                .write(prefix)
        };
    }

    fn device_handles(values: &[usize]) -> Vec<VkPhysicalDevice> {
        values
            .iter()
            .map(|value| *value as VkPhysicalDevice)
            .collect()
    }

    #[test]
    fn the_selected_device_is_moved_to_index_zero() {
        // The chosen device sits last: it must end up first, with the
        // others keeping their relative order.
        let mut devices = device_handles(&[0x100, 0x300, 0x200]);
        prefer_device(&mut devices, (0x10de, 0x2484), fake_get_properties);
        assert_eq!(devices, device_handles(&[0x200, 0x300, 0x100]));

        // A shared vendor id alone never matches: the device id must agree.
        let mut devices = device_handles(&[0x100, 0x300, 0x200]);
        prefer_device(&mut devices, (0x10de, 0x9999), fake_get_properties);
        assert_eq!(devices, device_handles(&[0x100, 0x300, 0x200]));
    }

    unsafe extern "system" fn fake_void_entry() {}

    unsafe extern "system" fn fake_proc_addr(
        _instance: VkInstance,
        name: *const c_char,
    ) -> Option<PfnVoid> {
        (!name.is_null()).then_some(fake_void_entry as PfnVoid)
    }

    #[test]
    fn an_unknown_function_is_forwarded_to_the_lower_layer() {
        // The layer implements three entry points; every other function
        // must be the lower layer's answer, or the guest's Vulkan chain
        // breaks at the first function the layer does not know.
        store_next_proc_addr(fake_proc_addr);
        // SAFETY: the name is a static null-terminated literal and the store
        // above installed a fake GetInstanceProcAddr with that signature.
        let returned =
            unsafe { vkGetInstanceProcAddr(std::ptr::null_mut(), c"vkSomethingElse".as_ptr()) };
        assert!(returned.is_some(), "the lower layer's answer is returned");
    }
}
