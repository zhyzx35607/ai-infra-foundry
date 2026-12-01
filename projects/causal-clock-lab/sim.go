package hlc

import (
	"fmt"
	"sort"
)

type Action struct {
	At      uint64
	Node    string
	Kind    string
	To      string
	Message int
	Jump    int64
}
type Event struct {
	At      uint64
	Node    string
	Kind    string
	Value   Timestamp
	Message int
	Outcome string
}
type Simulator struct {
	clocks   map[string]*Clock
	walls    map[string]uint64
	actions  []Action
	events   []Event
	messages []Timestamp
	maxSkew  uint64
}

func NewSimulator(nodes []string, skew uint64) (*Simulator, error) {
	s := &Simulator{clocks: map[string]*Clock{}, walls: map[string]uint64{}, maxSkew: skew}
	for _, n := range nodes {
		if _, ok := s.clocks[n]; ok {
			return nil, fmt.Errorf("duplicate node %q", n)
		}
		c, e := New(n, func() uint64 { return s.walls[n] }, skew)
		if e != nil {
			return nil, e
		}
		s.clocks[n] = c
	}
	return s, nil
}
func (s *Simulator) Add(a Action)    { s.actions = append(s.actions, a) }
func (s *Simulator) Events() []Event { return append([]Event(nil), s.events...) }
func (s *Simulator) Run() ([]Event, error) {
	// Stable insertion order resolves equal-time actions deterministically.
	for i, a := range s.actions {
		if _, ok := s.clocks[a.Node]; !ok {
			return nil, fmt.Errorf("action %d has unknown node", i)
		}
	}
	for _, a := range s.actions {
		s.walls[a.Node] = a.At
		var v Timestamp
		var e error
		out := "ok"
		switch a.Kind {
		case "tick":
			v, e = s.clocks[a.Node].Tick()
			if e == nil {
				s.messages = append(s.messages, v)
			}
		case "send":
			if a.Message < 0 || a.Message >= len(s.messages) {
				return nil, fmt.Errorf("invalid message index %d", a.Message)
			}
			v = s.messages[a.Message]
		case "merge":
			if a.Message < 0 || a.Message >= len(s.messages) {
				return nil, fmt.Errorf("invalid message index %d", a.Message)
			}
			v, e = s.clocks[a.Node].Merge(s.messages[a.Message])
			if e != nil {
				out = e.Error()
				e = nil
			}
		case "jump":
			if a.Jump < 0 && uint64(-a.Jump) > s.walls[a.Node] {
				s.walls[a.Node] = 0
			} else if a.Jump < 0 {
				s.walls[a.Node] -= uint64(-a.Jump)
			} else {
				s.walls[a.Node] += uint64(a.Jump)
			}
			v = s.clocks[a.Node].Last()
		default:
			return nil, fmt.Errorf("unknown action kind %q", a.Kind)
		}
		if e != nil {
			return nil, e
		}
		s.events = append(s.events, Event{a.At, a.Node, a.Kind, v, a.Message, out})
	}
	return s.Events(), nil
}
func Ordered(events []Event) []Event {
	r := append([]Event(nil), events...)
	sort.SliceStable(r, func(i, j int) bool { return r[i].Value.Compare(r[j].Value) < 0 })
	return r
}
