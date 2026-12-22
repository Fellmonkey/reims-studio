//! Localization: locale registry, system-language detection and the Fluent
//! translator the whole UI renders through.
//!
//! # Design (see `docs/I18N.md`)
//!
//! * Strings live in `.ftl` bundles under `locales/`, embedded at compile
//!   time (`include_str!`). Translators never touch the disk, so the
//!   portable folder needs no extra files and a broken bundle cannot brick
//!   startup.
//! * English is the source locale and the runtime fallback: a key missing
//!   from the active bundle is formatted from English. A completeness test
//!   keeps every shipped bundle at 100% coverage, so the fallback is a
//!   safety net, not the norm.
//! * [`Locale`] can only name a registry entry, so a stale or hand-edited
//!   `ui_settings.toml` can never select a bundle that does not exist.
//! * Adding a language is: drop a new `.ftl` bundle, add one
//!   [`LocaleInfo`] row (tag, names, source) and translate — no code paths
//!   change. Adding a string is: one key in `en.ftl`, its translation, done.

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use unic_langid::LanguageIdentifier;

const EN_FTL: &str = include_str!("locales/en.ftl");
const RU_FTL: &str = include_str!("locales/ru.ftl");
const ES_FTL: &str = include_str!("locales/es.ftl");
const FR_FTL: &str = include_str!("locales/fr.ftl");
const DE_FTL: &str = include_str!("locales/de.ftl");
const PT_BR_FTL: &str = include_str!("locales/pt-BR.ftl");
const AR_FTL: &str = include_str!("locales/ar.ftl");

/// Writing direction of a locale's layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Left-to-right (Latin, Cyrillic, CJK scripts).
    Ltr,
    /// Right-to-left (Arabic, Hebrew scripts): frame and per-widget
    /// layout mirrors — rail/sidebar side, footer control order,
    /// card headings, label/value rows, picker rows.
    Rtl,
}

/// One shipped locale: everything the language picker needs to offer it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocaleInfo {
    /// BCP 47 tag (`"en"`, `"ru"`, `"pt-BR"`); also the persisted value.
    pub tag: &'static str,
    /// Name in the language itself, for the picker ("Русский").
    pub native_name: &'static str,
    /// English name, for people who cannot read the native name.
    pub english_name: &'static str,
    /// Embedded Fluent source for this locale.
    pub source: &'static str,
    /// Layout direction for frame- and widget-level mirroring.
    pub direction: Direction,
}

/// Locales offered in the picker, in display order.
pub const AVAILABLE: &[LocaleInfo] = &[
    LocaleInfo {
        tag: "en",
        native_name: "English",
        english_name: "English",
        source: EN_FTL,
        direction: Direction::Ltr,
    },
    LocaleInfo {
        tag: "ru",
        native_name: "Русский",
        english_name: "Russian",
        source: RU_FTL,
        direction: Direction::Ltr,
    },
    LocaleInfo {
        tag: "es",
        native_name: "Español",
        english_name: "Spanish",
        source: ES_FTL,
        direction: Direction::Ltr,
    },
    LocaleInfo {
        tag: "fr",
        native_name: "Français",
        english_name: "French",
        source: FR_FTL,
        direction: Direction::Ltr,
    },
    LocaleInfo {
        tag: "de",
        native_name: "Deutsch",
        english_name: "German",
        source: DE_FTL,
        direction: Direction::Ltr,
    },
    LocaleInfo {
        tag: "pt-BR",
        native_name: "Português (Brasil)",
        english_name: "Portuguese (Brazil)",
        source: PT_BR_FTL,
        direction: Direction::Ltr,
    },
    LocaleInfo {
        tag: "ar",
        native_name: "العربية",
        english_name: "Arabic",
        source: AR_FTL,
        direction: Direction::Rtl,
    },
];

/// The fallback locale every other bundle falls back to.
pub const FALLBACK_TAG: &str = "en";

/// A shipped locale. The inner tag always names an [`AVAILABLE`] entry;
/// construct via `const` values, [`Locale::from_tag`] or
/// [`Locale::match_tag`], never from an unchecked string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Locale(&'static str);

impl Locale {
    /// English, the source and fallback locale.
    pub const ENGLISH: Self = Self("en");
    /// Russian.
    pub const RUSSIAN: Self = Self("ru");

    /// BCP 47 tag (`"en"`, `"ru"`).
    #[must_use]
    pub const fn tag(self) -> &'static str {
        self.0
    }

    /// Registry row for this locale.
    #[must_use]
    pub fn info(self) -> &'static LocaleInfo {
        AVAILABLE
            .iter()
            .find(|info| info.tag == self.0)
            .unwrap_or(&AVAILABLE[0])
    }

    /// Exact tag match (`"ru"` only), for persisted preferences.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        AVAILABLE
            .iter()
            .find(|info| info.tag.eq_ignore_ascii_case(tag.trim()))
            .map(|info| Self(info.tag))
    }

    /// Whether this locale's layout runs right-to-left.
    #[must_use]
    pub fn is_rtl(self) -> bool {
        matches!(self.info().direction, Direction::Rtl)
    }

    /// Whether rendered digits use the locale's own numeral system instead
    /// of ASCII digits. Arabic ships Eastern Arabic numerals (٠١٢…); every
    /// other shipped locale uses ASCII digits.
    #[must_use]
    pub fn uses_local_digits(self) -> bool {
        self.tag() == "ar"
    }

    /// Best match for a system tag such as `"ru-RU"` or `"en_US"`: exact
    /// first, then the primary language subtag — an entry's own primary
    /// subtag counts too, so `"pt-PT"` matches the `"pt-BR"` entry.
    /// `None` when no shipped locale speaks that language.
    #[must_use]
    pub fn match_tag(tag: &str) -> Option<Self> {
        Self::from_tag(tag).or_else(|| {
            let language = tag.trim().split(['-', '_']).next()?.trim();
            AVAILABLE
                .iter()
                .find(|info| {
                    info.tag.eq_ignore_ascii_case(language)
                        || info
                            .tag
                            .split('-')
                            .next()
                            .is_some_and(|primary| primary.eq_ignore_ascii_case(language))
                })
                .map(|info| Self(info.tag))
        })
    }
}

impl Default for Locale {
    fn default() -> Self {
        Self::ENGLISH
    }
}

/// The host's locale tag (`"ru-RU"`, `"en-US"`, …) as the OS reports it.
#[must_use]
pub fn detect_system_tag() -> Option<String> {
    sys_locale::get_locale()
}

/// Resolves the active locale: an explicit stored choice always wins, then
/// the system language when shipped, then the English fallback. Also
/// returns the shipped locale matching the system tag, if any, so the
/// picker can badge it.
#[must_use]
pub fn resolve(stored: Option<Locale>, system_tag: Option<&str>) -> (Locale, Option<Locale>) {
    let system = system_tag.and_then(Locale::match_tag);
    (stored.or(system).unwrap_or_default(), system)
}

/// Fluent arguments from `("name", value)` pairs — the one builder every
/// interpolated message goes through, so call sites never hand-roll
/// `FluentArgs` boilerplate.
#[must_use]
pub fn make_args<'a>(
    pairs: impl IntoIterator<Item = (&'a str, FluentValue<'a>)>,
) -> FluentArgs<'a> {
    let mut args = FluentArgs::new();
    for (name, value) in pairs {
        args.set(name, value);
    }
    args
}

/// A string argument (`{ $name }`).
#[must_use]
pub fn str_arg<'a>(value: &'a str) -> FluentValue<'a> {
    FluentValue::from(value)
}

/// An owned string argument (paths, formatted byte counts).
#[must_use]
pub fn owned_arg(value: String) -> FluentValue<'static> {
    FluentValue::from(value)
}

/// A number argument; Fluent formats it with locale grouping/plurals.
#[must_use]
pub fn num_arg(value: u64) -> FluentValue<'static> {
    FluentValue::from(i64::try_from(value).unwrap_or(i64::MAX))
}

/// The `welcome-greeting` of every shipped locale, parsed once.
///
/// The language picker renders one row per locale on every frame;
/// building a `Translator` per row would re-parse the whole bundle per
/// frame (visible as window stutter/flicker at tick rate). Greetings
/// never change at runtime, so they are resolved once here.
#[must_use]
pub fn greeting(locale: Locale) -> &'static str {
    static GREETINGS: std::sync::OnceLock<Vec<(Locale, String)>> = std::sync::OnceLock::new();
    let greetings = GREETINGS.get_or_init(|| {
        AVAILABLE
            .iter()
            .map(|info| {
                let locale = Locale(info.tag);
                (locale, Translator::new(locale).format("welcome-greeting"))
            })
            .collect()
    });
    greetings
        .iter()
        .find(|(candidate, _)| *candidate == locale)
        .map_or("", |(_, text)| text.as_str())
}

/// Rewrites ASCII digits to Eastern Arabic numerals (٠١٢٣٤٥٦٧٨٩).
///
/// Applied to finished renderings of locales whose numeral system is not
/// ASCII, so counts formatted by Fluent and numbers embedded in bundle
/// literals (ports, sizes, thresholds) all follow the locale. Technical
/// strings that bypass the translator (paths, commands) keep ASCII digits,
/// and so do digits inside text arguments (see [`format_args`]).
#[must_use]
pub fn localize_digits(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '0'..='9' => char::from_u32(0x0660 + ch as u32 - '0' as u32).unwrap_or(ch),
            _ => ch,
        })
        .collect()
}

/// First private-use codepoint of the ten that park a text argument's ASCII
/// digits while the rest of the rendering is localized.
const DIGIT_GUARD_BASE: u32 = 0xE000;

/// Parks every ASCII digit of a text argument in a private-use codepoint, so
/// [`localize_digits`] leaves argument text alone; [`restore_text_digits`]
/// puts them back.
fn guard_text_digits(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '0'..='9' => char::from_u32(DIGIT_GUARD_BASE + ch as u32 - '0' as u32).unwrap_or(ch),
            _ => ch,
        })
        .collect()
}

/// Inverse of [`guard_text_digits`].
fn restore_text_digits(text: &str) -> String {
    text.chars()
        .map(|ch| {
            let code = ch as u32;
            if (DIGIT_GUARD_BASE..DIGIT_GUARD_BASE + 10).contains(&code) {
                char::from_u32('0' as u32 + code - DIGIT_GUARD_BASE).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect()
}

/// [`FluentArgs`] with every text value's digits guarded: numeric values stay
/// numbers (their plural category and localized rendering are Fluent's job),
/// strings keep their digits verbatim after localization. The result owns
/// all its values (`'static`), so it can stand in for any argument set.
fn guarded_args(args: &FluentArgs<'_>) -> FluentArgs<'static> {
    let mut guarded = FluentArgs::new();
    for (name, value) in args.iter() {
        let value: FluentValue<'static> = match value {
            FluentValue::String(text) => {
                FluentValue::String(std::borrow::Cow::Owned(guard_text_digits(text)))
            }
            FluentValue::Number(number) => FluentValue::Number(number.clone()),
            FluentValue::Custom(custom) => FluentValue::Custom(custom.duplicate()),
            FluentValue::None => FluentValue::None,
            FluentValue::Error => FluentValue::Error,
        };
        guarded.set(name.to_owned(), value);
    }
    guarded
}

/// Formats messages for one locale, falling back to English per key.
///
/// Bundles are built once per language switch ([`Translator::new`]) and
/// kept in `crate::state::LocaleState`; view code only ever formats
/// through the active translator, so a switch re-renders every migrated
/// string on the next frame — no restart, no stale file cache.
pub struct Translator {
    locale: Locale,
    bundles: Vec<FluentBundle<FluentResource>>,
}

impl Translator {
    /// Builds the bundle chain for `locale`: the locale itself first
    /// (driving plural rules), English second as the per-key fallback.
    #[must_use]
    pub fn new(locale: Locale) -> Self {
        let mut bundles = vec![bundle_for(locale)];
        if locale != Locale::ENGLISH {
            bundles.push(bundle_for(Locale::ENGLISH));
        }
        Self { locale, bundles }
    }

    /// Locale this translator formats for.
    #[must_use]
    pub const fn locale(&self) -> Locale {
        self.locale
    }

    /// Whether any bundle in the chain defines `key`. Callers with a
    /// non-Fluent fallback (Doctor findings carry their English text)
    /// check first and format only when a translation exists.
    #[must_use]
    pub fn has(&self, key: &str) -> bool {
        self.bundles
            .iter()
            .any(|bundle| bundle.get_message(key).is_some())
    }

    /// Rewrites ASCII digits in `text` to this locale's numeral system
    /// (no-op for ASCII-digit locales). For strings formatted outside the
    /// bundles, e.g. step numbers built with `format!`.
    #[must_use]
    pub fn digits(&self, text: &str) -> String {
        if self.locale.uses_local_digits() {
            localize_digits(text)
        } else {
            text.to_owned()
        }
    }

    /// Formats `key` with no arguments. A key missing everywhere renders
    /// as the key itself — visible in screenshots, caught by tests —
    /// instead of panicking or going blank.
    #[must_use]
    pub fn format(&self, key: &str) -> String {
        self.format_args(key, None)
    }

    /// Formats `key` with `{ $arg }` placeables.
    ///
    /// A bundle that fails to format (a malformed pattern, a bad reference)
    /// falls back to the next bundle instead of rendering a partial string;
    /// a missing argument is the call site's omission, not a broken bundle,
    /// and keeps the ordinary partial rendering.
    #[must_use]
    pub fn format_args(&self, key: &str, args: Option<&FluentArgs<'_>>) -> String {
        let local_digits = self.locale.uses_local_digits();
        // Digits inside text arguments are data (paths, engine ids, error
        // text), not numbers to localize: park them while the rendering's
        // own digits become the locale's numerals.
        let guarded = if local_digits {
            args.map(guarded_args)
        } else {
            None
        };
        let args = guarded.as_ref().or(args);
        for (position, bundle) in self.bundles.iter().enumerate() {
            let Some(message) = bundle.get_message(key) else {
                continue;
            };
            let Some(pattern) = message.value() else {
                continue;
            };
            let mut errors = Vec::new();
            let rendered = bundle.format_pattern(pattern, args, &mut errors);
            let rendered = rendered.into_owned();
            let has_fallback = position + 1 < self.bundles.len();
            let unexpected = errors.iter().any(|error| !is_missing_argument(error));
            debug_assert!(
                !unexpected || has_fallback,
                "locale {}: formatting {key} failed: {errors:?}",
                self.locale.tag()
            );
            if unexpected && has_fallback {
                continue;
            }
            return if local_digits {
                restore_text_digits(&localize_digits(&rendered))
            } else {
                rendered
            };
        }
        key.to_owned()
    }

    /// Formats `key` with a `{ $count }` number argument — the one
    /// spelling every count, badge and verdict site used to hand-roll
    /// through [`make_args`]/[`num_arg`].
    #[must_use]
    pub fn format_count(&self, key: &str, value: u64) -> String {
        self.format_args(key, Some(&make_args([("count", num_arg(value))])))
    }

    /// Formats `key` with an `{ $error }` argument taken from anything
    /// displayable (transport, I/O and parse failures on worker threads),
    /// so call sites pass the error itself instead of pre-stringifying it.
    #[must_use]
    pub fn format_error(&self, key: &str, error: impl std::fmt::Display) -> String {
        self.format_args(
            key,
            Some(&make_args([("error", owned_arg(error.to_string()))])),
        )
    }

    /// [`format_error`](Self::format_error) wrapped as
    /// [`crate::AppError::Task`], for fallible helpers returning
    /// `AppResult` whose failures are background-task failures.
    pub(crate) fn task_error(&self, key: &str, error: impl std::fmt::Display) -> crate::AppError {
        crate::AppError::Task(self.format_error(key, error))
    }
}

/// Whether a format error is only a missing argument (the call site did not
/// pass every `{ $arg }` the pattern names), not a broken bundle. Such an
/// error renders a visible placeholder and would render the same in every
/// fallback bundle, so it is not worth falling back for.
fn is_missing_argument(error: &fluent_bundle::FluentError) -> bool {
    matches!(
        error,
        fluent_bundle::FluentError::ResolverError(
            fluent_bundle::resolver::errors::ResolverError::Reference(
                fluent_bundle::resolver::errors::ReferenceKind::Variable { .. }
            )
        )
    )
}

/// One parsed bundle. A malformed embedded source yields an empty bundle
/// (keys render as their names, English fallback covers the rest) rather
/// than a startup panic; load errors are `debug_assert!`ed so tests and
/// CI fail loudly on a broken bundle while a release build degrades to
/// the fallback instead of bricking startup.
fn bundle_for(locale: Locale) -> FluentBundle<FluentResource> {
    #[cfg(test)]
    note_bundle_parse();
    let tag = locale.tag();
    let langid: LanguageIdentifier = tag.parse().unwrap_or_default();
    let mut bundle = FluentBundle::new(vec![langid]);
    // No FSI/PDI isolating marks: iced layout and the status-line
    // truncation count visible characters, invisible marks would lie.
    bundle.set_use_isolating(false);
    match FluentResource::try_new(locale.info().source.to_owned()) {
        Ok(resource) => {
            if let Err(errors) = bundle.add_resource(resource) {
                // Not swallowed silently: a shipped bundle that fails to
                // load must fail tests/CI, even though release builds
                // keep the graceful per-key English fallback.
                debug_assert!(
                    errors.is_empty(),
                    "locale {tag}: embedded bundle failed to load: {errors:?}"
                );
            }
        }
        Err((_resource, errors)) => {
            debug_assert!(
                errors.is_empty(),
                "locale {tag}: embedded bundle failed to parse: {errors:?}"
            );
        }
    }
    bundle
}

#[cfg(test)]
thread_local! {
    /// Bundles parsed on this thread, so a test can pin that the bridge
    /// poll's happy path builds no translator.
    static BUNDLE_PARSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_bundle_parse() {
    BUNDLE_PARSES.with(|count| count.set(count.get().saturating_add(1)));
}

/// Bundles parsed on this test thread since the last reset.
#[cfg(test)]
pub(crate) fn bundle_parse_count() -> u64 {
    BUNDLE_PARSES.with(std::cell::Cell::get)
}

/// Zeroes this test thread's bundle-parse counter.
#[cfg(test)]
pub(crate) fn reset_bundle_parse_count() {
    BUNDLE_PARSES.with(|count| count.set(0));
}

#[cfg(test)]
mod tests {
    use super::{
        AVAILABLE, Locale, Translator, detect_system_tag, make_args, num_arg, owned_arg, resolve,
        str_arg,
    };
    use std::collections::BTreeSet;

    /// Keys declared in one bundle source, in file order.
    fn source_keys(source: &str) -> BTreeSet<String> {
        source
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    return None;
                }
                let (key, _) = line.split_once('=')?;
                let key = key.trim();
                // Continuation lines of multi-line values (select
                // variants) are indented and never start a key.
                if key.is_empty()
                    || !key
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                {
                    return None;
                }
                Some(key.to_owned())
            })
            .collect()
    }

    #[test]
    fn every_locale_translates_every_english_key() {
        let english = source_keys(AVAILABLE[0].source);
        assert!(!english.is_empty(), "en.ftl must declare keys");
        for info in AVAILABLE {
            assert_eq!(
                english,
                source_keys(info.source),
                "bundle {} must carry exactly the English key set",
                info.tag
            );
            let translator = Translator::new(Locale::from_tag(info.tag).expect("registry tag"));
            for key in &english {
                let rendered = translator.format(key);
                assert_ne!(rendered, *key, "{key} untranslated in {}", info.tag);
                assert!(!rendered.is_empty(), "{key} empty in {}", info.tag);
            }
        }
    }

    #[test]
    fn fallback_locale_is_english_and_registered_first() {
        assert_eq!(AVAILABLE[0].tag, "en");
        assert_eq!(Locale::default(), Locale::ENGLISH);
    }

    #[test]
    fn tag_matching_is_exact_then_primary_subtag() {
        assert_eq!(Locale::from_tag("ru"), Some(Locale::RUSSIAN));
        assert_eq!(Locale::from_tag("RU"), Some(Locale::RUSSIAN));
        assert_eq!(Locale::from_tag("ru-RU"), None);
        assert_eq!(Locale::match_tag("ru-RU"), Some(Locale::RUSSIAN));
        assert_eq!(Locale::match_tag("ru_RU"), Some(Locale::RUSSIAN));
        assert_eq!(Locale::match_tag("en-US"), Some(Locale::ENGLISH));
        assert_eq!(Locale::match_tag("ar-EG"), Locale::from_tag("ar"));
        assert_eq!(Locale::match_tag("pt-PT"), Locale::from_tag("pt-BR"));
        assert_eq!(Locale::match_tag("pt-BR"), Locale::from_tag("pt-BR"));
        assert_eq!(Locale::match_tag("ja-JP"), None);
        assert_eq!(Locale::match_tag(""), None);
        assert_eq!(Locale::match_tag("  sv-SE "), None);
    }

    #[test]
    fn resolve_prefers_stored_then_system_then_fallback() {
        assert_eq!(
            resolve(Some(Locale::ENGLISH), Some("ru-RU")),
            (Locale::ENGLISH, Some(Locale::RUSSIAN)),
            "an explicit choice beats the system"
        );
        assert_eq!(
            resolve(None, Some("ru-RU")),
            (Locale::RUSSIAN, Some(Locale::RUSSIAN))
        );
        assert_eq!(resolve(None, Some("ja-JP")), (Locale::ENGLISH, None));
        assert_eq!(
            resolve(None, Some("ar-EG")),
            (
                Locale::from_tag("ar").expect("arabic"),
                Locale::from_tag("ar")
            )
        );
        assert_eq!(resolve(None, None), (Locale::ENGLISH, None));
    }

    #[test]
    fn arguments_interpolate_and_missing_keys_stay_visible() {
        let english = Translator::new(Locale::ENGLISH);
        let rendered = english.format_args(
            "setup-step-of",
            Some(&make_args([
                ("current", fluent_bundle::FluentValue::from(2_i64)),
                ("total", fluent_bundle::FluentValue::from(5_i64)),
            ])),
        );
        assert_eq!(rendered, "Step 2 of 5");
        assert_eq!(english.format("no-such-key"), "no-such-key");

        let russian = Translator::new(Locale::RUSSIAN);
        let rendered = russian.format_args(
            "language-system-unsupported",
            Some(&make_args([("tag", owned_arg(String::from("de-DE")))])),
        );
        assert!(rendered.contains("de-DE"), "{rendered}");
        // The borrowed-string helper round-trips through the same path.
        let rendered = russian.format_args(
            "language-no-match",
            Some(&make_args([("query", str_arg("abc"))])),
        );
        assert!(rendered.contains("abc"), "{rendered}");
    }

    #[test]
    fn greetings_are_the_locales_own_words() {
        // The picker reads each row's greeting from that row's bundle.
        let hello = Translator::new(Locale::ENGLISH).format("welcome-greeting");
        let privet = Translator::new(Locale::RUSSIAN).format("welcome-greeting");
        assert!(!hello.is_empty() && !privet.is_empty());
        assert_ne!(hello, privet);
    }

    #[test]
    fn plurals_follow_each_locales_rules() {
        let english = Translator::new(Locale::ENGLISH);
        let one = |tr: &Translator, n: u64| {
            tr.format_args("doctor-blockers", Some(&make_args([("count", num_arg(n))])))
        };
        assert_eq!(one(&english, 1), "1 blocker");
        assert_eq!(one(&english, 5), "5 blockers");
        let russian = Translator::new(Locale::RUSSIAN);
        assert_eq!(one(&russian, 1), "1 блокер");
        assert_eq!(one(&russian, 3), "3 блока");
        assert_eq!(one(&russian, 7), "7 блокеров");
        let arabic = Translator::new(Locale::from_tag("ar").expect("arabic registered"));
        assert_eq!(one(&arabic, 0), "لا عوائق");
        assert_eq!(one(&arabic, 1), "عائق واحد");
        assert_eq!(one(&arabic, 2), "عائقان");
        assert_eq!(one(&arabic, 4), "٤ عوائق");
        assert_eq!(one(&arabic, 15), "١٥ عائقًا");
        assert_eq!(one(&arabic, 200), "٢٠٠ عائق");
    }

    #[test]
    fn count_error_and_task_helpers_match_the_format_args_spellings() {
        let english = Translator::new(Locale::ENGLISH);
        // format_count is exactly the old hand-rolled count closure.
        assert_eq!(english.format_count("doctor-blockers", 1), "1 blocker");
        assert_eq!(
            english.format_count("doctor-blockers", 5),
            english.format_args("doctor-blockers", Some(&make_args([("count", num_arg(5))])),)
        );
        // format_error renders any Display error under `{ $error }`.
        assert_eq!(
            english.format_error("vm-invalid-ram", "bogus"),
            english.format_args(
                "vm-invalid-ram",
                Some(&make_args([("error", owned_arg(String::from("bogus")))])),
            )
        );
        assert_eq!(
            english.format_error("vm-invalid-ram", "bogus"),
            "invalid RAM: bogus"
        );
        // task_error wraps the same rendering as an AppError::Task.
        let task = english.task_error("vm-kexts-list", "nope");
        assert!(matches!(task, crate::AppError::Task(_)), "{task:?}");
        assert_eq!(
            task.to_string(),
            english.format_error("vm-kexts-list", "nope")
        );
    }

    #[test]
    fn system_tag_detection_never_panics() {
        // The host's actual tag is environment-dependent; only the
        // contract (optional, usable) is asserted.
        if let Some(tag) = detect_system_tag() {
            assert!(!tag.is_empty());
            let _ = Locale::match_tag(&tag);
        }
    }

    /// Arabic localizes numbers and literal digits, but a text argument's
    /// digits are data (a size, a path, an id) and stay ASCII.
    #[test]
    fn arabic_localizes_numbers_but_not_digits_inside_text_arguments() {
        let arabic = Translator::new(Locale::from_tag("ar").expect("arabic registered"));
        let rendered = arabic.format_args(
            "act-progress-line",
            Some(&make_args([
                ("pct", num_arg(42)),
                ("done", owned_arg(String::from("1234 KiB"))),
                ("total", owned_arg(String::from("5678 KiB"))),
            ])),
        );
        assert!(rendered.contains("٤٢"), "{rendered}");
        assert!(rendered.contains("1234 KiB"), "{rendered}");
        assert!(rendered.contains("5678 KiB"), "{rendered}");
    }

    /// A bundle whose pattern cannot be formatted falls through to the next
    /// bundle instead of rendering its partial text.
    #[test]
    fn a_broken_bundle_falls_back_to_the_next_one() {
        let mut broken =
            fluent_bundle::FluentBundle::new(vec!["ru".parse().expect("valid langid")]);
        broken
            .add_resource(
                fluent_bundle::FluentResource::try_new(String::from(
                    "k = Broken { missing-message }",
                ))
                .expect("resource parses"),
            )
            .expect("resource loads");
        let mut english =
            fluent_bundle::FluentBundle::new(vec!["en".parse().expect("valid langid")]);
        english
            .add_resource(
                fluent_bundle::FluentResource::try_new(String::from("k = English fallback"))
                    .expect("resource parses"),
            )
            .expect("resource loads");
        let translator = Translator {
            locale: Locale::RUSSIAN,
            bundles: vec![broken, english],
        };
        assert_eq!(translator.format("k"), "English fallback");
    }
}
