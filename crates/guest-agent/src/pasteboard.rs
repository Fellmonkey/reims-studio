//! Pasteboard flavour grouping shared by the restore backends.
//!
//! Both the fake pasteboard and the macOS backend publish captured
//! flavours item by item; these helpers keep the grouping in one place so
//! they cannot disagree. Split out of `lib.rs` to keep that file under the
//! reviewable-size ratchet.

use crate::SnapshotFlavor;

/// Groups captured flavours by consecutive `item_index`: one group
/// per run of equal indices, in order (a non-consecutive repeat of
/// an earlier index starts a fresh group, exactly like the shell
/// restore's manifest walk). Shared by the fake's restore and the
/// macOS backend's restore so both publish identical groupings.
#[must_use]
pub(crate) fn group_flavors(flavors: &[SnapshotFlavor]) -> Vec<Vec<&SnapshotFlavor>> {
    let mut groups: Vec<Vec<&SnapshotFlavor>> = Vec::new();
    let mut current: Option<usize> = None;
    for flavor in flavors {
        if current != Some(flavor.item_index) {
            groups.push(Vec::new());
            current = Some(flavor.item_index);
        }
        if let Some(group) = groups.last_mut() {
            group.push(flavor);
        }
    }
    groups
}

/// Pulls a flavour stream (`Pasteboard::restore_flavors_from`) and
/// hands out one pasteboard-item group at a time: the same consecutive
/// `item_index` grouping as [`group_flavors`], materialized only while
/// the group is being published. A restore therefore never holds the
/// whole snapshot in its own memory, just the item it is building.
pub(crate) fn for_each_flavor_group(
    next: &mut dyn FnMut() -> Option<SnapshotFlavor>,
    mut publish: impl FnMut(Vec<SnapshotFlavor>),
) {
    let mut group: Vec<SnapshotFlavor> = Vec::new();
    let mut current: Option<usize> = None;
    while let Some(flavor) = next() {
        if current != Some(flavor.item_index) && !group.is_empty() {
            publish(std::mem::take(&mut group));
        }
        current = Some(flavor.item_index);
        group.push(flavor);
    }
    if !group.is_empty() {
        publish(group);
    }
}
