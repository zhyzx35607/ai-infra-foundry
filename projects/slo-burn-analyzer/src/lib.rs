//! Streaming event-time multi-window SLO error-budget burn analysis.

pub mod config;
mod engine;

pub use config::{
    ConfigError, EventSemantics, LateEventPolicy, MissingDataPolicy, SliConfig, SloConfig,
};
pub use engine::{Analyzer, AnalyzerError, BreachCause, BreachInterval, Evaluation, Event, Update};
