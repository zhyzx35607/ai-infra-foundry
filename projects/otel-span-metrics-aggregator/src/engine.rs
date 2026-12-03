use std::collections::{BTreeMap, VecDeque};

use serde::Serialize;

use crate::decoder::DecoderDiagnostic;
use crate::metrics::{MetricAccumulator, MetricSnapshot};
use crate::model::Span;
use crate::window::{WindowBounds, WindowConfig, WindowConfigError, WindowManager};

const DEFAULT_HISTOGRAM_BOUNDS_SECONDS: &[f64] = &[
    0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub window: WindowConfig,
    pub max_series_per_window: usize,
    pub histogram_bounds_seconds: Vec<f64>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            window: WindowConfig::tumbling(60_000_000_000, 5_000_000_000),
            max_series_per_window: 1_000,
            histogram_bounds_seconds: DEFAULT_HISTOGRAM_BOUNDS_SECONDS.to_vec(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EngineDiagnostic {
    pub line: Option<usize>,
    pub code: String,
    pub message: String,
    pub span_id: Option<String>,
    pub event_time_nanos: Option<u64>,
    pub watermark_nanos: Option<u64>,
}

impl From<DecoderDiagnostic> for EngineDiagnostic {
    fn from(diagnostic: DecoderDiagnostic) -> Self {
        Self {
            line: diagnostic.line,
            code: diagnostic.code,
            message: diagnostic.message,
            span_id: None,
            event_time_nanos: None,
            watermark_nanos: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EngineWindow {
    pub start_nanos: u64,
    pub end_nanos: u128,
    pub metrics: MetricSnapshot,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EngineReport {
    pub watermark_nanos: Option<u64>,
    pub windows: Vec<EngineWindow>,
    pub diagnostics: Vec<EngineDiagnostic>,
}

#[derive(Debug)]
pub enum EngineError {
    InvalidWindowConfig(WindowConfigError),
    Finished,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidWindowConfig(error) => error.fmt(formatter),
            Self::Finished => formatter.write_str("span metrics engine has been finished"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<WindowConfigError> for EngineError {
    fn from(error: WindowConfigError) -> Self {
        Self::InvalidWindowConfig(error)
    }
}

#[derive(Default)]
struct DependencyState {
    span_services: BTreeMap<(String, String), String>,
    waiting_children: BTreeMap<(String, String), VecDeque<String>>,
    stored_links: usize,
}

/// Aggregates spans into event-time windows and retains a deterministic JSON report.
pub struct SpanMetricsEngine {
    config: EngineConfig,
    windows: WindowManager,
    accumulators: BTreeMap<WindowBounds, MetricAccumulator>,
    dependency_state: BTreeMap<WindowBounds, DependencyState>,
    dependency_capacity: usize,
    finalized_windows: Vec<EngineWindow>,
    diagnostics: Vec<EngineDiagnostic>,
    finished: bool,
}

impl SpanMetricsEngine {
    pub fn new(config: EngineConfig) -> Result<Self, EngineError> {
        let windows = WindowManager::new(config.window)?;
        let dependency_capacity = config.max_series_per_window.max(1).saturating_mul(16);
        Ok(Self {
            config,
            windows,
            accumulators: BTreeMap::new(),
            dependency_state: BTreeMap::new(),
            dependency_capacity,
            finalized_windows: Vec::new(),
            diagnostics: Vec::new(),
            finished: false,
        })
    }

    /// Aggregate one decoded span and finalize any windows closed by its watermark.
    pub fn process_span(&mut self, span: Span) -> Result<(), EngineError> {
        if self.finished {
            return Err(EngineError::Finished);
        }

        let event_time_nanos = span.end_time_unix_nano;
        let update = self
            .windows
            .observe(event_time_nanos)
            .map_err(|_| EngineError::Finished)?;
        let assigned_windows = if update.accepted {
            self.windows.assign(event_time_nanos)
        } else {
            Vec::new()
        };
        if update.late {
            let applied = !assigned_windows.is_empty();
            let code = if applied {
                "late_span_updated"
            } else {
                "late_span_dropped"
            };
            self.diagnostics.push(EngineDiagnostic {
                line: None,
                code: code.to_owned(),
                message: if applied {
                    "late span was applied to windows that remain open".to_owned()
                } else {
                    "late span was rejected by policy or no longer belongs to an open window"
                        .to_owned()
                },
                span_id: Some(span.span_id.clone()),
                event_time_nanos: Some(event_time_nanos),
                watermark_nanos: Some(update.watermark_nanos),
            });
        }

        for window in assigned_windows {
            let accumulator = self.accumulators.entry(window).or_insert_with(|| {
                MetricAccumulator::new(
                    self.config.max_series_per_window,
                    self.config.histogram_bounds_seconds.clone(),
                )
            });
            accumulator.record_span(&span);
            Self::record_dependency(
                &mut self.dependency_state,
                self.dependency_capacity,
                window,
                accumulator,
                &span,
            );
        }

        self.finalize_ready_windows();
        Ok(())
    }

    /// Attach a decoder diagnostic to the final JSON report.
    pub fn record_decoder_diagnostic(&mut self, diagnostic: DecoderDiagnostic) {
        self.diagnostics.push(diagnostic.into());
    }

    /// Finalize the remaining non-empty windows. Repeated calls are harmless.
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        let bounds = self.windows.finish();
        self.finalize_windows(bounds);
        self.finished = true;
    }

    pub fn report(&self) -> EngineReport {
        EngineReport {
            watermark_nanos: self.windows.watermark_nanos(),
            windows: self.finalized_windows.clone(),
            diagnostics: self.diagnostics.clone(),
        }
    }

    /// Drain completed windows for long-running callers that stream output elsewhere.
    pub fn take_finalized_windows(&mut self) -> Vec<EngineWindow> {
        std::mem::take(&mut self.finalized_windows)
    }

    pub fn take_diagnostics(&mut self) -> Vec<EngineDiagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    fn record_dependency(
        dependency_state: &mut BTreeMap<WindowBounds, DependencyState>,
        dependency_capacity: usize,
        window: WindowBounds,
        accumulator: &mut MetricAccumulator,
        span: &Span,
    ) {
        let state = dependency_state.entry(window).or_default();
        let current_key = (span.trace_id.clone(), span.span_id.clone());
        let parent_key = span
            .parent_span_id
            .as_ref()
            .map(|parent_id| (span.trace_id.clone(), parent_id.clone()));

        if let Some(parent_key) = parent_key {
            if let Some(parent_service) = state.span_services.get(&parent_key) {
                accumulator.record_dependency(parent_service, &span.service_name);
            } else if state.stored_links < dependency_capacity {
                state
                    .waiting_children
                    .entry(parent_key)
                    .or_default()
                    .push_back(span.service_name.clone());
                state.stored_links += 1;
            }
        }

        if !state.span_services.contains_key(&current_key)
            && state.stored_links < dependency_capacity
        {
            state
                .span_services
                .insert(current_key.clone(), span.service_name.clone());
            state.stored_links += 1;
        }

        if let Some(children) = state.waiting_children.remove(&current_key) {
            state.stored_links = state.stored_links.saturating_sub(children.len());
            for child_service in children {
                accumulator.record_dependency(&span.service_name, &child_service);
            }
        }
    }

    fn finalize_ready_windows(&mut self) {
        let bounds = self.windows.finalize_ready();
        self.finalize_windows(bounds);
    }

    fn finalize_windows(&mut self, bounds: Vec<WindowBounds>) {
        for window in bounds {
            self.dependency_state.remove(&window);
            if let Some(accumulator) = self.accumulators.remove(&window) {
                self.finalized_windows.push(EngineWindow {
                    start_nanos: window.start_nanos,
                    end_nanos: window.end_nanos,
                    metrics: accumulator.snapshot(),
                });
            }
        }
        self.finalized_windows
            .sort_by_key(|window| window.start_nanos);
    }
}
