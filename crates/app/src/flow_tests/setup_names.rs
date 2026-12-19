//! Version-driven VM-name tests for the setup flow: an untouched default
//! name follows the selected macOS version, a name the user edited never
//! does. Split out of `setup.rs` to keep it under the reviewable-size
//! ratchet.

use crate::Field;
use crate::apply_edit;
use crate::test_support::boot_with_root;

#[test]
fn the_untouched_vm_name_follows_the_selected_version() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    // The wizard seeds macOS `tahoe` (26), whose marketing name is Tahoe.
    assert_eq!(studio.form.macos_version, "tahoe");
    assert_eq!(
        studio.vm.name,
        crate::macos_version::default_vm_name("tahoe")
    );
    assert_eq!(studio.vm.name, "macos-tahoe");

    apply_edit(&mut studio, Field::MacVersion, String::from("27.0"));
    assert_eq!(studio.vm.name, "macos", "27.x has no marketing name yet");

    apply_edit(&mut studio, Field::MacVersion, String::from("15.2"));
    assert_eq!(studio.vm.name, "macos-sequoia");

    apply_edit(&mut studio, Field::MacVersion, String::from("tahoe"));
    assert_eq!(studio.vm.name, "macos-tahoe");

    apply_edit(&mut studio, Field::MacVersion, String::from("latest"));
    assert_eq!(studio.vm.name, "macos", "latest resolves later");

    apply_edit(&mut studio, Field::MacVersion, String::from("26.4.1"));
    assert_eq!(studio.vm.name, "macos-tahoe");
}

#[test]
fn a_user_edited_vm_name_is_never_overwritten_by_a_version_edit() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut studio = boot_with_root(directory.path());
    apply_edit(&mut studio, Field::VmName, String::from("my-mac"));
    for version in ["27.0", "15.2", "latest", "26.4"] {
        apply_edit(&mut studio, Field::MacVersion, version.to_owned());
        assert_eq!(studio.vm.name, "my-mac", "version {version:?}");
        assert_eq!(studio.form.macos_version, version);
    }
}
