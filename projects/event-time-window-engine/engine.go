package windowengine

import (
	"errors"
	"fmt"
	"sort"
	"sync"
)

// Event carries an event-time timestamp independently of the processing-time
// timestamp supplied to Process. T remains application-defined.
type Event[T any] struct {
	Key       string `json:"key"`
	EventTime int64  `json:"event_time"`
	Value     T      `json:"value"`
}

type Window struct {
	Start int64 `json:"start"`
	End   int64 `json:"end"`
}

type Result[A any] struct {
	Key       string `json:"key"`
	Window    Window `json:"window"`
	Value     A      `json:"value"`
	Revision  uint64 `json:"revision"`
	Corrected bool   `json:"corrected,omitempty"`
}

type LatePolicy uint8

const (
	LateDrop LatePolicy = iota
	LateSideOutput
	LateCorrection
)

var ErrInvalidConfig = errors.New("invalid window engine configuration")
var ErrStateLimit = errors.New("per-key window state limit reached")

type Reducer[T, A any] struct {
	Initial func() A
	Add     func(A, T) A
}

type Config struct {
	Size             int64
	Slide            int64
	AllowedLateness  int64
	MaxWindowsPerKey int
	LatePolicy       LatePolicy
}

type Metrics struct {
	Watermark       int64  `json:"watermark"`
	ProcessingTime  int64  `json:"processing_time"`
	RetainedWindows int    `json:"retained_windows"`
	PeakWindows     int    `json:"peak_windows"`
	LateRecords     uint64 `json:"late_records"`
	DroppedLate     uint64 `json:"dropped_late"`
	SideOutputLate  uint64 `json:"side_output_late"`
	Corrections     uint64 `json:"corrections"`
}

type state[A any] struct {
	value    A
	revision uint64
	closed   bool
}
type Snapshot[A any] struct {
	Started   bool        `json:"started"`
	Watermark int64       `json:"watermark"`
	Metrics   Metrics     `json:"metrics"`
	Windows   []Result[A] `json:"windows"`
}
type Engine[T, A any] struct {
	mu        sync.Mutex
	cfg       Config
	reducer   Reducer[T, A]
	watermark int64
	started   bool
	states    map[string]map[Window]*state[A]
	metrics   Metrics
}

type Output[T, A any] struct {
	Results []Result[A] `json:"results,omitempty"`
	Late    *Event[T]   `json:"late,omitempty"`
}

func New[T, A any](cfg Config, reducer Reducer[T, A]) (*Engine[T, A], error) {
	if cfg.Size <= 0 || cfg.Slide <= 0 || cfg.AllowedLateness < 0 || cfg.MaxWindowsPerKey <= 0 || cfg.LatePolicy > LateCorrection || reducer.Initial == nil || reducer.Add == nil {
		return nil, ErrInvalidConfig
	}
	return &Engine[T, A]{cfg: cfg, reducer: reducer, states: make(map[string]map[Window]*state[A])}, nil
}

// Process applies one event. processingTime is retained as an explicit separate
// clock input for callers and telemetry, while ordering and windows use EventTime.
func (e *Engine[T, A]) Process(event Event[T], processingTime int64) (Output[T, A], error) {
	e.mu.Lock()
	defer e.mu.Unlock()
	e.metrics.ProcessingTime = processingTime
	windows := e.windowsFor(event.EventTime)
	eligible := make([]Window, 0, len(windows))
	for _, w := range windows {
		if e.started && e.watermark >= saturatingAdd(w.End, e.cfg.AllowedLateness) {
			continue
		}
		eligible = append(eligible, w)
	}
	if len(eligible) == 0 {
		e.metrics.LateRecords++
		switch e.cfg.LatePolicy {
		case LateDrop:
			e.metrics.DroppedLate++
			return Output[T, A]{}, nil
		case LateSideOutput:
			e.metrics.SideOutputLate++
			copy := event
			return Output[T, A]{Late: &copy}, nil
		case LateCorrection:
			// Once a window is evicted its aggregate cannot be corrected.
			return Output[T, A]{}, nil
		}
	}
	keyStates := e.states[event.Key]
	newWindows := 0
	for _, w := range eligible {
		if keyStates == nil || keyStates[w] == nil {
			newWindows++
		}
	}
	if keyStates != nil && len(keyStates)+newWindows > e.cfg.MaxWindowsPerKey {
		return Output[T, A]{}, ErrStateLimit
	}
	if keyStates == nil {
		keyStates = make(map[Window]*state[A])
		e.states[event.Key] = keyStates
	}
	out := Output[T, A]{}
	for _, w := range eligible {
		s := keyStates[w]
		if s == nil {
			s = &state[A]{value: e.reducer.Initial()}
			keyStates[w] = s
		}
		s.value = e.reducer.Add(s.value, event.Value)
		if s.closed {
			s.revision++
			e.metrics.Corrections++
			out.Results = append(out.Results, Result[A]{Key: event.Key, Window: w, Value: s.value, Revision: s.revision, Corrected: true})
		}
	}
	e.updateRetained()
	return out, nil
}

func (e *Engine[T, A]) AdvanceWatermark(watermark int64) []Result[A] {
	e.mu.Lock()
	defer e.mu.Unlock()
	if e.started && watermark <= e.watermark {
		return nil
	}
	e.started = true
	e.watermark = watermark
	e.metrics.Watermark = watermark
	var out []Result[A]
	for key, windows := range e.states {
		for w, s := range windows {
			if !s.closed && watermark >= w.End {
				s.closed = true
				out = append(out, Result[A]{Key: key, Window: w, Value: s.value, Revision: s.revision})
			}
			if watermark >= saturatingAdd(w.End, e.cfg.AllowedLateness) {
				delete(windows, w)
			}
		}
		if len(windows) == 0 {
			delete(e.states, key)
		}
	}
	sortResults(out)
	e.updateRetained()
	return out
}

func (e *Engine[T, A]) Snapshot() Snapshot[A] {
	e.mu.Lock()
	defer e.mu.Unlock()
	var rows []Result[A]
	for key, windows := range e.states {
		for w, s := range windows {
			rows = append(rows, Result[A]{Key: key, Window: w, Value: s.value, Revision: s.revision})
		}
	}
	sortResults(rows)
	return Snapshot[A]{Started: e.started, Watermark: e.watermark, Metrics: e.metrics, Windows: rows}
}

// Restore replaces engine state from a snapshot produced by the same reducer type.
// Window aggregates are sufficient to resume because all future updates use Add.
func (e *Engine[T, A]) Restore(snapshot Snapshot[A]) error {
	e.mu.Lock()
	defer e.mu.Unlock()
	states := make(map[string]map[Window]*state[A])
	for _, row := range snapshot.Windows {
		if row.Window.End <= row.Window.Start {
			return fmt.Errorf("invalid snapshot window %v", row.Window)
		}
		windows := states[row.Key]
		if windows == nil {
			windows = make(map[Window]*state[A])
			states[row.Key] = windows
		}
		if _, exists := windows[row.Window]; exists {
			return fmt.Errorf("duplicate snapshot window %v", row.Window)
		}
		windows[row.Window] = &state[A]{value: row.Value, revision: row.Revision, closed: snapshot.Started && snapshot.Watermark >= row.Window.End}
	}
	e.states = states
	e.started = snapshot.Started
	e.watermark = snapshot.Watermark
	e.metrics = snapshot.Metrics
	e.updateRetained()
	return nil
}

func (e *Engine[T, A]) Metrics() Metrics { e.mu.Lock(); defer e.mu.Unlock(); return e.metrics }

func (e *Engine[T, A]) windowsFor(t int64) []Window {
	latest := floorDiv(t, e.cfg.Slide) * e.cfg.Slide
	count := int((e.cfg.Size-1)/e.cfg.Slide) + 1
	out := make([]Window, 0, count)
	for i := 0; i < count; i++ {
		start := latest - int64(i)*e.cfg.Slide
		end := saturatingAdd(start, e.cfg.Size)
		if t >= start && t < end {
			out = append(out, Window{Start: start, End: end})
		}
	}
	return out
}
func (e *Engine[T, A]) updateRetained() {
	n := 0
	for _, m := range e.states {
		n += len(m)
	}
	e.metrics.RetainedWindows = n
	if n > e.metrics.PeakWindows {
		e.metrics.PeakWindows = n
	}
}
func sortResults[A any](rows []Result[A]) {
	sort.Slice(rows, func(i, j int) bool {
		if rows[i].Key != rows[j].Key {
			return rows[i].Key < rows[j].Key
		}
		if rows[i].Window.Start != rows[j].Window.Start {
			return rows[i].Window.Start < rows[j].Window.Start
		}
		return rows[i].Window.End < rows[j].Window.End
	})
}
func floorDiv(a, b int64) int64 {
	q := a / b
	if a%b < 0 {
		q--
	}
	return q
}
func saturatingAdd(a, b int64) int64 {
	if b > 0 && a > int64(^uint64(0)>>1)-b {
		return int64(^uint64(0) >> 1)
	}
	if b < 0 && a < (-int64(^uint64(0)>>1)-1)-b {
		return -int64(^uint64(0)>>1) - 1
	}
	return a + b
}

// Validate makes configuration errors easier to report from command-line tools.
func (c Config) Validate() error {
	if c.Size <= 0 || c.Slide <= 0 || c.AllowedLateness < 0 || c.MaxWindowsPerKey <= 0 || c.LatePolicy > LateCorrection {
		return fmt.Errorf("%w: size, slide, lateness, limit, or policy", ErrInvalidConfig)
	}
	return nil
}
