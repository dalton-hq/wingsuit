//! Latency bench: synthetic speech fixtures with ground truth, and the early cut-in rate.
//!
//! [`run::bench_run`] plays the fixtures through the runtime; `wingsuit bench` drives it.

pub mod cutin;
pub mod ends;
// `gen` is a reserved word in edition 2024, hence the raw identifier; the items are
// re-exported below so callers never need to spell it.
pub mod r#gen;
pub mod run;
pub mod truth;

pub use cutin::{early_cut_in_rate, early_cut_in_rate_with};
pub use ends::{TrueEnd, true_ends};
pub use r#gen::{concat_with_silence, gen_audio};
pub use run::{BenchOpts, BenchReport, RateRow, SttChoice, bench_report, bench_run};
pub use truth::{SegTruth, Spec, SpecSegment, Truth, load_specs, truth_marks};
