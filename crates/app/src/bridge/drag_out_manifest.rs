//! The guest drag manifest the launcher's drag-ingress watcher parses.
//!
//! The guest agent uploads `reims-drag-manifest.txt` into a portal staging
//! directory before the dragged files. The simple format is `id=<batch>` then
//! `name=<portal upload name>` / `size=<bytes>` pairs for flat files. A drag
//! that carries folders also writes `extended=1`, `item=<top-level name>`,
//! `dir=<relative folder path>` and a `path=<relative file path>` after each
//! file's size; those three logical values are percent-encoded per `/`
//! component so any original macOS name (spaces, punctuation, hidden files,
//! Unicode) survives the line format. Upload names stay portal filenames: the
//! guest picks a safe synthetic one whenever the original is refused there.
//!
//! The watcher decodes the logical tree, validates it, and maps each
//! component to a name the host filesystem can store: only characters Windows
//! refuses become `_`, trailing spaces/dots and reserved device names are
//! made safe, and collisions get macOS ` copy` names. The engine then receives
//! top-level items inside the exchange directory.

use std::collections::{HashMap, HashSet, VecDeque};

/// The most top-level items one drag may list.
pub(super) const ITEMS_MAX: usize = 64;
/// The most files one drag may upload.
pub(super) const FILES_MAX: usize = 1024;
/// The most folders one drag may create.
pub(super) const DIRS_MAX: usize = 2048;
/// The most bytes the manifest's files may declare together: 16 GiB.
pub(super) const BYTES_MAX: u64 = 16 << 30;
/// The longest logical path a manifest may name, in bytes.
const PATH_BYTES_MAX: usize = 1024;
/// The longest single decoded name component, matching the shared name cap.
const COMPONENT_BYTES_MAX: usize = 255;

/// One uploaded file the manifest names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ManifestFile {
    /// Flat name the portal stores the bytes under.
    pub(super) upload_name: String,
    /// File size in bytes.
    pub(super) size: u64,
    /// Relative path inside the staged drag, `/` separated.
    pub(super) logical: String,
}

/// A parsed drag manifest, with logical names already mapped to host-safe
/// names the watcher can stage under the exchange directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Manifest {
    /// The guest batch number; also the portal upload id.
    pub(super) batch: u64,
    /// Top-level names (files and folders) the engine drags, in order.
    pub(super) items: Vec<String>,
    /// Every folder path inside the staged drag, top-level folders included.
    pub(super) dirs: Vec<String>,
    /// Every uploaded file, mapped to its logical path.
    pub(super) files: Vec<ManifestFile>,
}

struct CurrentFile {
    name: String,
    size: Option<u64>,
    path: Option<String>,
}

impl CurrentFile {
    fn finish(self, files: &mut Vec<ManifestFile>, extended: bool) -> Option<()> {
        let size = self.size?;
        let logical = if extended {
            self.path?
        } else {
            self.name.clone()
        };
        files.push(ManifestFile {
            upload_name: self.name,
            size,
            logical,
        });
        Some(())
    }
}

/// Parses and validates one manifest body; `None` for anything malformed or
/// outside the policy bounds.
pub(super) fn parse(text: &str) -> Option<Manifest> {
    let mut batch: Option<u64> = None;
    let mut extended: Option<bool> = None;
    let mut items: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    let mut files: Vec<ManifestFile> = Vec::new();
    let mut current: Option<CurrentFile> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("id=") {
            if batch.is_some() {
                return None;
            }
            let id = value.parse().ok()?;
            if id == 0 {
                return None;
            }
            batch = Some(id);
        } else if let Some(value) = line.strip_prefix("extended=") {
            if extended.is_some() || current.is_some() || items.len() + dirs.len() + files.len() > 0
            {
                return None;
            }
            if value != "1" {
                return None;
            }
            extended = Some(true);
        } else if let Some(value) = line.strip_prefix("item=") {
            extended?;
            let decoded = decode_component(value)?;
            if items.len() >= ITEMS_MAX {
                return None;
            }
            items.push(decoded);
        } else if let Some(value) = line.strip_prefix("dir=") {
            extended?;
            let decoded = decode_path(value)?;
            if dirs.len() >= DIRS_MAX {
                return None;
            }
            dirs.push(decoded);
        } else if let Some(value) = line.strip_prefix("name=") {
            if let Some(previous) = current.take() {
                previous.finish(&mut files, extended.unwrap_or(false))?;
            }
            if files.len() >= FILES_MAX || !valid_upload_name(value) {
                return None;
            }
            current = Some(CurrentFile {
                name: value.to_owned(),
                size: None,
                path: None,
            });
        } else if let Some(value) = line.strip_prefix("size=") {
            let file = current.as_mut()?;
            if file.size.is_some() {
                return None;
            }
            file.size = Some(value.parse().ok()?);
        } else {
            let value = line.strip_prefix("path=")?;
            extended?;
            let file = current.as_mut()?;
            if file.path.is_some() {
                return None;
            }
            file.path = Some(decode_path(value)?);
        }
    }
    if let Some(last) = current.take() {
        last.finish(&mut files, extended.unwrap_or(false))?;
    }
    let batch = batch?;
    let mut items = if extended.unwrap_or(false) {
        items
    } else {
        files
            .iter()
            .map(|file| file.logical.clone())
            .collect::<Vec<_>>()
    };
    if items.is_empty() || items.len() > ITEMS_MAX || files.is_empty() && dirs.is_empty() {
        return None;
    }
    validate_structure(&items, &dirs, &files)?;
    let (mapped_items, mapped_dirs, mapped_files) = map_to_host(items, dirs, files)?;
    validate_structure(&mapped_items, &mapped_dirs, &mapped_files)?;
    items = mapped_items;
    items.shrink_to_fit();
    Some(Manifest {
        batch,
        items,
        dirs: mapped_dirs,
        files: mapped_files,
    })
}

/// Checks the manifest's tree: unique names, every path rooted at a listed
/// top-level item, every parent folder listed, and no path both folder and
/// file.
fn validate_structure(items: &[String], dirs: &[String], files: &[ManifestFile]) -> Option<()> {
    let mut item_set: HashSet<&str> = HashSet::new();
    for item in items {
        if !item_set.insert(item.as_str()) {
            return None;
        }
    }
    let mut dir_set: HashSet<&str> = HashSet::new();
    for dir in dirs {
        if !dir_set.insert(dir.as_str()) {
            return None;
        }
    }
    for dir in dirs {
        let parts: Vec<&str> = dir.split('/').collect();
        let top = *parts.first()?;
        if !item_set.contains(top) {
            return None;
        }
        let mut prefix = String::new();
        for (index, part) in parts.iter().enumerate().take(parts.len().saturating_sub(1)) {
            if index > 0 {
                prefix.push('/');
            }
            prefix.push_str(part);
            if !dir_set.contains(prefix.as_str()) {
                return None;
            }
        }
    }
    let mut file_set: HashSet<&str> = HashSet::new();
    let mut upload_set: HashSet<&str> = HashSet::new();
    let mut total = 0u64;
    for file in files {
        if !file_set.insert(file.logical.as_str()) || !upload_set.insert(file.upload_name.as_str())
        {
            return None;
        }
        if dir_set.contains(file.logical.as_str()) {
            return None;
        }
        let top = file.logical.split('/').next()?;
        if !item_set.contains(top) {
            return None;
        }
        if let Some((parent, _)) = file.logical.rsplit_once('/')
            && !dir_set.contains(parent)
        {
            return None;
        }
        total = total.checked_add(file.size)?;
        if total > BYTES_MAX {
            return None;
        }
    }
    for item in items {
        if !dir_set.contains(item.as_str()) && !file_set.contains(item.as_str()) {
            return None;
        }
    }
    Some(())
}

/// Whether `name` is a Windows reserved device name even with an extension.
fn reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    (upper.starts_with("COM") || upper.starts_with("LPT"))
        && upper.len() == 4
        && upper.as_bytes()[3].is_ascii_digit()
}

/// Whether `value` may be a portal upload filename: the shared clipboard-name
/// policy plus the portal's no-leading-dot rule and Windows device names.
fn valid_upload_name(value: &str) -> bool {
    reims_guest_bridge::is_valid_clipboard_name(value)
        && !value.starts_with('.')
        && !reserved_device_name(value)
}

/// Decodes `%XX` escapes to UTF-8, refusing a stray `%` or bad hex digit.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[index + 1])?;
            let low = hex_value(bytes[index + 2])?;
            out.push(high * 16 + low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// One decoded logical component: non-empty, within the component cap, not
/// `.`/`..`, and never a path separator or NUL even after decoding.
fn decode_component(value: &str) -> Option<String> {
    let decoded = percent_decode(value)?;
    if decoded.is_empty()
        || decoded.len() > COMPONENT_BYTES_MAX
        || decoded == "."
        || decoded == ".."
        || decoded.contains('/')
        || decoded.contains('\0')
    {
        return None;
    }
    Some(decoded)
}

/// One decoded `/`-separated relative path: every segment passes
/// [`decode_component`] and the whole decoded path fits the path cap.
fn decode_path(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > PATH_BYTES_MAX * 3 {
        return None;
    }
    let parts = value
        .split('/')
        .map(decode_component)
        .collect::<Option<Vec<_>>>()?;
    let joined = parts.join("/");
    (joined.len() <= PATH_BYTES_MAX).then_some(joined)
}

/// Maps the manifest's logical tree to names the host filesystem can store:
/// each component is sanitized for Windows, and collisions inside one folder
/// get macOS ` copy` names. The mapping is deterministic across items, dirs
/// and files so the staged tree keeps the manifest's shape.
fn map_to_host(
    items: Vec<String>,
    dirs: Vec<String>,
    files: Vec<ManifestFile>,
) -> Option<(Vec<String>, Vec<String>, Vec<ManifestFile>)> {
    let mut top_map: HashMap<String, String> = HashMap::new();
    let mut used_top: Vec<String> = Vec::new();
    let mut mapped_items = Vec::with_capacity(items.len());
    for raw in &items {
        let safe = unique_host_name(&windows_safe_component(raw), &mut used_top);
        top_map.insert(raw.clone(), safe.clone());
        mapped_items.push(safe);
    }
    let dir_set: HashSet<&str> = dirs.iter().map(String::as_str).collect();
    let mut dir_map: HashMap<String, String> = HashMap::new();
    let mut roots: VecDeque<String> = VecDeque::new();
    for raw in &items {
        if dir_set.contains(raw.as_str()) {
            dir_map.insert(raw.clone(), top_map.get(raw)?.clone());
        }
    }
    let mut child_dirs: HashMap<String, Vec<String>> = HashMap::new();
    for raw in &dirs {
        if raw.contains('/') {
            let (parent, _) = raw.rsplit_once('/')?;
            child_dirs
                .entry(parent.to_owned())
                .or_default()
                .push(raw.clone());
        } else {
            roots.push_back(raw.clone());
        }
    }
    let mut child_files: HashMap<String, Vec<usize>> = HashMap::new();
    let mut mapped_logical = vec![String::new(); files.len()];
    for (index, file) in files.iter().enumerate() {
        if let Some((parent, _)) = file.logical.rsplit_once('/') {
            child_files
                .entry(parent.to_owned())
                .or_default()
                .push(index);
        } else {
            mapped_logical[index] = top_map.get(&file.logical)?.clone();
        }
    }
    while let Some(parent_raw) = roots.pop_front() {
        let parent_mapped = dir_map.get(&parent_raw)?.clone();
        let mut used: Vec<String> = Vec::new();
        let children = child_dirs.remove(&parent_raw).unwrap_or_default();
        for raw_child in children {
            let (_, name) = raw_child.rsplit_once('/')?;
            let safe = unique_host_name(&windows_safe_component(name), &mut used);
            let mapped = format!("{parent_mapped}/{safe}");
            dir_map.insert(raw_child.clone(), mapped);
            roots.push_back(raw_child);
        }
        let files_here = child_files.remove(&parent_raw).unwrap_or_default();
        for index in files_here {
            let (_, name) = files[index].logical.rsplit_once('/')?;
            let safe = unique_host_name(&windows_safe_component(name), &mut used);
            mapped_logical[index] = format!("{parent_mapped}/{safe}");
        }
    }
    if !child_dirs.is_empty() || !child_files.is_empty() {
        return None;
    }
    let mut mapped_dirs = Vec::with_capacity(dirs.len());
    for raw in &dirs {
        mapped_dirs.push(dir_map.get(raw)?.clone());
    }
    let mut mapped_files = files;
    for (file, logical) in mapped_files.iter_mut().zip(mapped_logical) {
        file.logical = logical;
    }
    Some((mapped_items, mapped_dirs, mapped_files))
}

/// One component mapped to a name Windows can store: only characters Windows
/// refuses (controls and `<>:"/\|?*`) become `_`, leading spaces and trailing
/// spaces/dots are changed so the host keeps them, reserved device names gain
/// `_`, and every other Unicode letter, emoji, internal space and leading dot
/// stays as is.
fn windows_safe_component(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
            {
                '_'
            } else {
                character
            }
        })
        .collect();
    let leading_spaces = out.bytes().take_while(|&byte| byte == b' ').count();
    if leading_spaces > 0 {
        out.replace_range(..leading_spaces, &"_".repeat(leading_spaces));
    }
    while out.ends_with(' ') || out.ends_with('.') {
        out.pop();
        out.push('_');
    }
    if out.is_empty() {
        out.push('_');
    }
    if out == "." || out == ".." {
        out = "_".repeat(out.len());
    }
    if reserved_device_name(&out) {
        match out.find('.') {
            Some(at) => out.insert(at, '_'),
            None => out.push('_'),
        }
    }
    clamp_name(out)
}

/// The first name for `base` not in `used` (base itself, then macOS
/// ` copy`/` copy N`), always within the component cap and Windows-valid.
fn unique_host_name(base: &str, used: &mut Vec<String>) -> String {
    let mut candidate = base.to_owned();
    let mut counter = 1u32;
    while used.contains(&candidate) {
        candidate = copy_name(base, counter);
        counter = counter.saturating_add(1);
    }
    used.push(candidate.clone());
    candidate
}

fn copy_name(base: &str, counter: u32) -> String {
    let suffix = if counter == 1 {
        String::from(" copy")
    } else {
        format!(" copy {counter}")
    };
    let (stem, extension) = match base.rfind('.') {
        Some(index) if index > 0 => (&base[..index], &base[index..]),
        _ => (base, ""),
    };
    if extension.len() + suffix.len() >= COMPONENT_BYTES_MAX {
        let budget = COMPONENT_BYTES_MAX.saturating_sub(suffix.len());
        let mut head = base.to_owned();
        truncate_on_char_boundary(&mut head, budget);
        return clamp_name(format!("{head}{suffix}"));
    }
    let budget = COMPONENT_BYTES_MAX.saturating_sub(extension.len() + suffix.len());
    let mut stem_part = stem.to_owned();
    truncate_on_char_boundary(&mut stem_part, budget);
    clamp_name(format!("{stem_part}{suffix}{extension}"))
}

fn clamp_name(mut name: String) -> String {
    truncate_on_char_boundary(&mut name, COMPONENT_BYTES_MAX);
    while name.ends_with(' ') || name.ends_with('.') {
        name.pop();
        name.push('_');
    }
    if name.is_empty() {
        name.push('_');
    }
    name
}

fn truncate_on_char_boundary(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut cut = max;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flat_format_round_trips() {
        let manifest =
            parse("id=7\nname=a.txt\nsize=3\nname=b.mp4\nsize=13515053\n").expect("manifest");
        assert_eq!(manifest.batch, 7);
        assert_eq!(manifest.items, vec!["a.txt", "b.mp4"]);
        assert!(manifest.dirs.is_empty());
        assert_eq!(
            manifest.files,
            vec![
                ManifestFile {
                    upload_name: "a.txt".to_owned(),
                    size: 3,
                    logical: "a.txt".to_owned(),
                },
                ManifestFile {
                    upload_name: "b.mp4".to_owned(),
                    size: 13515053,
                    logical: "b.mp4".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn an_extended_format_keeps_folders_and_paths() {
        let text = "id=9\nextended=1\nitem=Folder\nitem=top.txt\ndir=Folder\ndir=Folder/empty\ndir=Folder/sub\nname=u1\nsize=3\npath=Folder/a.txt\nname=u2\nsize=4\npath=Folder/sub/b.txt\nname=u3\nsize=1\npath=top.txt\n";
        let manifest = parse(text).expect("extended manifest");
        assert_eq!(manifest.batch, 9);
        assert_eq!(manifest.items, vec!["Folder", "top.txt"]);
        assert_eq!(manifest.dirs, vec!["Folder", "Folder/empty", "Folder/sub"]);
        assert_eq!(manifest.files.len(), 3);
        assert_eq!(manifest.files[0].logical, "Folder/a.txt");
        assert_eq!(manifest.files[2].logical, "top.txt");
    }

    #[test]
    fn percent_encoded_paths_and_host_mapping_carry_any_name() {
        let text = "id=14\nextended=1\nitem=Untitled%20Folder\nitem=.DS_Store\nitem=CON\nitem=trail.\nitem=%20lead\nitem=a%3Ab.txt\nitem=a_b.txt\ndir=Untitled%20Folder\ndir=Untitled%20Folder/Sub%20Dir\nname=drag-upload-0\nsize=1\npath=Untitled%20Folder/.DS_Store\nname=drag-upload-1\nsize=2\npath=Untitled%20Folder/a%3Ab%0A.txt\nname=drag-upload-2\nsize=3\npath=Untitled%20Folder/Sub%20Dir/%D0%BE%D1%82%D1%87%D1%91%D1%82%20%F0%9F%91%A8%E2%80%8D%F0%9F%91%A9%E2%80%8D%F0%9F%91%A7.txt\nname=drag-upload-3\nsize=4\npath=.DS_Store\nname=drag-upload-4\nsize=5\npath=CON\nname=drag-upload-5\nsize=6\npath=trail.\nname=drag-upload-6\nsize=7\npath=%20lead\nname=drag-upload-7\nsize=8\npath=a%3Ab.txt\nname=drag-upload-8\nsize=9\npath=a_b.txt\n";
        let manifest = parse(text).expect("manifest");
        assert_eq!(
            manifest.items,
            vec![
                "Untitled Folder",
                ".DS_Store",
                "CON_",
                "trail_",
                "_lead",
                "a_b.txt",
                "a_b copy.txt"
            ]
        );
        assert_eq!(
            manifest.dirs,
            vec!["Untitled Folder", "Untitled Folder/Sub Dir"]
        );
        assert_eq!(manifest.files[0].logical, "Untitled Folder/.DS_Store");
        assert_eq!(manifest.files[1].logical, "Untitled Folder/a_b_.txt");
        assert_eq!(
            manifest.files[2].logical,
            "Untitled Folder/Sub Dir/отчёт 👨‍👩‍👧.txt"
        );
        assert_eq!(manifest.files[3].logical, ".DS_Store");
        assert_eq!(manifest.files[4].logical, "CON_");
        assert_eq!(manifest.files[5].logical, "trail_");
        assert_eq!(manifest.files[6].logical, "_lead");
        assert_eq!(manifest.files[7].logical, "a_b.txt");
        assert_eq!(manifest.files[8].logical, "a_b copy.txt");
        let unicode_upload =
            parse("id=2\nname=отчёт.txt\nsize=1\n").expect("unicode upload name passes");
        assert_eq!(unicode_upload.items, vec!["отчёт.txt"]);
    }

    #[test]
    fn malformed_or_unsafe_manifests_are_refused() {
        for bad in [
            "",
            "id=0\nname=a.txt\nsize=1\n",
            "id=1\nname=a.txt\n",
            "id=1\nname=../evil\nsize=1\n",
            "id=1\nname=a.txt\nsize=x\n",
            "id=1\nname=.DS_Store\nsize=1\n",
            "id=1\nname=CON\nsize=1\n",
            "id=1\nname=con.txt\nsize=1\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=../escape\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=Folder/../escape\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=Folder//a\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=Folder/a%GG.txt\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=Folder/a%2\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder\nname=u\nsize=1\npath=Folder/a%00.txt\n",
            "id=1\nextended=1\nitem=Folder%2FBad\ndir=Folder%2FBad\nname=u\nsize=1\npath=Folder%2FBad/a\n",
            "id=1\nextended=1\nitem=Folder\ndir=Folder/Sub\nname=u\nsize=1\npath=Folder/a\n",
            "id=1\nextended=1\nitem=Other\ndir=Other\nname=u\nsize=1\npath=Folder/a\n",
            "id=1\nextended=1\nitem=A\nitem=A\ndir=A\n",
            "id=1\nextended=1\nitem=A\ndir=A\nname=u\nsize=1\npath=A\n",
            "id=1\nname=a.txt\nsize=1\nname=a.txt\nsize=1\n",
        ] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }
}
