// Package swim contains the transport-independent pieces of a SWIM-style
// membership protocol.
package swim

import "time"

// State is a member's locally observed liveness state.
type State uint8

const (
	Unknown State = iota
	Alive
	Suspect
	Dead
)

func (s State) String() string {
	switch s {
	case Alive:
		return "alive"
	case Suspect:
		return "suspect"
	case Dead:
		return "dead"
	default:
		return "unknown"
	}
}

// Update is a gossipable membership record. Incarnation numbers distinguish
// newer assertions about a node from delayed records already in transit.
type Update struct {
	NodeID      string
	Incarnation uint64
	State       State
}

// Member is one entry in a node's local membership view.
type Member struct {
	NodeID      string
	Incarnation uint64
	State       State
	UpdatedAt   time.Duration
}

func stateRank(state State) int {
	switch state {
	case Alive:
		return 1
	case Suspect:
		return 2
	case Dead:
		return 3
	default:
		return 0
	}
}

func validUpdate(update Update) bool {
	return update.NodeID != "" && stateRank(update.State) != 0
}

// compareUpdates returns -1, 0, or 1 according to SWIM's incarnation-first
// ordering, with suspect and dead records taking precedence at equal
// incarnations. This ordering makes replayed or reordered gossip harmless.
func compareUpdates(a, b Update) int {
	if a.Incarnation < b.Incarnation {
		return -1
	}
	if a.Incarnation > b.Incarnation {
		return 1
	}
	if stateRank(a.State) < stateRank(b.State) {
		return -1
	}
	if stateRank(a.State) > stateRank(b.State) {
		return 1
	}
	return 0
}
