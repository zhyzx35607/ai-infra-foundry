// Package timerwheel provides a deterministic hierarchical timer wheel driven
// exclusively by explicit virtual-clock advancement.
package timerwheel

import (
	"errors"
	"fmt"
	"math"
	"sort"
	"time"
)

var (
	ErrInvalidConfig = errors.New("invalid timer wheel configuration")
	ErrInvalidDelay  = errors.New("delay must be non-negative")
	ErrIDExhausted   = errors.New("timer identifier space exhausted")
)

type Config struct {
	Tick       time.Duration
	Slots      []uint64 // slots per level; each level covers the product of prior levels
	MaxCatchUp uint64   // maximum ticks processed by one Advance call; zero means unlimited
}

type TimerID uint64

type Event struct {
	ID       TimerID       `json:"id"`
	Deadline time.Duration `json:"deadline_ns"`
	FiredAt  time.Duration `json:"fired_at_ns"`
	Lateness time.Duration `json:"lateness_ns"`
}

type Stats struct {
	CascadeMoves       uint64 `json:"cascade_moves"`
	Ticks              uint64 `json:"ticks"`
	Expired            uint64 `json:"expired"`
	Cancelled          uint64 `json:"cancelled"`
	Rescheduled        uint64 `json:"rescheduled"`
	Overdue            uint64 `json:"overdue"`
	MaxBucketOccupancy int    `json:"max_bucket_occupancy"`
}

type timer struct {
	id          TimerID
	deadline    time.Duration
	dueTick     uint64
	sequence    uint64
	level, slot int
}
type bucket struct{ items []*timer }
type Wheel struct {
	cfg              Config
	now              time.Duration
	tick             uint64
	nextID, sequence uint64
	levels           [][]bucket
	timers           map[TimerID]*timer
	stats            Stats
}

func New(cfg Config) (*Wheel, error) {
	if cfg.Tick <= 0 || len(cfg.Slots) == 0 {
		return nil, ErrInvalidConfig
	}
	for _, n := range cfg.Slots {
		if n < 2 || n > uint64(math.MaxInt) {
			return nil, ErrInvalidConfig
		}
	}
	w := &Wheel{cfg: cfg, timers: make(map[TimerID]*timer)}
	w.levels = make([][]bucket, len(cfg.Slots))
	for i, n := range cfg.Slots {
		w.levels[i] = make([]bucket, int(n))
	}
	return w, nil
}

func (w *Wheel) Now() time.Duration { return w.now }
func (w *Wheel) Len() int           { return len(w.timers) }
func (w *Wheel) Stats() Stats       { return w.stats }
func (w *Wheel) maxOccupancy() int {
	m := 0
	for i := range w.levels {
		for j := range w.levels[i] {
			if n := len(w.levels[i][j].items); n > m {
				m = n
			}
		}
	}
	return m
}

func (w *Wheel) Schedule(delay time.Duration) (TimerID, error) {
	if delay < 0 {
		return 0, ErrInvalidDelay
	}
	if w.nextID == math.MaxUint64 {
		return 0, ErrIDExhausted
	}
	deadline := w.now + delay
	if (delay > 0 && deadline < w.now) || (delay < 0 && deadline > w.now) {
		return 0, ErrInvalidDelay
	}
	w.nextID++
	id := TimerID(w.nextID)
	w.sequence++
	t := &timer{id: id, deadline: deadline, sequence: w.sequence}
	w.place(t)
	w.timers[id] = t
	return id, nil
}
func (w *Wheel) Cancel(id TimerID) bool {
	t, ok := w.timers[id]
	if !ok {
		return false
	}
	w.remove(t)
	delete(w.timers, id)
	w.stats.Cancelled++
	return true
}
func (w *Wheel) Reschedule(id TimerID, delay time.Duration) error {
	if delay < 0 {
		return ErrInvalidDelay
	}
	t, ok := w.timers[id]
	if !ok {
		return fmt.Errorf("unknown timer %d", id)
	}
	deadline := w.now + delay
	if delay > 0 && deadline < w.now {
		return ErrInvalidDelay
	}
	w.remove(t)
	w.sequence++
	t.deadline = deadline
	t.sequence = w.sequence
	w.place(t)
	w.stats.Rescheduled++
	return nil
}

func (w *Wheel) place(t *timer) {
	d := t.deadline
	target := uint64(0)
	if d > w.now {
		target = uint64((d + w.cfg.Tick - 1) / w.cfg.Tick)
	}
	t.dueTick = target
	delta := uint64(0)
	if target > w.tick {
		delta = target - w.tick
	}
	level := len(w.levels) - 1
	span := uint64(1)
	for i := 0; i < len(w.levels); i++ {
		span *= uint64(len(w.levels[i]))
		if delta < span {
			level = i
			break
		}
	}
	div := uint64(1)
	for i := 0; i < level; i++ {
		div *= uint64(len(w.levels[i]))
	}
	slot := int((target / div) % uint64(len(w.levels[level])))
	t.level, t.slot = level, slot
	w.levels[level][slot].items = append(w.levels[level][slot].items, t)
	if n := len(w.levels[level][slot].items); n > w.stats.MaxBucketOccupancy {
		w.stats.MaxBucketOccupancy = n
	}
}
func (w *Wheel) remove(t *timer) {
	b := &w.levels[t.level][t.slot]
	for i, x := range b.items {
		if x == t {
			b.items = append(b.items[:i], b.items[i+1:]...)
			return
		}
	}
}

// Advance moves the virtual clock by delta. Catch-up is bounded in ticks when
// configured; unprocessed elapsed time remains pending for subsequent calls.
// Events are ordered by deadline, then insertion/reschedule sequence, then ID.
func (w *Wheel) Advance(delta time.Duration) ([]Event, error) {
	if delta < 0 || (delta > 0 && w.now+delta < w.now) {
		return nil, ErrInvalidDelay
	}
	targetTime := w.now + delta
	targetTick := uint64(targetTime / w.cfg.Tick)
	steps := targetTick - w.tick
	if w.cfg.MaxCatchUp > 0 && steps > w.cfg.MaxCatchUp {
		steps = w.cfg.MaxCatchUp
	}
	for i := uint64(0); i < steps; i++ {
		w.tick++
		w.stats.Ticks++
		w.now = time.Duration(w.tick) * w.cfg.Tick
		w.advanceSlot()
	}
	if steps == 0 && targetTime < w.now {
		w.now = targetTime
	}
	if w.tick == targetTick {
		w.now = targetTime
	}
	ready := make([]*timer, 0)
	for id, t := range w.timers {
		if t.deadline <= w.now {
			ready = append(ready, t)
			delete(w.timers, id)
			w.remove(t)
		}
	}
	sort.Slice(ready, func(i, j int) bool {
		a, b := ready[i], ready[j]
		if a.deadline != b.deadline {
			return a.deadline < b.deadline
		}
		if a.sequence != b.sequence {
			return a.sequence < b.sequence
		}
		return a.id < b.id
	})
	events := make([]Event, len(ready))
	for i, t := range ready {
		late := w.now - t.deadline
		events[i] = Event{ID: t.id, Deadline: t.deadline, FiredAt: w.now, Lateness: late}
		w.stats.Expired++
		if late > 0 {
			w.stats.Overdue++
		}
	}
	return events, nil
}
func (w *Wheel) advanceSlot() {
	// A level k bucket rolls over every product(slots[0:k]) ticks.
	for level := len(w.levels) - 1; level > 0; level-- {
		div := uint64(1)
		for i := 0; i < level; i++ {
			div *= uint64(len(w.levels[i]))
		}
		if w.tick%div != 0 {
			continue
		}
		slot := int((w.tick / div) % uint64(len(w.levels[level])))
		items := w.levels[level][slot].items
		w.levels[level][slot].items = nil
		for _, t := range items {
			w.stats.CascadeMoves++
			w.place(t)
		}
	}
	slot := int(w.tick % uint64(len(w.levels[0])))
	items := w.levels[0][slot].items
	w.levels[0][slot].items = nil
	for _, t := range items {
		if t.dueTick > w.tick {
			w.place(t)
		}
	}
}
