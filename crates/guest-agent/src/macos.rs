//! macOS `NSPasteboard` backend: probe, text/file/image read and write,
//! flavour snapshot/restore, and the frontmost identity.
//!
//! Compiles only under `cfg(target_os = "macos")`; the macOS CI job
//! is what type-checks it, and the `--probe-once` / `--selftest`
//! binary modes validate it live on a guest VM. Every method takes a
//! fresh `generalPasteboard` handle, so no AppKit object is held
//! across calls; callers run on the binary's main thread.

use std::path::PathBuf;

use objc2::AnyThread as _;
use objc2::ClassType as _;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey, NSImage, NSPasteboard,
    NSPasteboardItem, NSPasteboardType, NSPasteboardWriting, NSWorkspace,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL};

use crate::{
    FrontmostApp, Pasteboard, PasteboardError, PasteboardSnapshot, Probe, SnapshotFlavor,
    has_png_signature, is_finder_bundle_id, is_promised_flavor,
};

fn general() -> Retained<NSPasteboard> {
    NSPasteboard::generalPasteboard()
}

#[expect(
    unsafe_code,
    reason = "reads the AppKit-exported NSPasteboardNameDrag static"
)]
fn drag() -> Retained<NSPasteboard> {
    // SAFETY: `NSPasteboardNameDrag` is a valid `&'static NSPasteboardName`
    // exported by AppKit; the pasteboard handle is fresh and not held.
    let name: &objc2_app_kit::NSPasteboardName = unsafe { objc2_app_kit::NSPasteboardNameDrag };
    NSPasteboard::pasteboardWithName(name)
}

/// Starts the fast watcher of the drag pasteboard (`NSPasteboardNameDrag`), on a
/// thread of its own: the tick loop is paced by the bridge's longpoll, so a
/// drag starting between ticks would otherwise wait up to a second before its
/// files begin to upload. `wake` is signalled at each new drag (the drag
/// pasteboard's content changed); the agent's tick then polls the pasteboard
/// itself and uploads the dragged files.
pub fn spawn_drag_watcher(wake: std::sync::Arc<tokio::sync::Notify>) {
    let spawned = std::thread::Builder::new()
        .name(String::from("reims-guest-drag-watch"))
        .spawn(move || {
            let drag = drag();
            let mut seen_change: Option<i64> = None;
            let mut confirm_at: Option<std::time::Instant> = None;
            loop {
                let types = types_of(&drag);
                if types.is_empty() {
                    seen_change = None;
                    confirm_at = None;
                } else {
                    let change = change_count_of(&drag);
                    if seen_change != Some(change) {
                        seen_change = Some(change);
                        wake.notify_one();
                        // One more wake shortly after: Finder can publish
                        // the pasteboard's types a moment before its file
                        // URLs are readable, and the second look catches
                        // that without polling the tick every few ms.
                        confirm_at = Some(
                            std::time::Instant::now() + std::time::Duration::from_millis(80),
                        );
                    } else if confirm_at.is_some_and(|at| std::time::Instant::now() >= at) {
                        confirm_at = None;
                        wake.notify_one();
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        });
    if let Err(error) = spawned {
        eprintln!("guest-agent: drag pasteboard watcher did not start: {error}");
    }
}

#[expect(
    unsafe_code,
    reason = "reads the AppKit-exported NSPasteboardTypeString static and retains it immediately"
)]
fn string_type() -> Retained<NSString> {
    // SAFETY: `NSPasteboardTypeString` is a valid `&'static NSString`
    // exported by AppKit; copying the reference out of the unsafe
    // static is the documented access pattern, and we retain it.
    let ty: &NSPasteboardType = unsafe { objc2_app_kit::NSPasteboardTypeString };
    ty.to_owned()
}

#[expect(
    unsafe_code,
    reason = "reads the AppKit-exported NSPasteboardTypePNG static and retains it immediately"
)]
fn png_type() -> Retained<NSString> {
    // SAFETY: as `string_type`, for `NSPasteboardTypePNG`.
    let ty: &NSPasteboardType = unsafe { objc2_app_kit::NSPasteboardTypePNG };
    ty.to_owned()
}

#[expect(
    unsafe_code,
    reason = "reads the AppKit-exported NSPasteboardTypeTIFF static and retains it immediately"
)]
fn tiff_type() -> Retained<NSString> {
    // SAFETY: as `string_type`, for `NSPasteboardTypeTIFF`.
    let ty: &NSPasteboardType = unsafe { objc2_app_kit::NSPasteboardTypeTIFF };
    ty.to_owned()
}

#[expect(
    unsafe_code,
    deprecated,
    reason = "reads the deprecated NSFilenamesPboardType static Finder still publishes and retains it immediately"
)]
fn filenames_type() -> Retained<NSString> {
    // SAFETY: as `string_type`, for the deprecated
    // `NSFilenamesPboardType` (still what Finder publishes).
    let ty: &NSPasteboardType = unsafe { objc2_app_kit::NSFilenamesPboardType };
    ty.to_owned()
}

fn types_of(pasteboard: &NSPasteboard) -> Vec<String> {
    pasteboard.types().map_or_else(Vec::new, |types| {
        types.to_vec().iter().map(ToString::to_string).collect()
    })
}

fn change_count_of(pasteboard: &NSPasteboard) -> i64 {
    i64::try_from(pasteboard.changeCount()).unwrap_or(i64::MAX)
}

/// The byte length of `type_name`'s data, but only when the pasteboard
/// advertises `advertised`: `dataForType:` materializes the whole
/// flavour, so an absent type must never be asked for (the image
/// lengths are the only large flavours a probe touches).
fn image_len(
    pasteboard: &NSPasteboard,
    types: &[String],
    advertised: &str,
    type_name: &NSString,
) -> usize {
    if !types.iter().any(|ty| ty.as_str() == advertised) {
        return 0;
    }
    pasteboard
        .dataForType(type_name)
        .map_or(0, |data| data.length())
}

/// One probe's fields; `image_lengths` false is the hot sync loop's
/// detection probe, which never materializes image data (it captures
/// the bytes it uploads itself).
fn probe_fields(pasteboard: &NSPasteboard, image_lengths: bool) -> Probe {
    let types = types_of(pasteboard);
    let (image_png_len, image_tiff_len) = if image_lengths {
        (
            image_len(pasteboard, &types, crate::TYPE_PNG, &png_type()),
            image_len(pasteboard, &types, crate::TYPE_TIFF, &tiff_type()),
        )
    } else {
        (0, 0)
    };
    Probe {
        change_count: change_count_of(pasteboard),
        filenames: filenames_of(pasteboard),
        url_paths: url_paths_of(pasteboard),
        image_png_len,
        image_tiff_len,
        types,
    }
}

fn filenames_of(pasteboard: &NSPasteboard) -> Vec<String> {
    let Some(plist) = pasteboard.propertyListForType(&filenames_type()) else {
        return Vec::new();
    };
    // The filenames flavour is an NSArray of NSString; the generic
    // parameter cannot be downcast directly, so take the array as
    // `AnyObject` elements and downcast each element.
    let Some(array) = plist.downcast_ref::<NSArray<AnyObject>>() else {
        return Vec::new();
    };
    array
        .to_vec()
        .iter()
        .filter_map(|item| item.downcast_ref::<NSString>())
        .map(ToString::to_string)
        .collect()
}

#[expect(
    unsafe_code,
    reason = "readObjectsForClasses_options is unsafe; the classes array holds exactly NSURL::class (see SAFETY)"
)]
fn url_paths_of(pasteboard: &NSPasteboard) -> Vec<String> {
    let classes = NSArray::<AnyClass>::from_slice(&[NSURL::class()]);
    // SAFETY: `classes` holds exactly the NSURL class the method is
    // asked for, and `None` options (nil) is the documented
    // no-options form. The generic-erased result is downcast element
    // by element below.
    let Some(objects) = (unsafe { pasteboard.readObjectsForClasses_options(&classes, None) })
    else {
        return Vec::new();
    };
    objects
        .to_vec()
        .iter()
        .filter_map(|item| item.downcast_ref::<NSURL>())
        .filter_map(|url| url.path())
        .map(|path| path.to_string())
        .collect()
}

fn write_objects(
    objects: &[Retained<ProtocolObject<dyn NSPasteboardWriting>>],
) -> Result<(), PasteboardError> {
    let array = NSArray::from_retained_slice(objects);
    let pasteboard = general();
    pasteboard.clearContents();
    if pasteboard.writeObjects(&array) {
        Ok(())
    } else {
        Err(PasteboardError::WriteRefused(String::from(
            "writeObjects returned false",
        )))
    }
}

/// Re-encodes TIFF bytes as PNG through `NSBitmapImageRep` for
/// TIFF-only pasteboards. The re-encode is lossless over the same
/// bitmap rep, so the pixels are preserved by construction; only the
/// container bytes change. `None` when the TIFF cannot be decoded as
/// a bitmap rep or the PNG encode fails.
#[expect(
    unsafe_code,
    reason = "representationUsingType_properties is unsafe; the empty properties dictionary cannot mismatch the declared generic types (see SAFETY)"
)]
fn tiff_to_png(tiff: &NSData) -> Option<Vec<u8>> {
    let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), tiff)?;
    let properties = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
    // SAFETY: `properties` is the empty dictionary spelled with the
    // declared `NSBitmapImageRepPropertyKey`/`AnyObject` generics, so
    // no value can carry a mismatched type.
    let data =
        unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }?;
    let bytes = data.to_vec();
    has_png_signature(&bytes).then_some(bytes)
}

/// Runs the Finder-folder probe through the shared, platform-free
/// runner seam ([`crate::finder_folder_via`]): the snippet goes to
/// `osascript` on stdin under the bounded budget and its one-line POSIX
/// path answer is parsed there. Every failure reads as unresolved
/// (`None`); the caller falls back to the pasteboard delivery.
fn run_finder_folder_snippet() -> Option<PathBuf> {
    crate::finder_folder_via(|args, stdin, timeout| {
        crate::agent::run_bounded_with_stdin("osascript", args, stdin, timeout)
    })
}

/// The bytes of one captured `NSData` without copying them into a `Vec`:
/// the streaming snapshot hands them to the visitor and drops them before
/// the next flavour is captured.
#[expect(
    unsafe_code,
    reason = "NSData exposes its bytes only through an unsafe accessor; the local data is never mutated while the slice is borrowed (see SAFETY)"
)]
fn data_bytes(data: &NSData) -> &[u8] {
    // SAFETY: `data` is a freshly captured, immutable NSData owned by the
    // caller for the duration of the borrow; nothing mutates it while the
    // returned slice is alive (the visitor only writes it to disk).
    unsafe { data.as_bytes_unchecked() }
}

/// Publishes the built pasteboard items in one `writeObjects:` (the
/// shared tail of both restore forms): an empty list only clears.
fn publish_items(items: Vec<Retained<NSPasteboardItem>>) -> Result<(), PasteboardError> {
    let pasteboard = general();
    pasteboard.clearContents();
    if items.is_empty() {
        return Ok(());
    }
    let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = items
        .into_iter()
        .map(ProtocolObject::from_retained)
        .collect();
    let array = NSArray::from_retained_slice(&objects);
    if pasteboard.writeObjects(&array) {
        Ok(())
    } else {
        Err(PasteboardError::WriteRefused(String::from(
            "restore writeObjects returned false",
        )))
    }
}

/// The stateless macOS backend; each operation re-acquires the
/// general pasteboard.
pub struct MacPasteboard;

impl Pasteboard for MacPasteboard {
    fn backend_name(&self) -> &'static str {
        "macos-nspasteboard"
    }

    fn change_count(&self) -> Result<i64, PasteboardError> {
        Ok(change_count_of(&general()))
    }

    fn probe(&self) -> Result<Probe, PasteboardError> {
        Ok(probe_fields(&general(), true))
    }

    fn probe_detection(&self) -> Result<Probe, PasteboardError> {
        Ok(probe_fields(&general(), false))
    }

    fn drag_probe(&self) -> Result<Option<Probe>, PasteboardError> {
        let drag = drag();
        if types_of(&drag).is_empty() {
            return Ok(None);
        }
        Ok(Some(probe_fields(&drag, false)))
    }

    fn types(&self) -> Result<Vec<String>, PasteboardError> {
        Ok(types_of(&general()))
    }

    fn text(&self) -> Result<Option<String>, PasteboardError> {
        Ok(general()
            .stringForType(&string_type())
            .map(|text| text.to_string()))
    }

    fn write_text(&self, text: &str, stealth: bool) -> Result<(), PasteboardError> {
        let pasteboard = general();
        pasteboard.clearContents();
        let value = NSString::from_str(text);
        if !pasteboard.setString_forType(&value, &string_type()) {
            return Err(PasteboardError::WriteRefused(String::from(
                "setString returned false",
            )));
        }
        if stealth {
            // Empty strings under the three stealth markers, exactly
            // as the shell staged-paste snippet stages them, so
            // clipboard managers skip the staged text.
            let empty = NSString::from_str("");
            for marker in [
                crate::TYPE_TRANSIENT,
                crate::TYPE_AUTO_GENERATED,
                crate::TYPE_CONCEALED,
            ] {
                let marker_type = NSString::from_str(marker);
                pasteboard.setString_forType(&empty, &marker_type);
            }
        }
        Ok(())
    }

    fn write_files(&self, paths: &[PathBuf]) -> Result<(), PasteboardError> {
        if paths.is_empty() {
            return Err(PasteboardError::EmptyFilePaths);
        }
        let urls: Vec<Retained<NSURL>> = paths
            .iter()
            .map(|path| NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())))
            .collect();
        let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = urls
            .into_iter()
            .map(ProtocolObject::from_retained)
            .collect();
        write_objects(&objects)
    }

    fn image_png(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        let pasteboard = general();
        if let Some(data) = pasteboard.dataForType(&png_type()) {
            return Ok(Some(data.to_vec()));
        }
        // TIFF-only pasteboard: AppKit sources often publish only
        // TIFF. Convert in-process; a conversion failure reads as no
        // PNG, while `image_tiff` still exposes the raw TIFF.
        let Some(tiff) = pasteboard.dataForType(&tiff_type()) else {
            return Ok(None);
        };
        Ok(tiff_to_png(&tiff))
    }

    fn image_tiff(&self) -> Result<Option<Vec<u8>>, PasteboardError> {
        Ok(general()
            .dataForType(&tiff_type())
            .map(|data| data.to_vec()))
    }

    fn write_image_png(&self, png: &[u8]) -> Result<(), PasteboardError> {
        if !has_png_signature(png) {
            return Err(PasteboardError::InvalidImage);
        }
        let data = NSData::with_bytes(png);

        // Attempt 1 (primary): the PNG bytes go to the pasteboard
        // verbatim — an `NSPasteboardItem` carrying them under
        // `public.png`, published after `clearContents` (the
        // shell snapshot-restore trace: build the item, clear, then
        // `writeObjects:`; `write_objects` does the clear+write).
        // No decode and no TIFF re-encode happens on this path, and
        // `dataForType:` for PNG returns exactly these bytes.
        //
        // Attempt 2 (fallback, only when attempt 1 is refused —
        // `setData:forType:` false or `writeObjects:` false): an
        // `NSImage` decoded from the bytes, published with
        // `writeObjects:`. This stays last because an `NSImage`
        // write promises TIFF first and materializes it lazily: on
        // the live VM that path read back `png_len=0 tiff_len=0`
        // with `CGImageDestinationFinalize failed for output type
        // 'public.tiff'` (its input sample was also corrupt — see
        // `SAMPLE_PNG_1X1`), and the old nil-check fallback never
        // fired because lazy `NSImage` construction still returns
        // an image for undecodable bytes.
        let item = NSPasteboardItem::new();
        if item.setData_forType(&data, &png_type()) {
            let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
                vec![ProtocolObject::from_retained(item)];
            if write_objects(&objects).is_ok() {
                return Ok(());
            }
            // `writeObjects:` refused; the pasteboard was already
            // cleared by that attempt, so the fallback below simply
            // rewrites it wholesale.
        }
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
            let objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
                vec![ProtocolObject::from_retained(image)];
            return write_objects(&objects);
        }
        Err(PasteboardError::InvalidImage)
    }

    fn snapshot_flavors(&self) -> Result<PasteboardSnapshot, PasteboardError> {
        let pasteboard = general();
        let Some(items) = pasteboard.pasteboardItems() else {
            return Ok(PasteboardSnapshot::default());
        };
        let items = items.to_vec();
        let mut flavors = Vec::new();
        for (item_index, item) in items.iter().enumerate() {
            for ty in item.types().to_vec() {
                let type_name = ty.to_string();
                // Promised flavours are bound to a live owner process
                // and cannot be captured from a one-shot reader — the
                // shell snapshot skips exactly these types.
                if is_promised_flavor(&type_name) {
                    continue;
                }
                if let Some(data) = item.dataForType(&ty) {
                    flavors.push(SnapshotFlavor {
                        item_index,
                        type_name,
                        data: data.to_vec(),
                    });
                }
            }
        }
        Ok(PasteboardSnapshot {
            item_count: items.len(),
            flavors,
        })
    }

    fn restore_flavors(&self, flavors: &[SnapshotFlavor]) -> Result<(), PasteboardError> {
        // One item per consecutive item_index group (see
        // `crate::group_flavors`), mirroring the shell restore's
        // manifest walk. `setData:forType:` results are ignored
        // there too; only the final `writeObjects:` gates the
        // restore.
        let mut items: Vec<Retained<NSPasteboardItem>> = Vec::new();
        for group in crate::group_flavors(flavors) {
            let item = NSPasteboardItem::new();
            for flavor in group {
                let data = NSData::with_bytes(&flavor.data);
                let ty = NSString::from_str(&flavor.type_name);
                item.setData_forType(&data, &ty);
            }
            items.push(item);
        }
        publish_items(items)
    }

    fn visit_flavors(
        &self,
        visit: &mut dyn FnMut(usize, &str, &[u8]) -> bool,
    ) -> Result<usize, PasteboardError> {
        let pasteboard = general();
        let Some(items) = pasteboard.pasteboardItems() else {
            return Ok(0);
        };
        let items = items.to_vec();
        'items: for (item_index, item) in items.iter().enumerate() {
            for ty in item.types().to_vec() {
                let type_name = ty.to_string();
                // Promised flavours are bound to a live owner process
                // and cannot be captured from a one-shot reader.
                if is_promised_flavor(&type_name) {
                    continue;
                }
                if let Some(data) = item.dataForType(&ty)
                    && !visit(item_index, &type_name, data_bytes(&data))
                {
                    break 'items;
                }
            }
        }
        Ok(items.len())
    }

    fn restore_flavors_from(
        &self,
        next: &mut dyn FnMut() -> Option<SnapshotFlavor>,
    ) -> Result<(), PasteboardError> {
        // One item built at a time as the caller reads its bins: only
        // the items AppKit keeps for the final writeObjects stay alive,
        // never a second full copy of the snapshot.
        let mut items: Vec<Retained<NSPasteboardItem>> = Vec::new();
        crate::for_each_flavor_group(next, |group| {
            let item = NSPasteboardItem::new();
            for flavor in group {
                let data = NSData::with_bytes(&flavor.data);
                let ty = NSString::from_str(&flavor.type_name);
                item.setData_forType(&data, &ty);
            }
            items.push(item);
        });
        publish_items(items)
    }

    fn frontmost_bundle_id(&self) -> Result<Option<String>, PasteboardError> {
        let workspace = NSWorkspace::sharedWorkspace();
        Ok(workspace
            .frontmostApplication()
            .and_then(|app| app.bundleIdentifier())
            .map(|bundle_id| bundle_id.to_string()))
    }

    fn finder_frontmost_folder(&self) -> Result<Option<PathBuf>, PasteboardError> {
        // Cheap gate first (the agent gates the same way before
        // calling): scripting Finder only when it is frontmost
        // keeps the spawn off every non-Finder delivery.
        if !self
            .frontmost_bundle_id()?
            .is_some_and(|bundle_id| is_finder_bundle_id(&bundle_id))
        {
            return Ok(None);
        }
        Ok(run_finder_folder_snippet())
    }

    fn frontmost(&self) -> Result<Option<FrontmostApp>, PasteboardError> {
        let workspace = NSWorkspace::sharedWorkspace();
        let Some(app) = workspace.frontmostApplication() else {
            return Ok(None);
        };
        // The shell snippet leaves missing bundle/name as empty
        // strings and an unparseable pid as 0; `processIdentifier`
        // reports -1 for an application without a pid, which the
        // agent's report formatter sanitizes the same way.
        Ok(Some(FrontmostApp {
            bundle_id: app
                .bundleIdentifier()
                .map_or_else(String::new, |bundle_id| bundle_id.to_string()),
            name: app
                .localizedName()
                .map_or_else(String::new, |name| name.to_string()),
            pid: i64::from(app.processIdentifier()),
        }))
    }
}
