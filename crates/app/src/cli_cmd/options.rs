//! Typed per-command option groups for the `--cli` surface.
//!
//! [`Flags`](super::Flags) carries the flags every command shares plus one
//! [`CommandOptions`] value: the option group of the command being run, or
//! [`CommandOptions::None`] when the command line gave no per-command option.
//! Replacing the union of per-command fields with one tagged value is what
//! closes the "silently ignored option" bug class: a new option flag has to
//! be added to a variant here, which in turn forces the parser, the pipe
//! request (`crate::pipe_proto::Request::options`) and every consumer to
//! handle it. The union it replaces dropped `--channel` and `--extended-l2`
//! across the pipe twice without a compile error.
//!
//! # Conflict rule
//!
//! Two flags of *different* groups on one command line (e.g. `--channel
//! alpha` together with `--extended-l2`) are a usage error, recorded as
//! [`CommandOptions::Conflict`]: letting the last group win would silently
//! ignore the other option, which is exactly the bug this type exists to
//! close. Flags of the *same* group combine, and the last one wins inside
//! the group (`--extended-l2 --no-extended-l2` means off).
//!
//! A single group that does not apply to the chosen command (today
//! `vm start --channel alpha`) is still parsed and then ignored, exactly as
//! before; only an unparseable value or a conflict is a usage error
//! regardless of the command, through [`CommandOptions::usage_error`].
//!
//! # Wire representation
//!
//! The enum is **internally tagged** (`{"kind": "<variant>"}`, tags in
//! kebab-case, field names kept as written) so a pipe request stays readable:
//!
//! ```json
//! {"kind":"keymap","keymap":null,"invalid":false}
//! {"kind":"update-check","channel":"alpha","invalid":false}
//! {"kind":"compact","extended_l2":false,"compress":true}
//! {"kind":"data-migrate","check":true,"skip_cache":false,"delete_old":false,"repair_only":false}
//! {"kind":"conflict","first":"--keymap","second":"--channel"}
//! ```
//!
//! [`CommandOptions::None`] is skipped on the wire (see
//! `Request::options`), so a request without per-command options encodes
//! exactly as it did before the field existed.

use reims_core::prelude::KeymapConfig;

use crate::update_check::UpdateChannel;

/// The per-command options of one `--cli` invocation.
///
/// One variant per option group; [`Self::None`] is the default and also what
/// a consumer sees when the command line selected a group that does not apply
/// to its command (the permissive rule in the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum CommandOptions {
    /// No per-command option was given, or the group given does not apply.
    #[default]
    None,
    /// `key` options: `--keymap <raw|mac>`.
    Keymap {
        /// Explicit preset; `None` leaves the VM's saved keymap in place.
        keymap: Option<KeymapConfig>,
        /// `--keymap` carried a value that is neither `raw` nor `mac`.
        invalid: bool,
    },
    /// `update check` options: `--channel <stable|alpha|dev>`.
    UpdateCheck {
        /// Explicit channel; `None` follows the saved `ui_settings.toml` one.
        channel: Option<UpdateChannel>,
        /// `--channel` carried a value that names no channel.
        invalid: bool,
    },
    /// `compact` / `disk compact` options: `--extended-l2`/`--no-extended-l2`
    /// and `--compress`.
    Compact {
        /// `Some(true)` from `--extended-l2`, `Some(false)` from
        /// `--no-extended-l2`, `None` defers to the saved `vm.toml` choice.
        extended_l2: Option<bool>,
        /// `--compress`: rewrite clusters with zstd compression.
        #[serde(default)]
        compress: bool,
    },
    /// `data migrate` options: `--check`, `--skip-cache`, `--delete-old`,
    /// `--repair-only`.
    DataMigrate(DataMigrateOptions),
    /// Two flags of different option groups on one command line; a usage
    /// error naming both.
    Conflict {
        /// Flag that selected the first group.
        first: String,
        /// Flag that selected the second, conflicting group.
        second: String,
    },
}

/// The `data migrate` switches (`--check`, `--skip-cache`, `--delete-old`,
/// `--repair-only`), all `false` unless given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct DataMigrateOptions {
    /// Only preflight the migration: plan, gates and sizes, no copying.
    pub check: bool,
    /// Drop the downloadable engine archives from the copy.
    pub skip_cache: bool,
    /// Delete the old data folder after a verified copy (needs `--yes`).
    pub delete_old: bool,
    /// Only repair stored paths against the current root, no destination.
    pub repair_only: bool,
}

impl CommandOptions {
    /// Explicit `--keymap` preset, when the keymap group applies.
    pub(crate) fn keymap(&self) -> Option<&KeymapConfig> {
        match self {
            Self::Keymap { keymap, .. } => keymap.as_ref(),
            _ => None,
        }
    }

    /// Explicit `--channel`, when the update-check group applies.
    pub(crate) fn update_channel(&self) -> Option<UpdateChannel> {
        match self {
            Self::UpdateCheck { channel, .. } => *channel,
            _ => None,
        }
    }

    /// Explicit extended-L2 choice, when the compact group applies.
    pub(crate) fn extended_l2(&self) -> Option<bool> {
        match self {
            Self::Compact { extended_l2, .. } => *extended_l2,
            _ => None,
        }
    }

    /// Whether `--compress` was given on the compact command line.
    pub(crate) fn compress(&self) -> bool {
        match self {
            Self::Compact { compress, .. } => *compress,
            _ => false,
        }
    }

    /// The `data migrate` switches; every field is `false` unless that group
    /// applies.
    pub(crate) fn data_migrate(&self) -> DataMigrateOptions {
        match self {
            Self::DataMigrate(options) => *options,
            _ => DataMigrateOptions::default(),
        }
    }

    /// Whether no option group was selected.
    pub(crate) fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// The usage error for an unparseable option value or a conflict of two
    /// option groups, independent of the command being run. `None` when the
    /// options parsed cleanly.
    pub(crate) fn usage_error(&self) -> Option<String> {
        match self {
            Self::Keymap { invalid: true, .. } => {
                Some(String::from("--keymap requires a value: raw or mac"))
            }
            Self::UpdateCheck { invalid: true, .. } => {
                Some(String::from("--channel expects one of: stable, alpha, dev"))
            }
            Self::Conflict { first, second } => Some(format!(
                "{first} and {second} are options of different commands and cannot be combined"
            )),
            _ => None,
        }
    }
}

/// Which option group one `--cli` flag belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OptionGroup {
    Keymap,
    UpdateCheck,
    Compact,
    DataMigrate,
}

impl OptionGroup {
    /// The empty variant of this group, before any of its flags apply.
    fn empty(self) -> CommandOptions {
        match self {
            Self::Keymap => CommandOptions::Keymap {
                keymap: None,
                invalid: false,
            },
            Self::UpdateCheck => CommandOptions::UpdateCheck {
                channel: None,
                invalid: false,
            },
            Self::Compact => CommandOptions::Compact {
                extended_l2: None,
                compress: false,
            },
            Self::DataMigrate => CommandOptions::DataMigrate(DataMigrateOptions::default()),
        }
    }
}

/// Accumulates the option flags seen while parsing one command line.
///
/// Starts at [`CommandOptions::None`]: the first option flag selects its
/// group, later flags of the same group update that variant, and the first
/// flag of a different group turns the result into
/// [`CommandOptions::Conflict`]. After a conflict every later option flag is
/// ignored, so the first pair is the one reported.
#[derive(Debug, Default)]
pub(super) struct OptionsBuilder {
    options: CommandOptions,
    /// The group selected first, and the flag that selected it.
    first: Option<(&'static str, OptionGroup)>,
}

impl OptionsBuilder {
    /// Slot for one flag of `group`; `None` when it conflicts with the group
    /// already selected (the conflict is recorded here) or when a conflict
    /// was already recorded (later flags are ignored, so the first pair is
    /// the one reported).
    fn slot(&mut self, group: OptionGroup, flag: &'static str) -> Option<&mut CommandOptions> {
        if matches!(self.options, CommandOptions::Conflict { .. }) {
            return None;
        }
        match self.first {
            None => {
                self.first = Some((flag, group));
                self.options = group.empty();
                Some(&mut self.options)
            }
            Some((_, current)) if current == group => Some(&mut self.options),
            Some((first, _)) => {
                self.options = CommandOptions::Conflict {
                    first: first.to_owned(),
                    second: flag.to_owned(),
                };
                None
            }
        }
    }

    /// `--keymap [VALUE]`: a value that names neither preset (or a missing
    /// value) marks the group invalid instead of failing the parse here, so
    /// the caller can answer with a usage error. The last value wins inside
    /// the group: a later valid value also clears an earlier invalid mark.
    pub(super) fn keymap(&mut self, value: Option<&str>) {
        let Some(options) = self.slot(OptionGroup::Keymap, "--keymap") else {
            return;
        };
        let CommandOptions::Keymap { keymap, invalid } = options else {
            return;
        };
        match value.and_then(|value| KeymapConfig::from_preset_name(value).ok()) {
            Some(preset) => {
                *keymap = Some(preset);
                *invalid = false;
            }
            None => *invalid = true,
        }
    }

    /// `--channel [VALUE]`, with the same last-wins invalid-value rule as
    /// [`Self::keymap`].
    pub(super) fn channel(&mut self, value: Option<&str>) {
        let Some(options) = self.slot(OptionGroup::UpdateCheck, "--channel") else {
            return;
        };
        let CommandOptions::UpdateCheck { channel, invalid } = options else {
            return;
        };
        match value.and_then(UpdateChannel::parse) {
            Some(parsed) => {
                *channel = Some(parsed);
                *invalid = false;
            }
            None => *invalid = true,
        }
    }

    /// `--extended-l2` (`enabled`) or `--no-extended-l2` (`!enabled`).
    pub(super) fn extended_l2(&mut self, enabled: bool) {
        let flag = if enabled {
            "--extended-l2"
        } else {
            "--no-extended-l2"
        };
        let Some(options) = self.slot(OptionGroup::Compact, flag) else {
            return;
        };
        if let CommandOptions::Compact { extended_l2, .. } = options {
            *extended_l2 = Some(enabled);
        }
    }

    /// `--compress` on the compact option group.
    pub(super) fn compress(&mut self) {
        let Some(options) = self.slot(OptionGroup::Compact, "--compress") else {
            return;
        };
        if let CommandOptions::Compact { compress, .. } = options {
            *compress = true;
        }
    }

    /// Slot for one `data migrate` flag; `None` on a conflict.
    pub(super) fn data_migrate(&mut self, flag: &'static str) -> Option<&mut DataMigrateOptions> {
        match self.slot(OptionGroup::DataMigrate, flag)? {
            CommandOptions::DataMigrate(options) => Some(options),
            _ => None,
        }
    }

    /// The options this command line selected.
    pub(super) fn finish(self) -> CommandOptions {
        self.options
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandOptions, DataMigrateOptions, OptionGroup, OptionsBuilder};
    use crate::update_check::UpdateChannel;

    #[test]
    fn one_group_combines_and_the_last_flag_wins_inside_it() {
        let mut builder = OptionsBuilder::default();
        builder.data_migrate("--check").expect("group").check = true;
        builder
            .data_migrate("--skip-cache")
            .expect("same group")
            .skip_cache = true;
        builder
            .data_migrate("--delete-old")
            .expect("same group")
            .delete_old = true;
        builder
            .data_migrate("--repair-only")
            .expect("same group")
            .repair_only = true;
        assert_eq!(
            builder.finish().data_migrate(),
            DataMigrateOptions {
                check: true,
                skip_cache: true,
                delete_old: true,
                repair_only: true,
            }
        );

        let mut builder = OptionsBuilder::default();
        builder.extended_l2(true);
        builder.extended_l2(false);
        assert_eq!(builder.finish().extended_l2(), Some(false));
    }

    #[test]
    fn a_second_group_becomes_a_conflict_naming_both_flags() {
        let mut builder = OptionsBuilder::default();
        builder.channel(Some("alpha"));
        builder.extended_l2(true);
        let options = builder.finish();
        assert_eq!(
            options,
            CommandOptions::Conflict {
                first: String::from("--channel"),
                second: String::from("--extended-l2"),
            }
        );
        let message = options.usage_error().expect("conflict is a usage error");
        assert!(message.contains("--channel"), "{message}");
        assert!(message.contains("--extended-l2"), "{message}");

        // Later flags (same or third group) never rewrite the first pair.
        let mut builder = OptionsBuilder::default();
        builder.channel(Some("alpha"));
        builder.extended_l2(true);
        assert!(
            builder.data_migrate("--check").is_none(),
            "a conflicting line stops accepting flags"
        );
        assert_eq!(
            builder.finish(),
            CommandOptions::Conflict {
                first: String::from("--channel"),
                second: String::from("--extended-l2"),
            }
        );
    }

    #[test]
    fn a_bad_value_keeps_the_group_and_marks_it_invalid() {
        let mut builder = OptionsBuilder::default();
        builder.keymap(Some("mac"));
        builder.keymap(Some("bogus"));
        let options = builder.finish();
        assert!(options.keymap().is_some(), "the last good value survives");
        assert!(
            options
                .usage_error()
                .is_some_and(|m| m.contains("--keymap"))
        );

        let mut builder = OptionsBuilder::default();
        builder.channel(None);
        assert!(
            builder
                .finish()
                .usage_error()
                .is_some_and(|m| m.contains("--channel"))
        );
    }

    /// Inside one group the last value wins consistently: a later valid
    /// value clears an earlier invalid marker, and a later invalid value
    /// marks the group invalid (keeping the last good value).
    #[test]
    fn the_last_value_wins_over_an_earlier_invalid_one() {
        use reims_core::prelude::KeymapConfig;

        // invalid -> valid: no usage error, the valid value applies.
        let mut builder = OptionsBuilder::default();
        builder.keymap(Some("bogus"));
        builder.keymap(Some("mac"));
        let options = builder.finish();
        assert_eq!(options.keymap(), Some(&KeymapConfig::macos()));
        assert_eq!(options.usage_error(), None);

        let mut builder = OptionsBuilder::default();
        builder.channel(Some("bogus"));
        builder.channel(Some("alpha"));
        let options = builder.finish();
        assert_eq!(options.update_channel(), Some(UpdateChannel::Alpha));
        assert_eq!(options.usage_error(), None);

        // valid -> invalid: the group is a usage error again.
        let mut builder = OptionsBuilder::default();
        builder.keymap(Some("mac"));
        builder.keymap(Some("bogus"));
        let options = builder.finish();
        assert_eq!(options.keymap(), Some(&KeymapConfig::macos()));
        assert!(
            options
                .usage_error()
                .is_some_and(|message| message.contains("--keymap"))
        );

        let mut builder = OptionsBuilder::default();
        builder.channel(Some("alpha"));
        builder.channel(None);
        let options = builder.finish();
        assert_eq!(options.update_channel(), Some(UpdateChannel::Alpha));
        assert!(
            options
                .usage_error()
                .is_some_and(|message| message.contains("--channel"))
        );
    }

    #[test]
    fn the_empty_group_is_the_variant_of_its_group() {
        for group in [
            OptionGroup::Keymap,
            OptionGroup::UpdateCheck,
            OptionGroup::Compact,
            OptionGroup::DataMigrate,
        ] {
            let mut builder = OptionsBuilder::default();
            let options = builder.slot(group, "--flag");
            assert!(options.is_some(), "{group:?} selects its own group");
            assert_eq!(
                builder.finish(),
                group.empty(),
                "{group:?} must start empty"
            );
        }
    }

    #[test]
    fn accessors_are_permissive_for_a_group_that_does_not_apply() {
        let options = CommandOptions::UpdateCheck {
            channel: Some(UpdateChannel::Alpha),
            invalid: false,
        };
        assert_eq!(options.update_channel(), Some(UpdateChannel::Alpha));
        assert_eq!(options.keymap(), None);
        assert_eq!(options.extended_l2(), None);
        assert_eq!(options.data_migrate(), DataMigrateOptions::default());
        assert!(options.usage_error().is_none());
        assert!(!options.is_none());
        assert!(CommandOptions::None.is_none());
    }
}
