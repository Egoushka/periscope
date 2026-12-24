//! The one network policy. `rules` judges a single address or name and is all the engine's exit proxy needs;
//! `guard` (feature `guard`) applies the same rules to whole URLs and to DNS answers.
pub mod rules;

#[cfg(feature = "guard")]
pub mod guard;
