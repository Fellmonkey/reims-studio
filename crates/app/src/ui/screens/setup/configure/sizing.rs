//! Host-derived bounds for the RAM, vCPU and disk sliders, the sliders
//! themselves and the resolution picker.

/// Minimum guest RAM, in MiB; below this macOS refuses to feel usable.
const MIN_RAM_MIB: u64 = 2048;
/// Headroom kept for the host when the RAM slider hits its maximum.
const RAM_HEADROOM_MIB: u64 = 2048;
/// Recommended guest RAM: macOS stays comfortable at 8 GiB with headroom.
const RECOMMENDED_RAM_MIB: u64 = 8 * 1024;
/// Share of the available memory recommended when the host has under 8 GiB.
const LOW_MEMORY_NUMERATOR: u64 = 3;
const LOW_MEMORY_DENOMINATOR: u64 = 4;
/// Standard vCPU recommendation cap, in physical cores.
const RECOMMENDED_VCPUS_CAP: usize = 8;
/// Fallback logical processors when no Doctor probe ran yet.
const FALLBACK_LOGICAL_CPUS: usize = 4;
/// Fallback physical cores when no Doctor probe ran yet.
const FALLBACK_PHYSICAL_CPUS: usize = 2;
/// Fallback free host memory when no Doctor probe ran yet.
const FALLBACK_AVAILABLE_MIB: u64 = 16 * 1024;
/// Minimum system disk size, in GiB (the contract's `DISK_SIZE_GIB_RANGE` start).
const MIN_DISK_SIZE_GIB: u64 = 32;
/// Recommended system disk size for a new VM, in GiB (the contract default).
const RECOMMENDED_DISK_SIZE_GIB: u64 = 128;
/// Free-space floor/assumption for the disk slider, in GiB: the slider top is
/// at least this even when the portable volume reports less (a thin qcow2
/// needs little host space up front), and it stands in when no volume free
/// space has been sampled yet.
const FALLBACK_FREE_DISK_GIB: u64 = 512;
/// Top of the disk slider, in GiB; larger sizes stay available in the
/// contract but are not offered as slider stops.
const DISK_SLIDER_MAX_GIB: u64 = 4096;
/// Disk slider step, in GiB.
const DISK_SLIDER_STEP_GIB: f32 = 32.0;
const GIB_BYTES: u64 = 1024 * 1024 * 1024;

use super::display::{DEFAULT_RESOLUTION, RESOLUTIONS};
use crate::ui::element::Ui;
use crate::ui::theme as t;
use crate::ui::widgets::field;
use crate::ui::{tokens, widgets};
use crate::{Field, Message, Studio};
use iced::advanced::Widget as _;
use iced::widget::{column, row, slider, text};
use iced::{Length, Theme};

/// Derived RAM bounds for one host-available-memory sample (MiB): the
/// slider/host top (available minus headroom, floored at the minimum) and
/// the recommended pick (8 GiB, or 3/4 of available below that, clamped
/// into the range). Pure, so the CLI's host defaults share the wizard's
/// math exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RamBounds {
    pub(crate) available_mib: u64,
    pub(crate) max_mib: u64,
    pub(crate) recommended_mib: u64,
}

/// Pure RAM-bounds math for `available_mib` of host memory.
pub(crate) fn ram_bounds(available_mib: u64) -> RamBounds {
    let max_mib = available_mib
        .saturating_sub(RAM_HEADROOM_MIB)
        .max(MIN_RAM_MIB);
    // 8 GiB is plenty for macOS; below that, recommend 3/4 of the free memory.
    let base = if available_mib >= RECOMMENDED_RAM_MIB {
        RECOMMENDED_RAM_MIB
    } else {
        available_mib.saturating_mul(LOW_MEMORY_NUMERATOR) / LOW_MEMORY_DENOMINATOR
    };
    RamBounds {
        available_mib,
        max_mib,
        recommended_mib: base.clamp(MIN_RAM_MIB, max_mib),
    }
}

/// Derived vCPU bounds for one host CPU sample: the logical top (with the
/// no-probe fallback) and the recommended pick (physical cores capped).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CpuBounds {
    pub(crate) logical: usize,
    pub(crate) physical: usize,
    pub(crate) recommended_cpus: usize,
}

/// Pure vCPU-bounds math: a zero sample falls back (4 logical / 2
/// physical, the no-Doctor values), the recommendation is the physical
/// count clamped to 1..=8.
pub(crate) fn cpu_bounds(logical: usize, physical: usize) -> CpuBounds {
    let logical = if logical > 0 {
        logical
    } else {
        FALLBACK_LOGICAL_CPUS
    };
    let physical = if physical > 0 {
        physical
    } else {
        FALLBACK_PHYSICAL_CPUS
    };
    CpuBounds {
        logical,
        physical,
        recommended_cpus: physical.clamp(1, RECOMMENDED_VCPUS_CAP),
    }
}

/// RAM slider from 2 GiB up to the host's free memory minus headroom.
pub(super) fn ram_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let available = studio
        .metrics
        .host_available_mib
        .unwrap_or(FALLBACK_AVAILABLE_MIB);
    let bounds = ram_bounds(available);
    let max = bounds.max_mib;
    let recommended = bounds.recommended_mib;
    let current = studio
        .form
        .ram
        .trim()
        .parse::<u64>()
        .unwrap_or(MIN_RAM_MIB)
        .clamp(MIN_RAM_MIB, max);

    #[expect(
        clippy::cast_precision_loss,
        reason = "host memory in MiB stays far below 2^24 (16 TiB), so the slider endpoints are exact in f32"
    )]
    let range = MIN_RAM_MIB as f32..=max as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "current is clamped into the same MiB range, exact in f32"
    )]
    let value = current as f32;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the slider emits only values inside MIN_RAM_MIB..=max, non-negative MiB counts"
    )]
    let control: Ui<'a> = slider(range, value, |value| {
        Message::Edit(Field::Ram, format!("{}", value.round() as u64))
    })
    .step(512.0_f32)
    .width(Length::Fill)
    ._boxed();

    let tr = &studio.locale;
    slider_block(
        studio,
        theme,
        tr.tr("cfg-ram"),
        tr.tr_args(
            "cfg-gib",
            &crate::i18n::make_args([("n", crate::i18n::num_arg(human_gib(current)))]),
        ),
        control,
        tr.tr_args(
            "cfg-ram-hint",
            &crate::i18n::make_args([
                ("free", crate::i18n::num_arg(human_gib(available))),
                ("rec", crate::i18n::num_arg(human_gib(recommended))),
            ]),
        ),
        current == recommended,
    )
}

/// vCPU slider from 1 up to the host's logical processors.
pub(super) fn cpu_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let bounds = cpu_bounds(studio.metrics.cpu_logical, studio.metrics.cpu_physical);
    let logical = bounds.logical;
    let physical = bounds.physical;
    let recommended_cpus = bounds.recommended_cpus;
    let current = studio
        .form
        .vcpus
        .trim()
        .parse::<u32>()
        .unwrap_or(1)
        .clamp(1, u32::try_from(logical).unwrap_or(u32::MAX));

    #[expect(
        clippy::cast_precision_loss,
        reason = "logical CPU counts stay far below 2^24, so the slider endpoint is exact in f32"
    )]
    let range = 1.0..=logical as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "current is clamped into 1..=logical, exact in f32"
    )]
    let value = current as f32;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the slider emits only values inside 1..=logical CPUs, a small positive range"
    )]
    let control: Ui<'a> = slider(range, value, |value| {
        Message::Edit(Field::Vcpus, format!("{}", value.round() as u32))
    })
    .step(1.0_f32)
    .width(Length::Fill)
    ._boxed();

    let tr = &studio.locale;
    slider_block(
        studio,
        theme,
        tr.tr("cfg-vcpus"),
        current.to_string(),
        control,
        tr.tr_args(
            "cfg-vcpus-hint",
            &crate::i18n::make_args([
                ("logical", crate::i18n::num_arg(logical as u64)),
                ("physical", crate::i18n::num_arg(physical as u64)),
                ("rec", crate::i18n::num_arg(recommended_cpus as u64)),
            ]),
        ),
        current as usize == recommended_cpus,
    )
}

/// The disk slider's derived bounds for one sampled free-space value
/// (in GiB): the slider top, the recommended pick, and the effective free
/// space the hint and the low-space warning judge against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiskSliderBounds {
    pub(crate) max_gib: u64,
    pub(crate) recommended_gib: u64,
    pub(crate) free_gib: u64,
}

/// Pure disk-slider math: `max = clamp(max(512, free), 32, 4096)`, with the
/// effective free space falling back to 512 GiB when no sample exists yet
/// (`None`) or the sample read zero (an unmeasured volume). The recommended
/// pick is the 128 GiB contract default, clamped into the slider range.
pub(crate) fn disk_slider_bounds(free_gib: Option<u64>) -> DiskSliderBounds {
    let free_gib = match free_gib {
        Some(free) if free > 0 => free,
        _ => FALLBACK_FREE_DISK_GIB,
    };
    let max_gib = free_gib
        .max(FALLBACK_FREE_DISK_GIB)
        .clamp(MIN_DISK_SIZE_GIB, DISK_SLIDER_MAX_GIB);
    DiskSliderBounds {
        max_gib,
        recommended_gib: RECOMMENDED_DISK_SIZE_GIB.clamp(MIN_DISK_SIZE_GIB, max_gib),
        free_gib,
    }
}

/// Whether the chosen size exceeds the effective free space. A thin qcow2
/// grows on demand, so this is a soft warning only — it never blocks the
/// choice.
pub(crate) fn disk_exceeds_free(current_gib: u64, bounds: &DiskSliderBounds) -> bool {
    current_gib > bounds.free_gib
}

/// System disk slider from 32 GiB up to the portable volume's free space
/// (floored and capped as [`disk_slider_bounds`] derives). Once the VM is
/// created the form stays visible, but the disk already exists at its
/// chosen size, so the slider collapses to its read-only value instead of
/// an active control.
pub(super) fn disk_slider<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let free_gib = studio.metrics.host.as_ref().and_then(|host| {
        // A zero sample means the volume could not be measured (see
        // `HostMetrics::volume_free_bytes`): no free figure to offer.
        (host.volume_free_bytes > 0).then(|| host.volume_free_bytes.div_ceil(GIB_BYTES))
    });
    let bounds = disk_slider_bounds(free_gib);
    let parsed = studio
        .form
        .disk_size_gib
        .trim()
        .parse::<u64>()
        .unwrap_or(RECOMMENDED_DISK_SIZE_GIB);
    let current = if studio.form.vm_created {
        // The created disk keeps its exact size; the slider top must not
        // rewrite the value the form is only displaying.
        parsed.max(MIN_DISK_SIZE_GIB)
    } else {
        parsed.clamp(MIN_DISK_SIZE_GIB, bounds.max_gib)
    };

    let tr = &studio.locale;
    let control: Ui<'a> = if studio.form.vm_created {
        widgets::placeholder()
    } else {
        #[expect(
            clippy::cast_precision_loss,
            reason = "disk sizes stay within 32..=4096 GiB, exact in f32"
        )]
        let range = MIN_DISK_SIZE_GIB as f32..=bounds.max_gib as f32;
        #[expect(
            clippy::cast_precision_loss,
            reason = "current is clamped into the same GiB range, exact in f32"
        )]
        let value = current as f32;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the slider emits only values inside 32..=max GiB, non-negative counts"
        )]
        let control: Ui<'a> = slider(range, value, |value| {
            Message::Edit(Field::DiskSize, format!("{}", value.round() as u64))
        })
        .step(DISK_SLIDER_STEP_GIB)
        .width(Length::Fill)
        ._boxed();
        control
    };

    let block = slider_block(
        studio,
        theme,
        tr.tr("cfg-disk"),
        tr.tr_args(
            "cfg-gib",
            &crate::i18n::make_args([("n", crate::i18n::num_arg(current))]),
        ),
        control,
        tr.tr_args(
            "cfg-disk-hint",
            &crate::i18n::make_args([
                ("free", crate::i18n::num_arg(bounds.free_gib)),
                ("rec", crate::i18n::num_arg(bounds.recommended_gib)),
            ]),
        ),
        current == bounds.recommended_gib,
    );
    if disk_exceeds_free(current, &bounds) {
        column![block, t::muted(theme, tr.tr("cfg-disk-low-space"))]
            .spacing(tokens::GAP_XS)
            ._boxed()
    } else {
        block
    }
}

/// Resolution dropdown; a non-standard value reveals the custom text field.
pub(super) fn resolution_picker<'a>(studio: &'a Studio, theme: &'a Theme) -> Ui<'a> {
    let native = studio
        .metrics
        .screen_native
        .map(|(w, h)| format!("{w}x{h}"));
    let recommended = native.as_deref().unwrap_or(DEFAULT_RESOLUTION);
    let tr = &studio.locale;
    let mut select = shadcn_iced::select::select(Some(studio.form.resolution.clone()), |value| {
        Message::Edit(Field::Resolution, value)
    })
    .placeholder(tr.tr("cfg-resolution-placeholder"))
    .label(tr.tr("cfg-resolution-label"));
    for width in RESOLUTIONS {
        let label = if width == recommended {
            tr.tr_args(
                "cfg-resolution-recommended",
                &crate::i18n::make_args([("res", crate::i18n::str_arg(width))]),
            )
        } else {
            width.to_owned()
        };
        select = select.option(String::from(width), label);
    }
    let is_standard = RESOLUTIONS.contains(&studio.form.resolution.as_str());
    let mut items: Vec<Ui<'a>> = vec![select.into()];
    if !is_standard {
        items.push(field(
            studio.locale.rtl(),
            tr.tr("cfg-custom"),
            &studio.form.resolution,
            "1920x1080",
            |value| Message::Edit(Field::Resolution, value),
        ));
    }
    items.push(t::muted(
        theme,
        match &native {
            Some(native) => tr.tr_args(
                "cfg-native-hint",
                &crate::i18n::make_args([("res", crate::i18n::str_arg(native))]),
            ),
            None => tr.tr("cfg-default-hint"),
        },
    ));
    // The engine's shape opening (at most 1080px high) surprises next to a
    // 3840x2160 pick, so it is spelled out where the size is chosen, not
    // only under the lock toggle below.
    items.push(t::muted(theme, tr.tr("cfg-resolution-shape-note")));
    column(items).spacing(tokens::GAP_XS)._boxed()
}

/// A labelled slider with its current value and a hint line.
fn slider_block<'a>(
    studio: &Studio,
    theme: &'a Theme,
    label: impl Into<String>,
    value: String,
    control: Ui<'a>,
    hint: String,
    recommended: bool,
) -> Ui<'a> {
    let rtl = studio.locale.rtl();
    let label: Ui<'a> = text(label.into())
        .size(13.0)
        .width(Length::Fixed(tokens::LABEL_W))
        .align_x(t::align_for(rtl))
        ._boxed();
    let value: Ui<'a> = text(value).size(13.0)._boxed();
    let mut parts: Vec<Ui<'a>> = vec![label, value];
    if recommended {
        parts.push(t::badge(
            studio.locale.tr("cfg-recommended-badge"),
            t::Tone::Success,
        ));
    }
    if rtl {
        parts.reverse();
    }
    let value_row = row(parts)
        .spacing(tokens::GAP_SM)
        .align_y(iced::Alignment::Center);
    column![value_row, control, t::muted(theme, hint)]
        .spacing(tokens::GAP_XS)
        ._boxed()
}

/// MiB rounded to a readable GiB number.
fn human_gib(mib: u64) -> u64 {
    mib / 1024
}

#[cfg(test)]
mod tests {
    use super::{MIN_RAM_MIB, RECOMMENDED_VCPUS_CAP, cpu_bounds, ram_bounds};
    use proptest::prelude::*;

    #[test]
    fn ram_slider_math_stays_within_bounds() {
        // 8 GiB free: max = 6 GiB, recommended = 8 GiB clamped to max.
        // 16/32 GiB free: recommended capped at 8 GiB.
        // Under 8 GiB free: recommend 3/4 of available (floor at 2 GiB).
        for (available, expected_max, expected_rec) in [
            (8 * 1024u64, 6 * 1024, 6 * 1024),
            (10 * 1024, 8 * 1024, 8 * 1024),
            (16 * 1024, 14 * 1024, 8 * 1024),
            (32 * 1024, 30 * 1024, 8 * 1024),
            (4 * 1024, 2 * 1024, 2 * 1024),
            (0, 2 * 1024, 2 * 1024),
        ] {
            let bounds = ram_bounds(available);
            assert_eq!(bounds.available_mib, available);
            assert_eq!(bounds.max_mib, expected_max, "available={available}");
            assert_eq!(
                bounds.recommended_mib, expected_rec,
                "available={available}"
            );
        }
    }

    #[test]
    fn disk_slider_math_floors_caps_and_warns() {
        use super::{DiskSliderBounds, disk_exceeds_free, disk_slider_bounds};

        // (sampled free GiB, effective free, slider max, recommended)
        for (sampled, free, max, recommended) in [
            (None, 512, 512, 128),
            (Some(0), 512, 512, 128),
            (Some(20), 20, 512, 128),
            (Some(64), 64, 512, 128),
            (Some(128), 128, 512, 128),
            (Some(2048), 2048, 2048, 128),
            (Some(8192), 8192, 4096, 128),
        ] {
            assert_eq!(
                disk_slider_bounds(sampled),
                DiskSliderBounds {
                    max_gib: max,
                    recommended_gib: recommended,
                    free_gib: free,
                },
                "free={sampled:?}"
            );
        }

        // At the recommended 128 GiB pick, the soft warning fires only
        // when the effective free space is smaller than the choice; the
        // 512 GiB floor keeps the slider usable on near-full volumes.
        for (sampled, warns) in [
            (None, false),
            (Some(0), false),
            (Some(20), true),
            (Some(64), true),
            (Some(128), false),
            (Some(2048), false),
        ] {
            let bounds = disk_slider_bounds(sampled);
            assert_eq!(disk_exceeds_free(128, &bounds), warns, "free={sampled:?}");
            assert!(!disk_exceeds_free(bounds.free_gib, &bounds));
            assert!(disk_exceeds_free(bounds.free_gib + 1, &bounds));
        }
    }

    /// The recommendation is always a pick the slider can actually offer:
    /// inside `MIN_RAM_MIB..=max`, whatever the host sample is.
    #[test]
    fn vcpu_recommendation_is_capped() {
        assert_eq!(cpu_bounds(16, 8).recommended_cpus, RECOMMENDED_VCPUS_CAP);
        assert_eq!(cpu_bounds(4, 4).recommended_cpus, 4);
        assert_eq!(
            cpu_bounds(0, 0),
            super::CpuBounds {
                logical: 4,
                physical: 2,
                recommended_cpus: 2,
            },
            "no probe yet keeps the fallback host shape"
        );
        assert_eq!(
            cpu_bounds(2, 64).recommended_cpus,
            RECOMMENDED_VCPUS_CAP,
            "a many-core host is still capped"
        );
    }

    proptest! {
        #[test]
        fn ram_recommendation_stays_inside_the_slider(available in 0u64..=1 << 40) {
            let bounds = ram_bounds(available);
            prop_assert!(bounds.recommended_mib >= MIN_RAM_MIB);
            prop_assert!(bounds.recommended_mib <= bounds.max_mib);
            prop_assert!(bounds.max_mib >= MIN_RAM_MIB);
        }

        #[test]
        fn cpu_recommendation_is_positive_and_capped(
            logical in 0usize..=256,
            physical in 0usize..=256,
        ) {
            let bounds = cpu_bounds(logical, physical);
            prop_assert!(bounds.logical >= 1);
            prop_assert!(bounds.physical >= 1);
            prop_assert!(bounds.recommended_cpus >= 1);
            prop_assert!(bounds.recommended_cpus <= RECOMMENDED_VCPUS_CAP);
        }
    }
}
