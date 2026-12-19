//! Criterion bench for [`Translator`]: the cost of parsing a bundle
//! versus formatting through one already built.
//!
//! The bridge poll used to build a translator per request just to render
//! an error that almost never happens; this pins the two sides so the
//! lazy-construction fix stays justified. Uses the public `i18n`
//! surface only.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use reims_studio::i18n::{Locale, Translator};

fn bench_translator(criterion: &mut Criterion) {
    criterion.bench_function("i18n/translator_new_en", |bencher| {
        bencher.iter(|| black_box(Translator::new(black_box(Locale::ENGLISH))));
    });

    let cached = Translator::new(Locale::ENGLISH);
    criterion.bench_function("i18n/format_cached_en", |bencher| {
        bencher.iter(|| {
            black_box(cached.format(black_box("dash-log-title")));
        });
    });

    criterion.bench_function("i18n/format_fresh_en", |bencher| {
        bencher.iter(|| {
            black_box(
                Translator::new(black_box(Locale::ENGLISH)).format(black_box("dash-log-title")),
            );
        });
    });
}

criterion_group!(benches, bench_translator);
criterion_main!(benches);
