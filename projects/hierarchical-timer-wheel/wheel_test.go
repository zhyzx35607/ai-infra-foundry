package timerwheel

import (
	"reflect"
	"testing"
	"time"
)

func TestOrderingCancellationRescheduleAndBoundedCatchUp(t *testing.T) {
	w, err := New(Config{Tick: time.Millisecond, Slots: []uint64{4, 4, 4}, MaxCatchUp: 3})
	if err != nil {
		t.Fatal(err)
	}
	a, _ := w.Schedule(2 * time.Millisecond)
	cancelled, _ := w.Schedule(2 * time.Millisecond)
	c, _ := w.Schedule(2 * time.Millisecond)
	if !w.Cancel(cancelled) {
		t.Fatal("cancel failed")
	}
	if err := w.Reschedule(c, 4*time.Millisecond); err != nil {
		t.Fatal(err)
	}
	events, err := w.Advance(10 * time.Millisecond)
	if err != nil {
		t.Fatal(err)
	}
	if len(events) != 1 || events[0].ID != a || w.Now() != 3*time.Millisecond {
		t.Fatalf("bounded advance: %v now=%v", events, w.Now())
	}
	got := []TimerID{events[0].ID}
	for i := 0; i < 10; i++ {
		events, err = w.Advance(10 * time.Millisecond)
		if err != nil {
			t.Fatal(err)
		}
		for _, e := range events {
			got = append(got, e.ID)
		}
	}
	if !reflect.DeepEqual(got, []TimerID{a, c}) {
		t.Fatalf("expiry order %v", got)
	}
	s := w.Stats()
	if s.Cancelled != 1 || s.Rescheduled != 1 || s.Expired != 2 || s.Ticks != 33 {
		t.Fatalf("stats %+v", s)
	}
}

func TestLargeJumpAndStableDeadlineOrder(t *testing.T) {
	w, _ := New(Config{Tick: time.Millisecond, Slots: []uint64{8, 8, 8}})
	ids := make([]TimerID, 4)
	ids[0], _ = w.Schedule(17 * time.Millisecond)
	ids[1], _ = w.Schedule(9 * time.Millisecond)
	ids[2], _ = w.Schedule(9 * time.Millisecond)
	ids[3], _ = w.Schedule(25 * time.Millisecond)
	events, err := w.Advance(30 * time.Millisecond)
	if err != nil {
		t.Fatal(err)
	}
	want := []TimerID{ids[1], ids[2], ids[0], ids[3]}
	got := make([]TimerID, len(events))
	for i, e := range events {
		got[i] = e.ID
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v want %v", got, want)
	}
	if events[0].Lateness != 21*time.Millisecond {
		t.Fatalf("lateness %v", events[0].Lateness)
	}
}
