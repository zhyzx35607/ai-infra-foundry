//! Deterministic write-ahead log recovery and crash-point simulation.

pub mod recovery;
pub mod schedule;
mod types;

pub use recovery::{recover, Recovery};
pub use schedule::{
    crash_schedule, crash_schedule_with_config, simulate, Boundary, CrashPoint, ScheduleConfig,
};
pub use types::{RecordKind, WalRecord};
