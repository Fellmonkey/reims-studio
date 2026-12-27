use proptest::prelude::*;

use super::*;

fn build_region(rects: &[Rect]) -> DamageRegion {
    let mut region = DamageRegion::empty();
    for &rect in rects {
        region.add(rect);
    }
    region
}

fn rect_strategy() -> impl Strategy<Value = Rect> {
    (-8_i32..24, -8_i32..24, 0_i32..12, 0_i32..12).prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
}

fn region_strategy() -> impl Strategy<Value = (DamageRegion, Vec<Rect>)> {
    prop::collection::vec(rect_strategy(), 0..24).prop_map(|rects| {
        let region = build_region(&rects);
        (region, rects)
    })
}

const GRID_MIN: i32 = -10;
const GRID_MAX: i32 = 36;

fn grid_points() -> impl Iterator<Item = (i32, i32)> {
    (GRID_MIN..=GRID_MAX).flat_map(|x| (GRID_MIN..=GRID_MAX).map(move |y| (x, y)))
}

fn assert_invariants(region: &DamageRegion) {
    assert!(region.len() <= MAX_DAMAGE_RECTS);
    assert_eq!(region.rects().len(), region.len());
    assert_eq!(region.is_empty(), region.rects().is_empty());
    assert!(
        region
            .rects()
            .iter()
            .all(|rect| !rect.is_empty() && rect.w > 0 && rect.h > 0)
    );
}

#[test]
fn empty_and_from_rect() {
    let empty = DamageRegion::empty();
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert!(empty.rects().is_empty());
    assert!(!empty.truncated());
    assert_eq!(empty.area(), 0);
    assert_eq!(empty, DamageRegion::default());
    assert!(!empty.contains_point(0, 0));

    assert_eq!(DamageRegion::from_rect(Rect::EMPTY), empty);
    assert_eq!(DamageRegion::from_rect(Rect::new(1, 2, 0, 5)), empty);

    let single = DamageRegion::from_rect(Rect::new(1, 2, 3, 4));
    assert_eq!(single.len(), 1);
    assert_eq!(single.rects(), &[Rect::new(1, 2, 3, 4)]);
    assert_eq!(single.area(), 12);
    assert!(single.contains_point(3, 5));
    assert!(!single.contains_point(4, 5));
    assert!(!single.truncated());
}

#[test]
fn add_merges_nested_and_touching_rects() {
    let mut region = DamageRegion::empty();
    region.add(Rect::new(0, 0, 10, 10));
    region.add(Rect::new(10, 0, 10, 10));
    assert_eq!(region.rects(), &[Rect::new(0, 0, 20, 10)]);

    let mut aligned_overlap = DamageRegion::empty();
    aligned_overlap.add(Rect::new(0, 0, 10, 10));
    aligned_overlap.add(Rect::new(5, 0, 10, 10));
    assert_eq!(aligned_overlap.rects(), &[Rect::new(0, 0, 15, 10)]);

    let mut nested = DamageRegion::empty();
    nested.add(Rect::new(0, 0, 20, 20));
    nested.add(Rect::new(5, 5, 2, 2));
    assert_eq!(nested.rects(), &[Rect::new(0, 0, 20, 20)]);

    let mut nested_reverse = DamageRegion::empty();
    nested_reverse.add(Rect::new(5, 5, 2, 2));
    nested_reverse.add(Rect::new(0, 0, 20, 20));
    assert_eq!(nested_reverse.rects(), &[Rect::new(0, 0, 20, 20)]);

    let mut disjoint = DamageRegion::empty();
    disjoint.add(Rect::new(0, 0, 5, 5));
    disjoint.add(Rect::new(20, 20, 5, 5));
    assert_eq!(disjoint.len(), 2);
    assert_eq!(
        disjoint.rects(),
        &[Rect::new(0, 0, 5, 5), Rect::new(20, 20, 5, 5)]
    );
    assert_eq!(disjoint.area(), 50);
}

#[test]
fn add_keeps_partial_overlap_separate_and_counts_overlap_in_area() {
    let mut region = DamageRegion::empty();
    region.add(Rect::new(0, 0, 10, 10));
    region.add(Rect::new(5, 5, 10, 10));
    assert_eq!(region.len(), 2);
    assert_eq!(region.area(), 200);
    assert!(region.contains_point(12, 12));
    assert!(region.contains_point(0, 0));
    assert!(!region.contains_point(15, 15));
}

#[test]
fn add_bounds_rect_count() {
    let mut region = DamageRegion::empty();
    for index in 0..100_i32 {
        region.add(Rect::new((index % 10) * 10, (index / 10) * 10, 4, 4));
    }
    assert_invariants(&region);
    assert!(region.len() <= MAX_DAMAGE_RECTS);
    for index in 0..100_i32 {
        let x = (index % 10) * 10;
        let y = (index / 10) * 10;
        assert!(region.contains_point(x, y));
        assert!(region.contains_point(x + 3, y + 3));
    }
}

#[test]
fn union_and_union_assign_are_equivalent_and_deterministic() {
    let a = build_region(&[Rect::new(0, 0, 10, 10), Rect::new(30, 30, 5, 5)]);
    let b = build_region(&[Rect::new(10, 0, 5, 10), Rect::new(100, 100, 2, 2)]);
    let combined = a.union(&b);
    let mut assigned = a.clone();
    assigned.union_assign(&b);
    assert_eq!(combined, assigned);
    assert_eq!(combined, a.union(&b));
    assert!(combined.contains_point(14, 9));
    assert!(combined.contains_point(101, 101));
    assert!(!combined.truncated());
}

#[test]
fn intersect_and_clip_are_exact() {
    let region = build_region(&[
        Rect::new(0, 0, 10, 10),
        Rect::new(20, 0, 10, 10),
        Rect::new(5, 20, 10, 10),
    ]);
    let clip = Rect::new(5, 5, 25, 20);
    let clipped = region.clipped(clip);
    assert_eq!(clipped, region.intersect(clip));
    assert_eq!(clipped.len(), 3);
    assert_eq!(clipped.rects()[0], Rect::new(5, 5, 5, 5));
    assert_eq!(clipped.rects()[1], Rect::new(20, 5, 10, 5));
    assert_eq!(clipped.rects()[2], Rect::new(5, 20, 10, 5));
    assert!(!clipped.truncated());
    for (x, y) in grid_points() {
        assert_eq!(
            clipped.contains_point(x, y),
            region.contains_point(x, y) && clip.contains(x, y)
        );
    }
    assert!(region.intersect(Rect::EMPTY).is_empty());
}

#[test]
fn subtract_splits_into_four_exact_pieces() {
    let region = DamageRegion::from_rect(Rect::new(0, 0, 10, 10));
    let rest = region.subtract(Rect::new(3, 4, 4, 2));
    assert_eq!(rest.len(), 4);
    assert!(!rest.truncated());
    for rect in rest.rects() {
        assert!(!rect.intersects(Rect::new(3, 4, 4, 2)));
    }
    for (x, y) in grid_points() {
        let expected = region.contains_point(x, y) && !Rect::new(3, 4, 4, 2).contains(x, y);
        assert_eq!(rest.contains_point(x, y), expected);
    }
    let mut assigned = region.clone();
    assigned.subtract_assign(Rect::new(3, 4, 4, 2));
    assert_eq!(assigned, rest);
}

#[test]
fn subtract_removes_rectangles_covered_by_cut() {
    let region = build_region(&[Rect::new(0, 0, 10, 10), Rect::new(20, 0, 10, 10)]);
    let rest = region.subtract(Rect::new(0, 0, 10, 10));
    assert_eq!(rest.len(), 1);
    assert_eq!(rest.rects(), &[Rect::new(20, 0, 10, 10)]);
    assert!(!rest.truncated());
    assert!(region.subtract(Rect::new(-5, -5, 100, 100)).is_empty());
    assert_eq!(region.subtract(Rect::EMPTY), region);
    assert_eq!(region.subtract(Rect::new(100, 100, 5, 5)), region);
}

#[test]
fn subtract_truncates_at_sixteen_pieces() {
    let mut region = DamageRegion::empty();
    for index in 0..16_i32 {
        region.add(Rect::new(0, index * 2, 10, 1));
    }
    assert_eq!(region.len(), 16);
    let cut = Rect::new(5, 0, 1, 32);
    let rest = region.subtract(cut);
    assert_invariants(&rest);
    assert_eq!(rest.len(), MAX_DAMAGE_RECTS);
    assert!(rest.truncated());
    for rect in rest.rects() {
        assert!(!rect.intersects(cut));
    }
    for (x, y) in grid_points() {
        if rest.contains_point(x, y) {
            assert!(region.contains_point(x, y));
            assert!(!cut.contains(x, y));
        }
    }
    let mut assigned = region.clone();
    assigned.subtract_assign(cut);
    assert_eq!(assigned, rest);
}

#[test]
fn normalize_is_idempotent_and_keeps_truncated_flag() {
    let mut many = build_region(
        &(0..20)
            .map(|index| Rect::new(index * 20, 0, 5, 5))
            .collect::<Vec<_>>(),
    );
    assert!(many.len() <= MAX_DAMAGE_RECTS);
    many.normalize();
    assert_invariants(&many);
    let once = many.clone();
    many.normalize();
    assert_eq!(many, once);

    let mut region = build_region(&[Rect::new(0, 0, 10, 10), Rect::new(20, 0, 10, 10)]);
    region.normalize();
    assert_eq!(
        region,
        build_region(&[Rect::new(0, 0, 10, 10), Rect::new(20, 0, 10, 10)])
    );

    let mut bars = DamageRegion::empty();
    for index in 0..16_i32 {
        bars.add(Rect::new(0, index * 2, 10, 1));
    }
    let truncated = bars.subtract(Rect::new(5, 0, 1, 32));
    assert!(truncated.truncated());
    let mut normalized = truncated.clone();
    normalized.normalize();
    assert!(normalized.truncated());
    assert!(truncated.clipped(Rect::new(0, 0, 10, 16)).truncated());
    assert!(truncated.translate(1, 1).truncated());
    assert!(truncated.union(&DamageRegion::empty()).truncated());
}

#[test]
fn translate_moves_all_rectangles() {
    let region = build_region(&[Rect::new(0, 0, 10, 10), Rect::new(20, 0, 10, 10)]);
    let moved = region.translate(5, -3);
    assert_eq!(
        moved.rects(),
        &[Rect::new(5, -3, 10, 10), Rect::new(25, -3, 10, 10)]
    );
    assert_eq!(moved.area(), region.area());
    assert!(moved.contains_point(6, -2));
    assert!(!moved.contains_point(0, 0));
}

proptest! {
    #[test]
    fn prop_union_covers_inputs_and_respects_limit(
        rects in prop::collection::vec(rect_strategy(), 0..40),
        extra in rect_strategy(),
    ) {
        let region = build_region(&rects);
        assert_invariants(&region);
        for &rect in &rects {
            for x in rect.x..rect.right() {
                for y in rect.y..rect.bottom() {
                    prop_assert!(
                        region.contains_point(x, y),
                        "lost damage at ({}, {}) from {:?} in {:?}",
                        x, y, rect, region.rects()
                    );
                }
            }
        }
        let mut via_add = region.clone();
        via_add.add(extra);
        let via_union = region.union(&DamageRegion::from_rect(extra));
        prop_assert_eq!(via_add, via_union);
        prop_assert_eq!(build_region(&rects), region);
    }

    #[test]
    fn prop_union_of_regions_is_superset(
        rects_a in prop::collection::vec(rect_strategy(), 0..16),
        rects_b in prop::collection::vec(rect_strategy(), 0..16),
    ) {
        let a = build_region(&rects_a);
        let b = build_region(&rects_b);
        let union = a.union(&b);
        assert_invariants(&union);
        prop_assert!(!union.truncated());
        for (x, y) in grid_points() {
            if a.contains_point(x, y) || b.contains_point(x, y) {
                prop_assert!(union.contains_point(x, y));
            }
        }
        prop_assert_eq!(union.clone(), a.union(&b));
    }

    #[test]
    fn prop_intersect_is_exact_and_bounded(
        (region, _) in region_strategy(),
        clip in rect_strategy(),
    ) {
        let clipped = region.intersect(clip);
        assert_invariants(&clipped);
        prop_assert!(clipped.len() <= region.len());
        prop_assert_eq!(clipped.truncated(), region.truncated());
        for rect in clipped.rects() {
            prop_assert_eq!(rect.intersection(clip), *rect);
        }
        for (x, y) in grid_points() {
            let expected = region.contains_point(x, y) && clip.contains(x, y);
            prop_assert_eq!(clipped.contains_point(x, y), expected);
        }
        prop_assert_eq!(clipped, region.clipped(clip));
    }

    #[test]
    fn prop_subtract_safe_and_exact_until_truncated(
        (region, _) in region_strategy(),
        cut in rect_strategy(),
    ) {
        let rest = region.subtract(cut);
        assert_invariants(&rest);
        for rect in rest.rects() {
            prop_assert!(!rect.intersects(cut), "rect {:?} intersects cut {:?}", rect, cut);
        }
        for (x, y) in grid_points() {
            let inside = rest.contains_point(x, y);
            if inside {
                prop_assert!(region.contains_point(x, y));
                prop_assert!(!cut.contains(x, y));
            }
            if !rest.truncated() {
                let expected = region.contains_point(x, y) && !cut.contains(x, y);
                prop_assert_eq!(inside, expected);
            }
        }
        let mut assigned = region.clone();
        assigned.subtract_assign(cut);
        prop_assert_eq!(assigned, rest);
    }

    #[test]
    fn prop_normalize_is_idempotent_and_clean((mut region, _) in region_strategy()) {
        region.normalize();
        assert_invariants(&region);
        let once = region.clone();
        let mut twice = region.clone();
        twice.normalize();
        prop_assert_eq!(twice, once);
        let rects = region.rects();
        for (i, a) in rects.iter().enumerate() {
            for (j, b) in rects.iter().enumerate() {
                if i != j {
                    let nested = b.x <= a.x
                        && b.y <= a.y
                        && a.right() <= b.right()
                        && a.bottom() <= b.bottom();
                    prop_assert!(!nested, "nested rects {:?} and {:?}", a, b);
                }
            }
        }
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let a = rects[i];
                let b = rects[j];
                let bbox = a.union_bounds(b);
                let extra = bbox.area() - (a.area() + b.area() - a.intersection(b).area());
                prop_assert!(extra > 0, "zero-cost pair {:?} and {:?}", a, b);
            }
        }
    }
}
