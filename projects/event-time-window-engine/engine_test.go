package windowengine

import "testing"

func sumEngine(t *testing.T, policy LatePolicy) *Engine[int, int] {
	t.Helper()
	e, err := New(Config{Size: 10, Slide: 5, AllowedLateness: 5, MaxWindowsPerKey: 20, LatePolicy: policy}, Reducer[int, int]{Initial: func() int { return 0 }, Add: func(a, b int) int { return a + b }})
	if err != nil {
		t.Fatal(err)
	}
	return e
}
func TestReorderedEquivalentEventSets(t *testing.T) {
	a, b := sumEngine(t, LateDrop), sumEngine(t, LateDrop)
	first := []Event[int]{{Key: "k", EventTime: 1, Value: 2}, {Key: "k", EventTime: 7, Value: 3}, {Key: "k", EventTime: 12, Value: 4}}
	second := []Event[int]{first[2], first[0], first[1]}
	for _, events := range [][]Event[int]{first, second} {
		var e *Engine[int, int]
		if events[0].EventTime == 1 {
			e = a
		} else {
			e = b
		}
		for _, v := range events {
			if _, err := e.Process(v, 1000); err != nil {
				t.Fatal(err)
			}
		}
	}
	if got, want := a.AdvanceWatermark(100), b.AdvanceWatermark(100); !equalResults(got, want) {
		t.Fatalf("replay mismatch: %#v != %#v", got, want)
	}
}
func TestWatermarkCorrectionAndEviction(t *testing.T) {
	e := sumEngine(t, LateCorrection)
	if _, err := e.Process(Event[int]{Key: "a", EventTime: 2, Value: 5}, 100); err != nil {
		t.Fatal(err)
	}
	closed := e.AdvanceWatermark(10)
	if len(closed) != 2 || closed[0].Value != 5 || closed[1].Value != 5 {
		t.Fatalf("closed=%v", closed)
	}
	correction, err := e.Process(Event[int]{Key: "a", EventTime: 3, Value: 7}, 200)
	if err != nil {
		t.Fatal(err)
	}
	if len(correction.Results) != 1 || !correction.Results[0].Corrected || correction.Results[0].Value != 12 {
		t.Fatalf("correction=%+v", correction)
	}
	e.AdvanceWatermark(15)
	if got := e.Snapshot(); len(got.Windows) != 0 || got.Metrics.RetainedWindows != 0 || got.Metrics.Corrections != 1 {
		t.Fatalf("snapshot=%+v", got)
	}
}
func TestSideOutputAndBoundedState(t *testing.T) {
	e := sumEngine(t, LateSideOutput)
	e.cfg.MaxWindowsPerKey = 2
	if _, err := e.Process(Event[int]{Key: "a", EventTime: 1}, 0); err != nil {
		t.Fatal(err)
	}
	if _, err := e.Process(Event[int]{Key: "a", EventTime: 50}, 0); err != ErrStateLimit {
		t.Fatalf("expected state limit, got %v", err)
	}
	e.AdvanceWatermark(15)
	out, err := e.Process(Event[int]{Key: "a", EventTime: 1, Value: 1}, 0)
	if err != nil || out.Late == nil {
		t.Fatalf("late side output=%+v err=%v", out, err)
	}
	if e.Metrics().RetainedWindows > 1 {
		t.Fatalf("unexpected state: %+v", e.Metrics())
	}
}
func equalResults(a, b []Result[int]) bool {
	if len(a) != len(b) {
		return false
	}
	for i := range a {
		if a[i].Key != b[i].Key || a[i].Window != b[i].Window || a[i].Value != b[i].Value {
			return false
		}
	}
	return true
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
	if !equalResults(left.Results, right.Results) || len(left.Results) != 1 || left.Results[0].Value != 10 {
		t.Fatalf("resumed replay differs: original=%+v restored=%+v", left, right)
	}
}
