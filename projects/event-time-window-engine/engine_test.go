package windowengine

import (
	"errors"
	"reflect"
	"testing"
)

func sumEngine(t *testing.T, policy LatePolicy) *Engine[int, int] {
	t.Helper()
	e, err := New(Config{Size: 10, Slide: 5, AllowedLateness: 5, MaxWindowsPerKey: 20, LatePolicy: policy}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	return e
}

func TestReorderedReplayAcrossWatermarks(t *testing.T) {
	replay := func(events [][]Event[int]) ([]Result[int], Snapshot[int]) {
		e := sumEngine(t, LateCorrection)
		var results []Result[int]
		for _, batch := range events {
			for _, event := range batch {
				out, err := e.Process(event, 100)
				if err != nil {
					t.Fatal(err)
				}
				results = append(results, out.Results...)
			}
			results = append(results, e.AdvanceWatermark(10)...)
		}
		results = append(results, e.AdvanceWatermark(100)...)
		return results, e.Snapshot()
	}

	left := [][]Event[int]{
		{{Key: "k", EventTime: 1, Value: 2}, {Key: "k", EventTime: 7, Value: 3}},
		{{Key: "k", EventTime: 3, Value: 4}},
	}
	right := [][]Event[int]{
		{{Key: "k", EventTime: 7, Value: 3}, {Key: "k", EventTime: 1, Value: 2}},
		{{Key: "k", EventTime: 3, Value: 4}},
	}
	leftResults, leftState := replay(left)
	rightResults, rightState := replay(right)
	if !reflect.DeepEqual(leftResults, rightResults) || !reflect.DeepEqual(leftState.Windows, rightState.Windows) {
		t.Fatalf("reordered replay differs: results %v != %v; state %v != %v", leftResults, rightResults, leftState.Windows, rightState.Windows)
	}
	if leftState.Metrics.RetainedWindows != 0 || leftState.Metrics.Corrections == 0 || leftState.Metrics.ExpiredWindowMemberships != 1 {
		t.Fatalf("expected corrections followed by eviction, got %+v", leftState.Metrics)
	}
}

func TestWatermarkBoundariesAndCorrection(t *testing.T) {
	e, err := New(Config{Size: 10, Slide: 10, AllowedLateness: 5, MaxWindowsPerKey: 2, LatePolicy: LateCorrection}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.Process(Event[int]{Key: "a", EventTime: 9, Value: 5}, 1000); err != nil {
		t.Fatal(err)
	}
	if closed := e.AdvanceWatermark(9); len(closed) != 0 {
		t.Fatalf("window closed before its end: %v", closed)
	}
	if closed := e.AdvanceWatermark(10); len(closed) != 1 || closed[0].Window != (Window{Start: 0, End: 10}) || closed[0].Value != 5 {
		t.Fatalf("window should close at end: %v", closed)
	}
	correction, err := e.Process(Event[int]{Key: "a", EventTime: 5, Value: 7}, 2000)
	if err != nil || len(correction.Results) != 1 || correction.Results[0].Value != 12 || correction.Results[0].Revision != 1 || !correction.Results[0].Corrected {
		t.Fatalf("retained closed window correction=%+v err=%v", correction, err)
	}
	if got := e.AdvanceWatermark(14); len(got) != 0 || e.Metrics().RetainedWindows != 1 {
		t.Fatalf("window should remain retained before deadline: results=%v metrics=%+v", got, e.Metrics())
	}
	e.AdvanceWatermark(15)
	if got := e.Snapshot(); len(got.Windows) != 0 || got.Metrics.RetainedWindows != 0 {
		t.Fatalf("window should expire at end plus lateness: %+v", got)
	}
	tooLate, err := e.Process(Event[int]{Key: "a", EventTime: 6, Value: 1}, 3000)
	if err != nil || len(tooLate.Results) != 0 {
		t.Fatalf("expired correction should not emit: out=%+v err=%v", tooLate, err)
	}
	if m := e.Metrics(); m.Corrections != 1 || m.UncorrectableLate != 1 || m.ExpiredWindowMemberships != 1 || m.ProcessingTime != 3000 {
		t.Fatalf("unexpected metrics: %+v", m)
	}
}

func TestCorrectionCanPopulateRetainedEmptyWindow(t *testing.T) {
	e, err := New(Config{Size: 10, Slide: 10, AllowedLateness: 5, MaxWindowsPerKey: 1, LatePolicy: LateCorrection}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	e.AdvanceWatermark(10)
	out, err := e.Process(Event[int]{Key: "new", EventTime: 2, Value: 4}, 20)
	if err != nil || len(out.Results) != 1 || !out.Results[0].Corrected || out.Results[0].Revision != 1 {
		t.Fatalf("late event should populate retained closed window: out=%+v err=%v", out, err)
	}
	if closed := e.AdvanceWatermark(11); len(closed) != 0 {
		t.Fatalf("correction must not be emitted a second time on watermark advance: %v", closed)
	}
}

func TestDropAndSideOutputApplyRecordPolicy(t *testing.T) {
	for _, policy := range []LatePolicy{LateDrop, LateSideOutput} {
		e := sumEngine(t, policy)
		if _, err := e.Process(Event[int]{Key: "a", EventTime: 2, Value: 5}, 1); err != nil {
			t.Fatal(err)
		}
		e.AdvanceWatermark(10)
		late := Event[int]{Key: "a", EventTime: 3, Value: 7}
		out, err := e.Process(late, 2)
		if err != nil {
			t.Fatal(err)
		}
		if policy == LateDrop && (out.Late != nil || len(out.Results) != 0) {
			t.Fatalf("drop output=%+v", out)
		}
		if policy == LateSideOutput && (out.Late == nil || *out.Late != late) {
			t.Fatalf("side output=%+v", out)
		}
		for _, row := range e.Snapshot().Windows {
			if row.Value != 5 {
				t.Fatalf("late event changed aggregate under policy %d: %+v", policy, row)
			}
		}
		m := e.Metrics()
		if m.LateRecords != 1 || policy == LateDrop && m.DroppedLate != 1 || policy == LateSideOutput && m.SideOutputLate != 1 {
			t.Fatalf("policy %d metrics=%+v", policy, m)
		}
	}
}

func TestBoundedStateAndRestoreValidation(t *testing.T) {
	e, err := New(Config{Size: 10, Slide: 5, AllowedLateness: 5, MaxWindowsPerKey: 2, LatePolicy: LateSideOutput}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.Process(Event[int]{Key: "a", EventTime: 1}, 0); err != nil {
		t.Fatal(err)
	}
	if _, err := e.Process(Event[int]{Key: "a", EventTime: 50}, 0); !errors.Is(err, ErrStateLimit) {
		t.Fatalf("expected state limit, got %v", err)
	}
	if got := e.AdvanceWatermark(15); len(got) == 0 || e.Metrics().RetainedWindows != 0 {
		t.Fatalf("watermark should close and evict bounded state: results=%v metrics=%+v", got, e.Metrics())
	}
	late, err := e.Process(Event[int]{Key: "a", EventTime: 1, Value: 1}, 20)
	if err != nil || late.Late == nil || e.Metrics().RetainedWindows != 0 {
		t.Fatalf("expired event should side-output without state: out=%+v err=%v", late, err)
	}

	bad := Snapshot[int]{Metrics: Metrics{RetainedWindows: 3, PeakWindows: 3}, Windows: []Result[int]{
		{Key: "a", Window: Window{Start: 0, End: 10}},
		{Key: "a", Window: Window{Start: 5, End: 15}},
		{Key: "a", Window: Window{Start: 10, End: 20}},
	}}
	if err := e.Restore(bad); !errors.Is(err, ErrInvalidSnapshot) {
		t.Fatalf("restore accepted state beyond configured limit: %v", err)
	}
	if e.Metrics().RetainedWindows != 0 {
		t.Fatalf("failed restore mutated engine: %+v", e.Metrics())
	}
}

func TestSnapshotRestoreContinuesReplay(t *testing.T) {
	original := sumEngine(t, LateCorrection)
	if _, err := original.Process(Event[int]{Key: "k", EventTime: 2, Value: 4}, 100); err != nil {
		t.Fatal(err)
	}
	original.AdvanceWatermark(10)
	snapshot := original.Snapshot()
	restored := sumEngine(t, LateCorrection)
	if err := restored.Restore(snapshot); err != nil {
		t.Fatal(err)
	}
	event := Event[int]{Key: "k", EventTime: 3, Value: 6}
	left, err := original.Process(event, 200)
	if err != nil {
		t.Fatal(err)
	}
	right, err := restored.Process(event, 200)
	if err != nil {
		t.Fatal(err)
	}
	if !reflect.DeepEqual(left.Results, right.Results) || len(left.Results) != 1 || left.Results[0].Value != 10 {
		t.Fatalf("resumed replay differs: original=%+v restored=%+v", left, right)
	}
}

func TestSnapshotsAndResultsCloneReferenceAggregates(t *testing.T) {
	reducer := Reducer[int, []int]{
		Initial: func() []int { return nil },
		Add:     func(values []int, value int) []int { return append(values, value) },
		Clone:   func(values []int) []int { return append([]int(nil), values...) },
	}
	cfg := Config{Size: 10, Slide: 10, AllowedLateness: 5, MaxWindowsPerKey: 1, LatePolicy: LateCorrection}
	original, err := New(cfg, reducer)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := original.Process(Event[int]{Key: "k", EventTime: 1, Value: 1}, 1); err != nil {
		t.Fatal(err)
	}
	snapshot := original.Snapshot()
	snapshot.Windows[0].Value[0] = 9
	if got := original.Snapshot().Windows[0].Value[0]; got != 1 {
		t.Fatalf("mutating snapshot changed engine state: %d", got)
	}

	restored, err := New(cfg, reducer)
	if err != nil {
		t.Fatal(err)
	}
	if err := restored.Restore(snapshot); err != nil {
		t.Fatal(err)
	}
	snapshot.Windows[0].Value[0] = 8
	if got := restored.Snapshot().Windows[0].Value[0]; got != 9 {
		t.Fatalf("restored state aliases snapshot: %d", got)
	}

	closed := original.AdvanceWatermark(10)
	closed[0].Value[0] = 7
	if got := original.Snapshot().Windows[0].Value[0]; got != 1 {
		t.Fatalf("mutating emitted result changed engine state: %d", got)
	}
}

func TestConfigAndTimestampRange(t *testing.T) {
	if _, err := New(Config{Size: 10, Slide: 5, MaxWindowsPerKey: 1}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }}); !errors.Is(err, ErrInvalidConfig) {
		t.Fatalf("overlapping memberships exceed state bound: %v", err)
	}
	e, err := New(Config{Size: 10, Slide: 10, MaxWindowsPerKey: 1}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.Process(Event[int]{Key: "k", EventTime: int64(^uint64(0) >> 1)}, 0); !errors.Is(err, ErrTimestampRange) {
		t.Fatalf("expected end overflow error, got %v", err)
	}
	minEngine, err := New(Config{Size: 10, Slide: 1, MaxWindowsPerKey: 10}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := minEngine.Process(Event[int]{Key: "k", EventTime: -1 << 63}, 0); !errors.Is(err, ErrTimestampRange) {
		t.Fatalf("event assigned to an unrepresentable negative window should fail, got %v", err)
	}
	if _, err := minEngine.Process(Event[int]{Key: "k", EventTime: (-1 << 63) + 9}, 0); err != nil {
		t.Fatalf("near-minimum timestamp with representable windows failed: %v", err)
	}
	maxInt64 := int64(^uint64(0) >> 1)
	longLateness, err := New(Config{Size: 10, Slide: 10, AllowedLateness: maxInt64, MaxWindowsPerKey: 1}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := longLateness.Process(Event[int]{Key: "k", EventTime: 1, Value: 1}, 0); err != nil {
		t.Fatal(err)
	}
	longLateness.AdvanceWatermark(maxInt64)
	if longLateness.Metrics().RetainedWindows != 1 {
		t.Fatalf("overflowing expiry deadline must remain retained: %+v", longLateness.Metrics())
	}
	gaps, err := New(Config{Size: 5, Slide: 10, MaxWindowsPerKey: 1}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := gaps.Process(Event[int]{Key: "gap", EventTime: 7}, 0); err != nil || len(gaps.states) != 0 {
		t.Fatalf("event in gap must not retain empty key state: err=%v states=%v", err, gaps.states)
	}
}
