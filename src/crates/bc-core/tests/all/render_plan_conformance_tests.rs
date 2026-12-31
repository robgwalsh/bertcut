//! The preview compositor asks `TimelineResolver` what a single frame shows;
//! the export argument builder asks `render_plan` what a whole span shows.
//! These tests assert the two answers agree for every frame.
//!
//! This is the WYSIWYG contract. Without it the two derivations drift at some rounding
//! boundary, the exported file stops matching the preview, and the editor becomes
//! untrustworthy in a way that is very hard to debug after the fact.

use std::sync::Arc;

use bc_core::edits::timeline_edits;
use bc_core::model::{OutputFormat, OverlayClip, Project, RectI, project_invariants};
use bc_core::time::FrameRange;
use bc_core::timeline::{TimelineResolver, render_plan};

use crate::support;

/// A tiny deterministic generator standing in for System.Random: the exact sequence does
/// not matter, only that a seed reproduces.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // Mix the seed so small seeds do not start in a near-zero state.
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// Uniform in `[low, high)`.
    fn range_i64(&mut self, low: i64, high: i64) -> i64 {
        assert!(high > low);
        low + (self.next_u64() % (high - low) as u64) as i64
    }

    /// Uniform in `[low, high)`.
    fn range(&mut self, low: i32, high: i32) -> i32 {
        self.range_i64(i64::from(low), i64::from(high)) as i32
    }
}

#[test]
fn plan_and_resolver_agree_on_every_frame_of_generated_projects() {
    // Fixed seed: a failure must be reproducible, and a flaky conformance test would
    // be worse than no test at all.
    let mut rng = Rng::new(20_260_813);

    for iteration in 0..300 {
        let project = generate_project(&mut rng);
        assert_conformance(&project, iteration);
    }
}

#[test]
fn plan_covers_the_timeline_exactly_once_with_no_gaps() {
    let mut rng = Rng::new(7);

    for _ in 0..200 {
        let project = generate_project(&mut rng);
        let plan = render_plan::build(&project);

        let mut expected = 0;
        for segment in &plan {
            assert_eq!(expected, segment.timeline.start);
            assert!(
                segment.timeline.length() > 0,
                "plan produced an empty segment"
            );
            expected = segment.timeline.end;
        }

        assert_eq!(project.duration_frames(), expected);
    }
}

#[test]
fn plan_splits_at_crop_boundaries_so_each_segment_has_one_constant_crop() {
    let mut p = support::single(600);
    p = timeline_edits::set_crop(&p, FrameRange::new(200, 400), support::half_crop(100, 60));

    let plan = render_plan::build(&p);

    assert_eq!(3, plan.len());
    assert_eq!(None, plan[0].crop);
    assert_eq!(Some(support::half_crop(100, 60)), plan[1].crop);
    assert_eq!(FrameRange::new(200, 400), plan[1].timeline);
    assert_eq!(None, plan[2].crop);
}

fn assert_conformance(project: &Arc<Project>, iteration: i32) {
    let plan = render_plan::build(project);
    let mut resolver = TimelineResolver::new(project.clone());

    for segment in &plan {
        for t in segment.timeline.start..segment.timeline.end {
            let resolved = resolver.resolve(t);
            assert!(
                resolved.is_some(),
                "iteration {iteration}: frame {t} did not resolve"
            );

            let r = resolved.unwrap();
            let offset = t - segment.timeline.start;

            assert!(
                segment.source_id == r.source_id,
                "iteration {iteration}, frame {t}: plan says source {}, resolver says {}",
                segment.source_id,
                r.source_id
            );

            assert!(
                segment.source_start_frame + offset == r.source_frame,
                "iteration {iteration}, frame {t}: plan projects source frame {}, resolver says {}",
                segment.source_start_frame + offset,
                r.source_frame
            );

            assert!(
                segment.crop == r.crop,
                "iteration {iteration}, frame {t}: plan crop {:?}, resolver crop {:?}",
                segment.crop,
                r.crop
            );

            assert!(
                segment.overlay.map(|o| o.source_id) == r.overlay.map(|o| o.source_id),
                "iteration {iteration}, frame {t}: overlay source mismatch"
            );

            if segment.overlay.is_some() {
                assert!(
                    segment.overlay_source_start_frame + offset == r.overlay_source_frame,
                    "iteration {iteration}, frame {t}: plan projects overlay source frame {}, resolver says {}",
                    segment.overlay_source_start_frame + offset,
                    r.overlay_source_frame
                );
            }
        }
    }
}

/// Builds a project by applying a random sequence of real edits, so the generated
/// documents are ones the app can actually reach rather than hand-assembled shapes.
fn generate_project(rng: &mut Rng) -> Arc<Project> {
    let mut p = timeline_edits::import_source(&support::empty(), support::source(0, 400), true);
    p = timeline_edits::import_source(&p, support::source(0, 300), false);

    let operations = rng.range(1, 9);
    let mut i = 0;
    while i < operations && p.duration_frames() > 8 {
        let range = random_range(rng, p.duration_frames());

        match rng.range(0, 4) {
            0 => p = timeline_edits::ripple_delete(&p, range),

            1 => p = timeline_edits::set_crop(&p, range, random_crop(rng, &p.output)),

            2 => {
                let overlay_source = &p.sources[rng.range(0, p.sources.len() as i32) as usize];
                let max_start = (overlay_source.frame_count - range.length()).max(0);
                let source_id = overlay_source.id;
                let source_start = if max_start == 0 {
                    0
                } else {
                    rng.range_i64(0, max_start)
                };
                p = timeline_edits::add_overlay(
                    &p,
                    OverlayClip::new(
                        range,
                        source_id,
                        source_start,
                        RectI::new(rng.range(0, 600), rng.range(0, 400), 320, 192),
                    ),
                );
            }

            _ => p = timeline_edits::clear_crop(&p, range),
        }

        project_invariants::check(&p);
        i += 1;
    }

    p
}

fn random_range(rng: &mut Rng, duration: i64) -> FrameRange {
    let start = rng.range_i64(0, (duration - 2).max(1));
    let length = rng.range_i64(1, 2.max(120.min(duration - start)));
    FrameRange::from_length(start, length)
}

/// A crop of any shape, which is the only kind there is: the two edges are independent
/// and the only rule left is that both are even.
fn random_crop(rng: &mut Rng, output: &OutputFormat) -> RectI {
    let w = rng.range(output.width / 4, output.width + 1) & !1;
    let h = rng.range(output.height / 4, output.height + 1) & !1;

    RectI::new(
        rng.range(0, output.width - w + 1),
        rng.range(0, output.height - h + 1),
        w,
        h,
    )
}
