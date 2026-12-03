pub mod aggregate;
pub mod input;
pub mod json;
pub mod report;

pub use aggregate::{analyze, compare, CallSiteChange, MetricDelta};
pub use input::{
    parse_document, read_document, CallSite, CargoMetadata, CargoPackage, ExpansionStat,
    InputDocument, InputError, Provenance, UnsupportedSyntax,
};
pub use report::{AnalysisReport, ComparisonReport};
