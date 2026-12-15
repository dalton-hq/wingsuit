//! Latency bench: synthetic speech fixtures with ground truth, and the early cut-in rate.
//!
//! The runner (`bench_run`) and the `wingsuit bench` subcommand plug into these pieces.

pub mod cutin;
// `gen` is a reserved word in edition 2024, hence the raw identifier; the items are
// re-exported below so callers never need to spell it.
pub mod r#gen;
pub mod truth;

pub use cutin::early_cut_in_rate;
pub use r#gen::{concat_with_silence, gen_audio};
pub use truth::{SegTruth, Spec, SpecSegment, Truth, load_specs, truth_marks};
