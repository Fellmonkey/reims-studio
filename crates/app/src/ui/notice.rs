//! Status notices: a message with a tone, either as a live Fluent key (with
//! typed arguments) or as finished text captured when the notice was made.
//!
//! The GUI renders [`NoticeText::Key`] through the active translator at
//! frame time, so a language switch re-renders a notice that is already
//! stored in [`crate::Studio`] instead of freezing the language it was
//! created in. [`NoticeText::Text`] is the legacy shape (finished string):
//! it stays so untouched producers compile, and the architecture suite
//! ratchets its remaining users down.
//!
//! [`Tone`] lives here with the notice because every consumer of the tone
//! also renders the notice; [`crate::ui::theme`] re-exports both.

use crate::i18n::{self, Translator};
use fluent_bundle::FluentValue;
use std::fmt;

/// Semantic tone of a status message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Neutral information.
    Info,
    /// Successful action.
    Success,
    /// Advisory finding.
    Warning,
    /// Blocking failure.
    Error,
}

/// One Fluent argument carried by a stored notice.
///
/// Typed instead of a pre-built `FluentArgs`: `FluentArgs` is not `Clone`,
/// and notices are cloned through `Message` and the toast store. Numbers
/// stay numbers so Fluent picks each locale's plural form and numerals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeArg {
    /// Finished text for `{ $name }`: paths, labels, or an English detail
    /// (a subprocess or contract error) that stays untranslated.
    Text(String),
    /// A number for `{ $name }`, formatted by the receiving locale.
    Number(u64),
}

impl NoticeArg {
    /// A text argument.
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    /// A numeric argument.
    pub const fn number(value: u64) -> Self {
        Self::Number(value)
    }

    /// Renders as a Fluent value borrowing this argument's text.
    fn fluent(&self) -> FluentValue<'_> {
        match self {
            Self::Text(text) => FluentValue::from(text.as_str()),
            Self::Number(value) => i18n::num_arg(*value),
        }
    }
}

/// The text of a notice: a live key with arguments, or finished text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeText {
    /// A Fluent message key resolved through the active translator at
    /// render time, with typed `{ $arg }` values.
    Key {
        /// Bundle key (see `en.ftl`).
        key: String,
        /// Placeholder values, in call-site order.
        args: Vec<(&'static str, NoticeArg)>,
    },
    /// Finished text captured when the notice was created.
    ///
    /// Migration debt: a stored string cannot follow a language switch.
    /// New status sites use [`NoticeText::key`] / [`NoticeText::key_args`];
    /// the architecture suite keeps the remaining `Text` producers on a
    /// shrinking allowlist.
    Text(String),
}

impl NoticeText {
    /// A key without placeholders.
    pub fn key(key: impl Into<String>) -> Self {
        Self::Key {
            key: key.into(),
            args: Vec::new(),
        }
    }

    /// A key with `{ $name }` placeholders.
    pub fn key_args(
        key: impl Into<String>,
        args: impl IntoIterator<Item = (&'static str, NoticeArg)>,
    ) -> Self {
        Self::Key {
            key: key.into(),
            args: args.into_iter().collect(),
        }
    }

    /// Finished text captured now: the one legacy constructor.
    ///
    /// Migration debt: the text cannot follow a language switch. New
    /// status/toast sites use [`Self::key`] / [`Self::key_args`]; the
    /// architecture suite counts legacy construction sites per file on a
    /// shrink-only baseline.
    pub fn legacy(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// Renders in `tr`'s locale. [`Self::Text`] is returned unchanged; a
    /// [`Self::Key`] is formatted now, against the current bundle.
    pub fn resolve(&self, tr: &Translator) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Key { key, args } if args.is_empty() => tr.format(key),
            Self::Key { .. } => self.resolve_with(tr, &[]),
        }
    }

    /// [`Self::resolve`] with additional placeholders supplied at render
    /// time (`extra` wins over a stored argument of the same name).
    ///
    /// The toaster uses this to resolve a stored sentence together with a
    /// separately stored action label, so both follow a language switch.
    pub fn resolve_with(&self, tr: &Translator, extra: &[(&str, &str)]) -> String {
        let Self::Key { key, args } = self else {
            return self.resolve(tr);
        };
        if args.is_empty() && extra.is_empty() {
            return tr.format(key);
        }
        let mut values: Vec<(&str, FluentValue<'_>)> = args
            .iter()
            .filter(|(name, _)| !extra.iter().any(|(extra, _)| extra == name))
            .map(|(name, arg)| (*name, arg.fluent()))
            .collect();
        values.extend(
            extra
                .iter()
                .map(|(name, value)| (*name, FluentValue::from(*value))),
        );
        tr.format_args(key, Some(&i18n::make_args(values)))
    }
}

/// Compatibility shims for string-typed APIs (`Toast::new`, `Store::push`,
/// …): they are legacy construction by another spelling. The architecture
/// suite counts the enclosing constructor calls per file, so an implicit
/// conversion cannot hide a new legacy site.
impl From<String> for NoticeText {
    fn from(text: String) -> Self {
        Self::legacy(text)
    }
}

impl From<&str> for NoticeText {
    fn from(text: &str) -> Self {
        Self::legacy(text)
    }
}

impl fmt::Display for NoticeText {
    /// Debug/assertion form: the finished text, or the key of a live
    /// message (the arguments are not resolved without a locale).
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => formatter.write_str(text),
            Self::Key { key, .. } => formatter.write_str(key),
        }
    }
}

#[cfg(test)]
fn english() -> Translator {
    // Per call on purpose: `Translator` holds Fluent's non-`Sync` memoizer,
    // so it cannot live in a process-wide cache; assertions are cheap.
    Translator::new(crate::i18n::Locale::ENGLISH)
}

#[cfg(test)]
impl NoticeText {
    /// Test helper for existing English-pinned assertions: matches the
    /// finished text, or the English rendering of a live key (tests assert
    /// English wording, see `docs/I18N.md`).
    pub(crate) fn contains(&self, needle: &str) -> bool {
        self.resolve(&english()).contains(needle)
    }
}

#[cfg(test)]
impl std::ops::Deref for NoticeText {
    type Target = str;

    /// Test compatibility view for `Option::as_deref` assertions: the
    /// finished text, or the key of a live message (never a resolved
    /// sentence). Kept until the remaining callers migrate; prefer
    /// `resolve` in new tests.
    fn deref(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Key { key, .. } => key,
        }
    }
}

#[cfg(test)]
impl PartialEq<&str> for NoticeText {
    /// Test compatibility comparison against English-pinned expectations:
    /// finished text compares literally, a live key compares by its English
    /// rendering (a Russian assertion must resolve the notice itself).
    fn eq(&self, other: &&str) -> bool {
        self.resolve(&english()) == *other
    }
}

/// A status message with an explicit tone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Severity of the message.
    pub tone: Tone,
    /// Message text: a live key or finished legacy text.
    pub text: NoticeText,
}

impl Notice {
    /// Creates an informational notice from finished text.
    ///
    /// Legacy constructor: prefer [`Notice::key`] so the notice follows a
    /// language switch.
    pub fn info(text: impl Into<String>) -> Self {
        Self::with_tone(Tone::Info, text)
    }

    /// Creates a success notice from finished text (legacy).
    pub fn success(text: impl Into<String>) -> Self {
        Self::with_tone(Tone::Success, text)
    }

    /// Creates a warning notice from finished text (legacy).
    pub fn warning(text: impl Into<String>) -> Self {
        Self::with_tone(Tone::Warning, text)
    }

    /// Creates an error notice from finished text (legacy).
    pub fn error(text: impl Into<String>) -> Self {
        Self::with_tone(Tone::Error, text)
    }

    /// Creates a notice carrying the given tone from finished text
    /// (legacy).
    pub fn with_tone(tone: Tone, text: impl Into<String>) -> Self {
        Self {
            tone,
            text: NoticeText::legacy(text),
        }
    }

    /// Creates a notice carrying `text` (live key or legacy text).
    pub fn localized(tone: Tone, text: NoticeText) -> Self {
        Self { tone, text }
    }

    /// Creates a notice from a Fluent key, resolved at render time.
    pub fn key(tone: Tone, key: impl Into<String>) -> Self {
        Self::localized(tone, NoticeText::key(key))
    }

    /// Creates a notice from a Fluent key with `{ $arg }` values.
    pub fn key_args(
        tone: Tone,
        key: impl Into<String>,
        args: impl IntoIterator<Item = (&'static str, NoticeArg)>,
    ) -> Self {
        Self::localized(tone, NoticeText::key_args(key, args))
    }

    /// An error notice for a key with an `{ $error }` argument: the typed
    /// counterpart of `LocaleState::tr_error`.
    pub fn key_error(key: impl Into<String>, error: impl fmt::Display) -> Self {
        Self::key_args(
            Tone::Error,
            key,
            [("error", NoticeArg::text(error.to_string()))],
        )
    }

    /// Renders in `tr`'s locale; legacy text is returned verbatim.
    pub fn resolve(&self, tr: &Translator) -> String {
        self.text.resolve(tr)
    }
}

#[cfg(test)]
mod tests {
    use super::{Notice, NoticeArg, NoticeText, Tone};
    use crate::i18n::{Locale, Translator};

    #[test]
    fn a_key_notice_formats_in_every_locale() {
        let notice = Notice::key_args(
            Tone::Info,
            "act-completed-in",
            [("ms", NoticeArg::number(5))],
        );
        let english = notice.resolve(&Translator::new(Locale::ENGLISH));
        let russian = notice.resolve(&Translator::new(Locale::RUSSIAN));
        assert_eq!(english, "Completed in 5 ms");
        assert_eq!(russian, "Выполнено за 5 мс");
    }

    #[test]
    fn legacy_text_renders_verbatim_in_every_locale() {
        let notice = Notice::warning(String::from("raw detail"));
        assert_eq!(notice.tone, Tone::Warning);
        assert_eq!(notice.text, NoticeText::Text(String::from("raw detail")));
        assert_eq!(
            notice.resolve(&Translator::new(Locale::RUSSIAN)),
            "raw detail"
        );
    }

    #[test]
    fn a_missing_key_stays_visible_instead_of_blank() {
        // Built at run time so the i18n contract test does not read it as a
        // shipped key that should exist in en.ftl.
        let missing = ["no-such", "key"].join("-");
        let notice = Notice::key(Tone::Error, &missing);
        assert_eq!(notice.resolve(&Translator::new(Locale::ENGLISH)), missing);
    }
}
