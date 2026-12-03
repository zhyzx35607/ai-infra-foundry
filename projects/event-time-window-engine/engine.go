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
var ErrTimestampRange = errors.New("event timestamp cannot be represented by configured window")
var ErrInvalidSnapshot = errors.New("invalid engine snapshot")

type Reducer[T, A any] struct {
	Initial func() A
	Add     func(A, T) A
	Clone   func(A) A
}

type Config struct {
	Size             int64
	Slide            int64
	AllowedLateness  int64
	MaxWindowsPerKey int
	LatePolicy       LatePolicy
}

type Metrics struct {
	Watermark                int64  `json:"watermark"`
	ProcessingTime           int64  `json:"processing_time"`
	RetainedWindows          int    `json:"retained_windows"`
	PeakWindows              int    `json:"peak_windows"`
	LateRecords              uint64 `json:"late_records"`
	DroppedLate              uint64 `json:"dropped_late"`
	SideOutputLate           uint64 `json:"side_output_late"`
	Corrections              uint64 `json:"corrections"`
	ExpiredWindowMemberships uint64 `json:"expired_window_memberships"`
	UncorrectableLate        uint64 `json:"uncorrectable_late_records"`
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
	if err := cfg.Validate(); err != nil || reducer.Initial == nil || reducer.Add == nil {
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
	windows, err := e.windowsFor(event.EventTime)
	if err != nil {
		return Output[T, A]{}, err
	}
	late, expired := false, 0
	eligible := make([]Window, 0, len(windows))
	for _, w := range windows {
		closed := e.started && e.watermark >= w.End
		if closed {
			late = true
		}
		if e.started && windowExpired(e.watermark, w.End, e.cfg.AllowedLateness) {
			expired++
			continue
		}
		eligible = append(eligible, w)
	}
	if late {
		e.metrics.LateRecords++
		e.metrics.ExpiredWindowMemberships += uint64(expired)
		switch e.cfg.LatePolicy {
		case LateDrop:
			e.metrics.DroppedLate++
			return Output[T, A]{}, nil
		case LateSideOutput:
			e.metrics.SideOutputLate++
			copy := event
			return Output[T, A]{Late: &copy}, nil
		case LateCorrection:
			if len(eligible) == 0 {
				e.metrics.UncorrectableLate++
				return Output[T, A]{}, nil
			}
		}
	}
	if len(eligible) == 0 {
		return Output[T, A]{}, nil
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
			s = &state[A]{value: e.cloneValue(e.reducer.Initial()), closed: e.started && e.watermark >= w.End}
			keyStates[w] = s
		}
		s.value = e.reducer.Add(s.value, event.Value)
		if late && s.closed {
			s.revision++
			e.metrics.Corrections++
			out.Results = append(out.Results, Result[A]{Key: event.Key, Window: w, Value: e.cloneValue(s.value), Revision: s.revision, Corrected: true})
		}
	}
	sortResults(out.Results)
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
				out = append(out, Result[A]{Key: key, Window: w, Value: e.cloneValue(s.value), Revision: s.revision})
			}
			if windowExpired(watermark, w.End, e.cfg.AllowedLateness) {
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
			rows = append(rows, Result[A]{Key: key, Window: w, Value: e.cloneValue(s.value), Revision: s.revision})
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
	if snapshot.Metrics.RetainedWindows != len(snapshot.Windows) || snapshot.Metrics.PeakWindows < len(snapshot.Windows) {
		return fmt.Errorf("%w: retained-window metrics do not match state", ErrInvalidSnapshot)
	}
	if snapshot.Started && snapshot.Metrics.Watermark != snapshot.Watermark {
		return fmt.Errorf("%w: watermark metrics do not match state", ErrInvalidSnapshot)
	}
	states := make(map[string]map[Window]*state[A])
	for _, row := range snapshot.Windows {
		if row.Window.End <= row.Window.Start || row.Window.End-row.Window.Start != e.cfg.Size || floorMod(row.Window.Start, e.cfg.Slide) != 0 {
			return fmt.Errorf("%w: invalid window %v", ErrInvalidSnapshot, row.Window)
		}
		if snapshot.Started && windowExpired(snapshot.Watermark, row.Window.End, e.cfg.AllowedLateness) {
			return fmt.Errorf("%w: expired window %v is retained", ErrInvalidSnapshot, row.Window)
		}
		windows := states[row.Key]
		if windows == nil {
			windows = make(map[Window]*state[A])
			states[row.Key] = windows
		}
		if _, exists := windows[row.Window]; exists {
			return fmt.Errorf("%w: duplicate window %v", ErrInvalidSnapshot, row.Window)
		}
		if len(windows) >= e.cfg.MaxWindowsPerKey {
			return fmt.Errorf("%w: key %q exceeds configured state limit", ErrInvalidSnapshot, row.Key)
		}
		windows[row.Window] = &state[A]{value: e.cloneValue(row.Value), revision: row.Revision, closed: snapshot.Started && snapshot.Watermark >= row.Window.End}
	}
	e.states = states
	e.started = snapshot.Started
	e.watermark = snapshot.Watermark
	e.metrics = snapshot.Metrics
	e.updateRetained()
	return nil
}

func (e *Engine[T, A]) Metrics() Metrics { e.mu.Lock(); defer e.mu.Unlock(); return e.metrics }

func (e *Engine[T, A]) cloneValue(value A) A {
	if e.reducer.Clone != nil {
		return e.reducer.Clone(value)
	}
	return value
}

func (e *Engine[T, A]) windowsFor(t int64) ([]Window, error) {
	rem := t % e.cfg.Slide
	if rem < 0 {
		rem += e.cfg.Slide
	}
	latest, ok := checkedSub(t, rem)
	if !ok {
		if rem < e.cfg.Size {
			return nil, ErrTimestampRange
		}
		return nil, nil
	}
	count := int((e.cfg.Size-1)/e.cfg.Slide) + 1
	out := make([]Window, 0, count)
	for i := 0; i < count; i++ {
		delta := int64(i) * e.cfg.Slide // bounded by the validated membership count
		start, ok := checkedSub(latest, delta)
		if !ok {
			if delta < e.cfg.Size-rem {
				return nil, ErrTimestampRange
			}
			break // older starts are outside int64 and cannot form representable windows
		}
		end, ok := checkedAdd(start, e.cfg.Size)
		if !ok {
			return nil, ErrTimestampRange
		}
		if t >= start && t < end {
			out = append(out, Window{Start: start, End: end})
		}
	}
	return out, nil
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
func floorMod(a, b int64) int64 {
	r := a % b
	if r < 0 {
		r += b
	}
	return r
}
func checkedAdd(a, b int64) (int64, bool) {
	result := a + b
	if b > 0 && result < a || b < 0 && result > a {
		return 0, false
	}
	return result, true
}
func checkedSub(a, b int64) (int64, bool) {
	result := a - b
	if b > 0 && result > a || b < 0 && result < a {
		return 0, false
	}
	return result, true
}
func windowExpired(watermark, end, allowedLateness int64) bool {
	deadline, ok := checkedAdd(end, allowedLateness)
	return ok && watermark >= deadline
}

// Validate makes configuration errors easier to report from command-line tools.
func (c Config) Validate() error {
	if c.Size <= 0 || c.Slide <= 0 || c.AllowedLateness < 0 || c.MaxWindowsPerKey <= 0 || c.LatePolicy > LateCorrection ||
		(c.Size-1)/c.Slide+1 > int64(c.MaxWindowsPerKey) {
		return fmt.Errorf("%w: size, slide, lateness, limit, or policy", ErrInvalidConfig)
	}
	return nil
}
