//! Occlusion cache capture/confirm semantics, limits and non-leak invariants.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test helpers and property model checks are test-only code"
)]

use std::collections::HashMap;

use proptest::prelude::*;

use reims_stream::blit::{BlitSource, copy_blit};
use reims_stream::damage::DamageRegion;
use reims_stream::layout::{CacheLimits, OcclusionCache, SamplePolicy};
use reims_stream::types::{FrameBuffer, Rect, app_surface_id};

fn pattern(seed: u8, x: u16, y: u16) -> [u8; 4] {
    [
        seed.wrapping_add(u8::try_from(x % 256).unwrap()),
        seed.wrapping_add(u8::try_from(y % 256).unwrap()),
        seed,
        0xFF,
    ]
}

fn fill_master(seed: u8, width: u16, height: u16) -> FrameBuffer {
    let mut fb = FrameBuffer::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let offset = usize::from(y) * usize::from(width) * 4 + usize::from(x) * 4;
            fb.pixels_mut()[offset..offset + 4].copy_from_slice(&pattern(seed, x, y));
        }
    }
    fb
}

fn frame_pixel(frame: &FrameBuffer, local_x: u16, local_y: u16) -> [u8; 4] {
    let offset = usize::from(local_y) * usize::from(frame.width) * 4 + usize::from(local_x) * 4;
    let mut out = [0_u8; 4];
    out.copy_from_slice(&frame.pixels()[offset..offset + 4]);
    out
}

fn full(width: u16, height: u16) -> DamageRegion {
    DamageRegion::from_rect(Rect::new(0, 0, i32::from(width), i32::from(height)))
}

fn cache() -> OcclusionCache {
    OcclusionCache::new(CacheLimits::default())
}

#[test]
fn observe_stack_and_policy_timing() {
    let mut cache = cache();
    assert_eq!(cache.generation(), 0);
    assert_eq!(cache.policy(0), SamplePolicy::PendingOnly);
    assert_eq!(cache.policy(249), SamplePolicy::PendingOnly);
    assert_eq!(cache.policy(250), SamplePolicy::Settled);
    assert!(!cache.observe_stack(&[], 0));
    assert_eq!(cache.generation(), 0);

    assert!(cache.observe_stack(&[1, 2], 1_000));
    assert_eq!(cache.generation(), 1);
    assert_eq!(cache.policy(1_000), SamplePolicy::PendingOnly);
    assert_eq!(cache.policy(1_249), SamplePolicy::PendingOnly);
    assert_eq!(cache.policy(1_250), SamplePolicy::Settled);
    assert_eq!(cache.policy(5_000), SamplePolicy::Settled);

    assert!(!cache.observe_stack(&[1, 2], 2_000));
    assert_eq!(cache.generation(), 1);
    assert!(cache.observe_stack(&[2, 1], 2_100));
    assert_eq!(cache.generation(), 2);
    assert_eq!(cache.policy(2_100), SamplePolicy::PendingOnly);
    assert!(cache.observe_stack(&[2, 1, 3], 2_101));
    assert_eq!(cache.generation(), 3);
}

#[test]
fn capture_stages_pending_without_touching_clean() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(1, 24, 20);
    let frame = Rect::new(4, 4, 8, 6);
    cache.capture(1, frame, &DamageRegion::from_rect(frame), &master, 5, 300);
    assert_eq!(cache.clean_region(1), Some(&DamageRegion::empty()));
    assert_eq!(cache.pending_len(1), 1);
    let (shared, ops) = cache
        .fill_ops(1, &DamageRegion::from_rect(frame), (0, 0), 32)
        .expect("cached entry");
    assert!(ops.is_empty());
    assert!(shared.lock().unwrap().pixels().iter().all(|&b| b == 0));
    assert_eq!(cache.pending_len(999), 0);
    assert!(cache.clean_region(999).is_none());
    assert!(
        cache
            .fill_ops(999, &DamageRegion::from_rect(frame), (0, 0), 32)
            .is_none()
    );
}

#[test]
fn confirm_promotes_only_with_newer_sequence() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(7, 24, 20);
    let frame = Rect::new(4, 4, 8, 6);
    cache.capture(1, frame, &DamageRegion::from_rect(frame), &master, 5, 300);
    assert!(cache.confirm(5, 301).is_empty());
    assert!(cache.confirm(4, 302).is_empty());
    assert_eq!(cache.pending_len(1), 1);
    assert!(cache.clean_region(1).unwrap().is_empty());

    assert_eq!(cache.confirm(6, 303), vec![1]);
    assert_eq!(cache.pending_len(1), 0);
    let clean = cache.clean_region(1).unwrap();
    assert_eq!(clean.len(), 1);
    assert_eq!(clean.rects()[0], frame);
    assert!(cache.confirm(6, 304).is_empty());

    let (shared, ops) = cache
        .fill_ops(1, &DamageRegion::from_rect(frame), (4, 4), 32)
        .unwrap();
    assert_eq!(ops.len(), 1);
    let op = &ops[0];
    assert_eq!(op.source, BlitSource::Window(app_surface_id(1)));
    assert_eq!(op.src_offset, 0);
    assert_eq!(op.src_stride, 32);
    assert_eq!(op.src, Rect::new(0, 0, 8, 6));
    assert_eq!((op.dst_x, op.dst_y), (0, 0));
    assert_eq!(op.dst_stride, 32);
    assert_eq!(op.rows, 6);
    assert_eq!(op.row_bytes, 32);
    assert_eq!(op.corners, None);

    let frame_data = shared.lock().unwrap();
    assert_eq!(frame_data.dims(), (8, 6));
    for ly in 0..6_u16 {
        for lx in 0..8_u16 {
            assert_eq!(frame_pixel(&frame_data, lx, ly), pattern(7, lx + 4, ly + 4));
        }
    }
    let mut dest = vec![0_u8; 8 * 6 * 4];
    copy_blit(op, frame_data.pixels(), &mut dest);
    for ly in 0..6_u16 {
        for lx in 0..8_u16 {
            let offset = usize::from(ly) * 32 + usize::from(lx) * 4;
            assert_eq!(&dest[offset..offset + 4], &pattern(7, lx + 4, ly + 4));
        }
    }
}

#[test]
fn confirm_promotes_multiple_windows_in_id_order() {
    let mut cache = cache();
    cache.observe_stack(&[3, 1, 2], 0);
    let master = fill_master(2, 24, 20);
    for id in [3_u32, 1, 2] {
        let frame = Rect::new(i32::try_from(id).unwrap() * 4, 2, 4, 4);
        cache.capture(id, frame, &DamageRegion::from_rect(frame), &master, 1, 100);
    }
    assert_eq!(cache.confirm(2, 200), vec![1, 2, 3]);
    for id in 1..=3_u32 {
        assert!(!cache.clean_region(id).unwrap().is_empty());
        assert_eq!(cache.pending_len(id), 0);
    }
}

#[test]
fn stack_change_invalidates_pending_and_keeps_clean() {
    let mut cache = cache();
    assert!(cache.observe_stack(&[1], 0));
    let master_a = fill_master(11, 24, 20);
    let master_b = fill_master(22, 24, 20);
    let frame = Rect::new(2, 2, 10, 8);
    let region = DamageRegion::from_rect(frame);

    cache.capture(1, frame, &region, &master_a, 1, 10);
    assert_eq!(cache.confirm(2, 20), vec![1]);
    let clean_after_a = cache.clean_region(1).unwrap().clone();

    // Unconfirmed capture of B overwrites only the working frame.
    cache.capture(1, frame, &region, &master_b, 3, 30);
    assert_eq!(cache.pending_len(1), 1);
    let (frame_buf, ops) = cache.fill_ops(1, &region, (2, 2), 40).unwrap();
    assert!(!ops.is_empty());
    let pixels = frame_buf.lock().unwrap();
    for ly in 0..8_u16 {
        for lx in 0..10_u16 {
            assert_eq!(frame_pixel(&pixels, lx, ly), pattern(11, lx + 2, ly + 2));
        }
    }
    drop(pixels);

    // Stack change drops all pending batches; clean pixels stay intact.
    assert!(cache.observe_stack(&[1, 2], 100));
    assert_eq!(cache.pending_len(1), 0);
    assert_eq!(cache.clean_region(1).unwrap(), &clean_after_a);
    assert!(cache.confirm(4, 110).is_empty());
    let (frame_buf, ops) = cache.fill_ops(1, &region, (2, 2), 40).unwrap();
    assert!(!ops.is_empty());
    let pixels = frame_buf.lock().unwrap();
    for ly in 0..8_u16 {
        for lx in 0..10_u16 {
            assert_eq!(frame_pixel(&pixels, lx, ly), pattern(11, lx + 2, ly + 2));
        }
    }
    drop(pixels);

    // A new capture + confirmation updates the clean frame to B.
    cache.capture(1, frame, &region, &master_b, 5, 120);
    assert_eq!(cache.confirm(6, 130), vec![1]);
    let (frame_buf, _) = cache.fill_ops(1, &region, (2, 2), 40).unwrap();
    let pixels = frame_buf.lock().unwrap();
    assert_eq!(frame_pixel(&pixels, 0, 0), pattern(22, 2, 2));
}

#[test]
fn geometry_change_and_invalidate_erase_cache_state() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(4, 24, 20);
    let frame_a = Rect::new(2, 2, 8, 8);
    cache.capture(
        1,
        frame_a,
        &DamageRegion::from_rect(frame_a),
        &master,
        1,
        10,
    );
    assert_eq!(cache.confirm(2, 20), vec![1]);
    assert!(!cache.clean_region(1).unwrap().is_empty());

    // Geometry change invalidates the old entry and starts a fresh one.
    let frame_b = Rect::new(8, 4, 6, 6);
    cache.capture(
        1,
        frame_b,
        &DamageRegion::from_rect(frame_b),
        &master,
        3,
        30,
    );
    assert!(cache.clean_region(1).unwrap().is_empty());
    assert_eq!(cache.pending_len(1), 1);
    cache.capture(
        1,
        frame_b,
        &DamageRegion::from_rect(frame_b),
        &master,
        3,
        40,
    );
    assert_eq!(cache.pending_len(1), 1); // same geometry and seq keeps one merged batch
    assert_eq!(cache.confirm(5, 50), vec![1]);
    assert_eq!(cache.clean_region(1).unwrap().rects(), &[frame_b]);

    cache.invalidate(1);
    assert!(cache.clean_region(1).is_none());
    assert_eq!(cache.pending_len(1), 0);
    assert!(
        cache
            .fill_ops(1, &DamageRegion::from_rect(frame_b), (8, 4), 24)
            .is_none()
    );
    cache.invalidate(1);

    // Empty visible region on a never-cached window creates nothing.
    cache.capture(
        2,
        Rect::new(0, 0, 8, 8),
        &DamageRegion::empty(),
        &master,
        6,
        60,
    );
    assert!(cache.clean_region(2).is_none());
    assert_eq!(cache.pending_len(2), 0);
}

#[test]
fn capture_clips_to_frame_and_master() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(9, 24, 20);
    let frame = Rect::new(10, 8, 10, 8);
    let mut visible = DamageRegion::empty();
    visible.add(Rect::new(-5, -5, 8, 8));
    visible.add(Rect::new(8, 6, 6, 6));
    visible.add(Rect::new(18, 14, 10, 10));
    visible.add(Rect::new(22, 16, 5, 5));
    cache.capture(1, frame, &visible, &master, 1, 10);
    assert_eq!(cache.pending_len(1), 2);
    assert_eq!(cache.confirm(2, 20), vec![1]);
    let clean = cache.clean_region(1).unwrap();
    assert_eq!(clean.len(), 2);
    for rect in clean.rects() {
        assert!(frame.intersection(*rect) == *rect);
        assert!(Rect::new(0, 0, 24, 20).intersection(*rect) == *rect);
    }
    assert_eq!(clean.area(), 4 * 4 + 2 * 2);

    // Frame partially outside the master framebuffer: only the master part is kept.
    let frame2 = Rect::new(20, 16, 10, 10);
    cache.capture(2, frame2, &DamageRegion::from_rect(frame2), &master, 1, 10);
    assert_eq!(cache.confirm(2, 20), vec![2]);
    let clean2 = cache.clean_region(2).unwrap();
    assert_eq!(clean2.rects(), &[Rect::new(20, 16, 4, 4)]);
    let (frame_buf, ops) = cache
        .fill_ops(2, &DamageRegion::from_rect(frame2), (20, 16), 40)
        .unwrap();
    assert_eq!(ops.len(), 1);
    let pixels = frame_buf.lock().unwrap();
    assert_eq!(frame_pixel(&pixels, 0, 0), pattern(9, 20, 16));
    assert_eq!(frame_pixel(&pixels, 3, 3), pattern(9, 23, 19));
    assert_eq!(frame_pixel(&pixels, 4, 0), [0; 4]);
}

#[test]
fn fill_ops_clip_to_clean_region_and_map_destination() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(5, 24, 20);
    let frame = Rect::new(10, 10, 8, 6);
    cache.capture(1, frame, &DamageRegion::from_rect(frame), &master, 1, 10);
    assert_eq!(cache.confirm(2, 20), vec![1]);

    let mut request = DamageRegion::empty();
    request.add(Rect::new(14, 10, 2, 2));
    request.add(Rect::new(12, 12, 2, 2));
    request.add(Rect::new(0, 0, 5, 5));
    let (shared, ops) = cache.fill_ops(1, &request, (10, 10), 40).unwrap();
    assert_eq!(ops.len(), 2);
    assert_eq!((ops[0].dst_x, ops[0].dst_y), (4, 0));
    assert_eq!((ops[1].dst_x, ops[1].dst_y), (2, 2));
    assert_eq!(ops[1].src_offset, 2 * 32 + 2 * 4);
    assert_eq!(ops[1].src, Rect::new(2, 2, 2, 2));
    let pixels = shared.lock().unwrap();
    let mut dest = vec![0_u8; 40 * 6];
    for op in &ops {
        copy_blit(op, pixels.pixels(), &mut dest);
    }
    assert_eq!(&dest[4 * 4..4 * 4 + 4], &pattern(5, 14, 10));
    assert_eq!(
        &dest[2 * 40 + 2 * 4..2 * 40 + 2 * 4 + 4],
        &pattern(5, 12, 12)
    );

    // A region touching the clean area is clipped to the confirmed part.
    let (_, ops) = cache
        .fill_ops(
            1,
            &DamageRegion::from_rect(Rect::new(9, 10, 3, 6)),
            (10, 10),
            32,
        )
        .unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].src, Rect::new(0, 0, 2, 6));
    assert_eq!((ops[0].dst_x, ops[0].dst_y), (0, 0));

    // Destination stride too small for any row: safe empty op list.
    let (_, ops) = cache.fill_ops(1, &full(24, 20), (10, 10), 16).unwrap();
    assert!(ops.is_empty());
    // Destination origin inside the frame clips instead of failing.
    let (_, ops) = cache.fill_ops(1, &full(24, 20), (12, 12), 40).unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].src, Rect::new(2, 2, 6, 4));
    assert_eq!(ops[0].src_offset, 2 * 32 + 2 * 4);
    let (_, ops) = cache.fill_ops(1, &full(24, 20), (100, 100), 40).unwrap();
    assert!(ops.is_empty());

    let (shared_again, _) = cache.fill_ops(1, &full(24, 20), (10, 10), 32).unwrap();
    assert!(std::sync::Arc::ptr_eq(&shared, &shared_again));
}

#[test]
fn lru_and_memory_limits_evict_oldest() {
    let frame = Rect::new(0, 0, 16, 16);
    let region = DamageRegion::from_rect(frame);
    let master = fill_master(3, 16, 16);

    let mut cache = OcclusionCache::new(CacheLimits {
        max_cached_windows: 2,
        max_window_bytes: 1024,
        max_total_bytes: 4096,
        settle_ms: 250,
    });
    cache.observe_stack(&[1, 2, 3], 0);
    cache.capture(1, frame, &region, &master, 1, 10);
    cache.capture(2, frame, &region, &master, 1, 10);
    assert_eq!(cache.confirm(2, 20), vec![1, 2]);
    cache.capture(1, frame, &region, &master, 3, 30); // touches 1; 2 is now LRU
    cache.observe_stack(&[1, 2, 3], 31);
    cache.capture(3, frame, &region, &master, 4, 40); // evicts 2
    assert!(cache.clean_region(2).is_none());
    assert!(!cache.clean_region(1).unwrap().is_empty());
    assert!(cache.clean_region(3).unwrap().is_empty());
    assert_eq!(cache.confirm(5, 50), vec![1, 3]);
    assert!(!cache.clean_region(3).unwrap().is_empty());
    assert!(cache.fill_ops(2, &region, (0, 0), 64).is_none());

    // Per-window ceiling.
    let mut small = OcclusionCache::new(CacheLimits {
        max_cached_windows: 4,
        max_window_bytes: 512,
        max_total_bytes: 4096,
        settle_ms: 250,
    });
    small.observe_stack(&[1], 0);
    small.capture(1, frame, &region, &master, 1, 10);
    assert!(small.clean_region(1).is_none());
    assert!(small.fill_ops(1, &region, (0, 0), 64).is_none());

    // Total byte ceiling: two 16x8 frames are 512 bytes each.
    let half_frame = Rect::new(0, 0, 16, 8);
    let half_region = DamageRegion::from_rect(half_frame);
    let mut tight = OcclusionCache::new(CacheLimits {
        max_cached_windows: 4,
        max_window_bytes: 1024,
        max_total_bytes: 600,
        settle_ms: 250,
    });
    tight.observe_stack(&[1, 2], 0);
    tight.capture(1, half_frame, &half_region, &master, 1, 10);
    tight.capture(2, half_frame, &half_region, &master, 1, 10);
    assert!(tight.clean_region(1).is_none());
    assert!(tight.clean_region(2).is_some());

    // Zero capacity caches nothing; oversized frames are rejected.
    let mut none = OcclusionCache::new(CacheLimits {
        max_cached_windows: 0,
        max_window_bytes: 4096,
        max_total_bytes: 4096,
        settle_ms: 250,
    });
    none.observe_stack(&[1], 0);
    none.capture(1, frame, &region, &master, 1, 10);
    assert!(none.clean_region(1).is_none());

    let mut tiny = OcclusionCache::new(CacheLimits {
        max_cached_windows: 4,
        max_window_bytes: 1024,
        max_total_bytes: 4096,
        settle_ms: 250,
    });
    tiny.observe_stack(&[1], 0);
    let huge = Rect::new(0, 0, 70_000, 4);
    tiny.capture(1, huge, &DamageRegion::from_rect(huge), &master, 1, 10);
    assert!(tiny.clean_region(1).is_none());
}

#[test]
fn pending_len_sums_pending_rectangles() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(8, 24, 20);
    let frame = Rect::new(0, 0, 16, 16);
    let mut visible = DamageRegion::empty();
    visible.add(Rect::new(0, 0, 4, 4));
    visible.add(Rect::new(10, 10, 4, 4));
    cache.capture(1, frame, &visible, &master, 1, 10);
    assert_eq!(cache.pending_len(1), 2);
    cache.capture(1, frame, &visible, &master, 1, 11);
    assert_eq!(cache.pending_len(1), 2);
    cache.capture(1, frame, &visible, &master, 2, 12);
    assert_eq!(cache.pending_len(1), 4);
    let promoted = cache.confirm(3, 20);
    assert_eq!(promoted, vec![1]);
    assert_eq!(cache.pending_len(1), 0);
    let clean = cache.clean_region(1).unwrap();
    assert!(clean.contains_point(1, 1));
    assert!(clean.contains_point(11, 11));
    assert!(!clean.contains_point(8, 8));
}

#[test]
fn damage_region_is_subtracted_from_clean_and_pending() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(6, 24, 20);
    let frame = Rect::new(4, 4, 10, 8);
    let full_region = DamageRegion::from_rect(frame);
    cache.capture(1, frame, &full_region, &master, 1, 10);
    assert_eq!(cache.confirm(2, 20), vec![1]);

    let mut damage = DamageRegion::empty();
    damage.add(Rect::new(6, 6, 3, 3));
    damage.add(Rect::new(4, 4, 1, 1));
    cache.invalidate_region(&damage);
    let clean = cache.clean_region(1).expect("cached");
    assert!(!clean.contains_point(7, 7));
    assert!(!clean.contains_point(4, 4));
    assert!(clean.contains_point(5, 5));
    assert!(clean.contains_point(13, 11));
    let (_, ops) = cache.fill_ops(1, &full_region, (4, 4), 40).expect("cached");
    for op in &ops {
        for y in 0..op.src.h {
            for x in 0..op.src.w {
                let master_x = 4 + op.src.x + x;
                let master_y = 4 + op.src.y + y;
                assert!(
                    !damage.contains_point(master_x, master_y),
                    "damaged pixel must not be returned by fill_ops"
                );
            }
        }
    }

    // Pending captures lose damaged pixels too and cannot promote them.
    cache.capture(1, frame, &full_region, &master, 3, 30);
    assert_eq!(cache.pending_len(1), 1);
    cache.invalidate_region(&damage);
    assert_eq!(cache.confirm(4, 40), vec![1]);
    let clean = cache.clean_region(1).expect("cached");
    for rect in damage.rects() {
        let mut y = rect.y;
        while y < rect.bottom() {
            let mut x = rect.x;
            while x < rect.right() {
                assert!(!clean.contains_point(x, y));
                x += 1;
            }
            y += 1;
        }
    }
}

#[test]
fn invalidate_window_region_only_touches_the_target_window() {
    let mut cache = cache();
    cache.observe_stack(&[1, 2], 0);
    let master = fill_master(6, 30, 20);
    let frame_a = Rect::new(2, 2, 10, 8);
    let frame_b = Rect::new(12, 2, 8, 8);
    let region_a = DamageRegion::from_rect(frame_a);
    let region_b = DamageRegion::from_rect(frame_b);

    cache.capture(1, frame_a, &region_a, &master, 1, 10);
    cache.capture(2, frame_b, &region_b, &master, 1, 10);
    assert_eq!(cache.confirm(2, 20), vec![1, 2]);
    // Pending captures for both windows, awaiting confirmation.
    cache.capture(1, frame_a, &region_a, &master, 3, 30);
    cache.capture(2, frame_b, &region_b, &master, 3, 30);
    assert_eq!(cache.pending_len(1), 1);
    assert_eq!(cache.pending_len(2), 1);

    let damage = DamageRegion::from_rect(Rect::new(4, 4, 3, 3));
    cache.invalidate_window_region(1, &damage);
    let clean_a = cache.clean_region(1).expect("window 1 cached");
    assert_eq!(clean_a.area(), frame_a.area() - damage.area());
    for y in 4..7 {
        for x in 4..7 {
            assert!(!clean_a.contains_point(x, y));
        }
    }
    assert!(clean_a.contains_point(3, 4));
    assert!(clean_a.contains_point(8, 8));
    assert_eq!(cache.clean_region(2), Some(&region_b));
    assert_eq!(cache.pending_len(2), 1);
    // Window 1's pending batch lost the damaged area; confirming it cannot
    // reintroduce damaged pixels.
    assert_eq!(cache.confirm(4, 40), vec![1, 2]);
    let clean_a = cache.clean_region(1).expect("window 1 cached");
    for rect in damage.rects() {
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                assert!(!clean_a.contains_point(x, y));
            }
        }
    }
    assert_eq!(cache.clean_region(2), Some(&region_b));

    // Full invalidation of window 1 leaves window 2 intact.
    cache.invalidate_window_region(1, &region_a);
    assert!(cache.clean_region(1).unwrap().is_empty());
    assert_eq!(cache.pending_len(1), 0);
    assert_eq!(cache.clean_region(2), Some(&region_b));
    assert_eq!(cache.pending_len(2), 0);

    // Unknown ids and empty damage are no-ops.
    cache.capture(2, frame_b, &region_b, &master, 5, 50);
    cache.invalidate_window_region(999, &region_b);
    cache.invalidate_window_region(2, &DamageRegion::empty());
    assert_eq!(cache.pending_len(2), 1);
    assert_eq!(cache.clean_region(2), Some(&region_b));
}

#[test]
fn invalidate_window_region_drops_and_trims_pending_batches() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(9, 24, 20);
    let frame = Rect::new(2, 2, 12, 10);
    let first = DamageRegion::from_rect(Rect::new(2, 2, 4, 4));
    let second = DamageRegion::from_rect(Rect::new(8, 6, 4, 4));
    cache.capture(1, frame, &first, &master, 1, 10);
    cache.capture(1, frame, &second, &master, 2, 11);
    assert_eq!(cache.pending_len(1), 2);

    cache.invalidate_window_region(1, &first);
    assert_eq!(cache.pending_len(1), 1); // the whole first batch was dropped
    cache.invalidate_window_region(1, &DamageRegion::from_rect(Rect::new(8, 6, 2, 2)));
    assert_eq!(cache.pending_len(1), 2); // trimmed to bottom + right strips

    assert_eq!(cache.confirm(3, 20), vec![1]);
    let clean = cache.clean_region(1).expect("cached");
    assert_eq!(clean.area(), 4 * 2 + 2 * 2);
    assert!(!clean.contains_point(8, 6));
    assert!(!clean.contains_point(9, 7));
    assert!(clean.contains_point(10, 8));
    assert!(clean.contains_point(8, 9));
}

#[test]
fn pending_invalidation_drops_unconfirmed_captures_but_keeps_clean() {
    let mut cache = OcclusionCache::new(CacheLimits::default());
    cache.observe_stack(&[1], 0);
    let master_a = fill_master(3, 24, 20);
    let master_b = fill_master(15, 24, 20);
    let frame = Rect::new(4, 4, 8, 6);
    let region = DamageRegion::from_rect(frame);
    cache.capture(1, frame, &region, &master_a, 1, 10);
    assert_eq!(cache.confirm(2, 20), vec![1]);
    let clean_before = cache.clean_region(1).expect("cached").clone();

    // A geometry/cover change with the same id list drops pending only.
    cache.capture(1, frame, &region, &master_b, 3, 30);
    assert_eq!(cache.pending_len(1), 1);
    let generation = cache.generation();
    cache.invalidate_pending();
    assert!(cache.generation() > generation);
    assert_eq!(cache.pending_len(1), 0);
    assert_eq!(cache.clean_region(1).unwrap(), &clean_before);
    assert!(cache.confirm(4, 40).is_empty());
    let (frame_buf, _) = cache.fill_ops(1, &region, (4, 4), 32).unwrap();
    let pixels = frame_buf.lock().unwrap();
    assert_eq!(frame_pixel(&pixels, 0, 0), pattern(3, 4, 4));
}

#[test]
fn damage_inside_pending_batch_prevents_promotion() {
    let mut cache = cache();
    cache.observe_stack(&[1], 0);
    let master = fill_master(12, 24, 20);
    let frame = Rect::new(2, 2, 8, 6);
    let full_region = DamageRegion::from_rect(frame);
    cache.capture(1, frame, &full_region, &master, 1, 10);
    let damage = DamageRegion::from_rect(Rect::new(4, 4, 2, 2));
    cache.invalidate_region(&damage);
    assert!(cache.pending_len(1) >= 1);
    assert_eq!(cache.confirm(2, 20), vec![1]);
    let clean = cache.clean_region(1).expect("cached");
    assert!(!clean.contains_point(4, 4));
    assert!(!clean.contains_point(5, 5));
    assert!(clean.contains_point(6, 6));
    assert!(clean.contains_point(2, 2));
    assert!(clean.contains_point(9, 7));

    let mut whole = OcclusionCache::new(CacheLimits::default());
    whole.observe_stack(&[1], 0);
    whole.capture(1, frame, &full_region, &master, 1, 10);
    whole.invalidate_region(&full_region);
    assert_eq!(whole.pending_len(1), 0);
    assert!(whole.confirm(2, 20).is_empty());
    assert!(whole.clean_region(1).unwrap().is_empty());
}

#[derive(Debug, Clone)]
enum Op {
    Observe(u8, u64),
    Capture {
        id: u32,
        frame: u8,
        view: u8,
        seed: u8,
        now: u64,
    },
    Confirm {
        now: u64,
    },
    Invalidate(u32),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => (0_u8..3, 0_u64..2_000).prop_map(|(order, now)| Op::Observe(order, now)),
        5 => (1_u32..4, 0_u8..4, 0_u8..4, any::<u8>(), 0_u64..2_000)
            .prop_map(|(id, frame, view, seed, now)| Op::Capture { id, frame, view, seed, now }),
        3 => (0_u64..2_000).prop_map(|now| Op::Confirm { now }),
        1 => (1_u32..4).prop_map(Op::Invalidate),
    ]
}

const FRAMES: [Rect; 4] = [
    Rect {
        x: 0,
        y: 0,
        w: 8,
        h: 8,
    },
    Rect {
        x: 2,
        y: 2,
        w: 8,
        h: 8,
    },
    Rect {
        x: 4,
        y: 4,
        w: 10,
        h: 10,
    },
    Rect {
        x: 1,
        y: 1,
        w: 6,
        h: 10,
    },
];

fn visible_for(frame: Rect, view: u8) -> DamageRegion {
    match view {
        0 => DamageRegion::from_rect(frame),
        1 => DamageRegion::from_rect(Rect::new(
            frame.x,
            frame.y,
            (frame.w / 2).max(1),
            (frame.h / 2).max(1),
        )),
        2 => {
            let mut region = DamageRegion::empty();
            region.add(Rect::new(frame.x, frame.y, frame.w / 2, frame.h));
            region.add(Rect::new(
                frame.x + frame.w / 2,
                frame.y,
                frame.w - frame.w / 2,
                frame.h,
            ));
            region
        }
        _ => DamageRegion::from_rect(Rect::new(
            frame.x + 1,
            frame.y + 1,
            frame.w - 2,
            frame.h - 2,
        )),
    }
}

#[derive(Default)]
struct Model {
    clean: HashMap<u32, HashMap<(u16, u16), [u8; 4]>>,
    pending: HashMap<u32, HashMap<(u16, u16), [u8; 4]>>,
    frames: HashMap<u32, Rect>,
}

fn region_pixels(region: &DamageRegion) -> std::collections::HashSet<(u16, u16)> {
    let mut pixels = std::collections::HashSet::new();
    for rect in region.rects() {
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                pixels.insert((u16::try_from(x).unwrap(), u16::try_from(y).unwrap()));
            }
        }
    }
    pixels
}

fn check_id(cache: &OcclusionCache, model: &Model, id: u32) {
    let full_region = full(16, 16);
    match model.frames.get(&id) {
        None => {
            assert!(cache.clean_region(id).is_none());
            assert!(cache.fill_ops(id, &full_region, (0, 0), 64).is_none());
            assert_eq!(cache.pending_len(id), 0);
        }
        Some(&frame) => {
            let clean = cache.clean_region(id).expect("cached window");
            let clean_pixels = region_pixels(clean);
            let expected = model.clean.get(&id);
            let (shared, ops) = cache
                .fill_ops(
                    id,
                    &full_region,
                    (
                        u32::try_from(frame.x).unwrap(),
                        u32::try_from(frame.y).unwrap(),
                    ),
                    u32::try_from(frame.w).unwrap() * 4,
                )
                .expect("fill ops");
            let guard = shared.lock().unwrap();
            assert_eq!(
                guard.dims(),
                (
                    u16::try_from(frame.w).unwrap(),
                    u16::try_from(frame.h).unwrap()
                )
            );
            let mut covered = std::collections::HashSet::new();
            for op in &ops {
                assert_eq!(op.source, BlitSource::Window(app_surface_id(id)));
                assert_eq!(op.corners, None);
                assert_eq!(op.rows, u32::try_from(op.src.h).unwrap());
                assert_eq!(op.row_bytes, u32::try_from(op.src.w).unwrap() * 4);
                for row in 0..op.src.h {
                    for col in 0..op.src.w {
                        let local = (
                            u16::try_from(op.src.x + col).unwrap(),
                            u16::try_from(op.src.y + row).unwrap(),
                        );
                        let master = (
                            u16::try_from(frame.x + op.src.x + col).unwrap(),
                            u16::try_from(frame.y + op.src.y + row).unwrap(),
                        );
                        assert!(clean_pixels.contains(&master));
                        assert!(covered.insert(master));
                        let value = frame_pixel(&guard, local.0, local.1);
                        let confirmed = expected.and_then(|map| map.get(&master)).copied();
                        assert_eq!(
                            confirmed,
                            Some(value),
                            "unconfirmed pixel leaked for window {id}"
                        );
                    }
                }
            }
            for &(x, y) in &clean_pixels {
                let local_x = u16::try_from(i32::from(x) - frame.x).unwrap();
                let local_y = u16::try_from(i32::from(y) - frame.y).unwrap();
                let value = frame_pixel(&guard, local_x, local_y);
                assert_eq!(
                    expected.and_then(|map| map.get(&(x, y))).copied(),
                    Some(value),
                    "clean pixel differs from confirmed value for window {id}"
                );
            }
            assert!(covered.is_subset(&clean_pixels));
        }
    }
}

fn run_sequence(ops: &[Op]) {
    let mut cache = OcclusionCache::new(CacheLimits {
        max_cached_windows: 8,
        max_window_bytes: 16 * 16 * 4,
        max_total_bytes: 64 * 16 * 16 * 4,
        settle_ms: 250,
    });
    let mut model = Model::default();
    let mut seq = 1_u64;
    for op in ops {
        seq += 1;
        match op {
            Op::Observe(order, now) => {
                let lists: [&[u32]; 3] = [&[1], &[2, 1], &[1, 2, 3]];
                let list = lists[usize::from(*order) % lists.len()];
                if cache.observe_stack(list, *now) {
                    model.pending.clear();
                }
            }
            Op::Capture {
                id,
                frame,
                view,
                seed,
                now,
            } => {
                let frame_rect = FRAMES[usize::from(*frame) % FRAMES.len()];
                let visible = visible_for(frame_rect, *view);
                let master = fill_master(*seed, 16, 16);
                cache.capture(*id, frame_rect, &visible, &master, seq, *now);
                if model.frames.get(id).copied() != Some(frame_rect) {
                    model.clean.remove(id);
                    model.pending.remove(id);
                    model.frames.insert(*id, frame_rect);
                }
                let pending = model.pending.entry(*id).or_default();
                for rect in visible.clipped(frame_rect).rects() {
                    for y in rect.y..rect.bottom() {
                        for x in rect.x..rect.right() {
                            pending.insert(
                                (u16::try_from(x).unwrap(), u16::try_from(y).unwrap()),
                                pattern(
                                    *seed,
                                    u16::try_from(x).unwrap(),
                                    u16::try_from(y).unwrap(),
                                ),
                            );
                        }
                    }
                }
            }
            Op::Confirm { now } => {
                let promoted = cache.confirm(seq, *now);
                for id in promoted {
                    if let Some(pending) = model.pending.remove(&id) {
                        model.clean.entry(id).or_default().extend(pending);
                    }
                }
            }
            Op::Invalidate(id) => {
                cache.invalidate(*id);
                model.clean.remove(id);
                model.pending.remove(id);
                model.frames.remove(id);
            }
        }
        for id in 1..=3_u32 {
            check_id(&cache, &model, id);
        }
    }
}

proptest! {
    #[test]
    fn occlusion_never_leaks_unconfirmed_pixels(ops in prop::collection::vec(op_strategy(), 0..30)) {
        run_sequence(&ops);
    }
}

#[test]
fn sequence_runner_smoke() {
    run_sequence(&[
        Op::Observe(2, 0),
        Op::Capture {
            id: 1,
            frame: 0,
            view: 0,
            seed: 1,
            now: 10,
        },
        Op::Confirm { now: 20 },
        Op::Capture {
            id: 1,
            frame: 0,
            view: 1,
            seed: 9,
            now: 30,
        },
        Op::Observe(0, 40),
        Op::Confirm { now: 50 },
        Op::Invalidate(1),
        Op::Capture {
            id: 2,
            frame: 2,
            view: 2,
            seed: 4,
            now: 60,
        },
        Op::Confirm { now: 70 },
    ]);
}
