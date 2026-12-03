package swim

import (
	"errors"
	"math"
	"sort"
	"sync"
	"time"
)

// ApplyResult reports a view change and, when this node was accused, the
// higher-incarnation alive record it should disseminate as a refutation.
type ApplyResult struct {
	Changed    bool
	Refutation *Update
}

type suspicionTimer struct {
	incarnation uint64
	deadline    time.Duration
}

// Membership is a node's local view of cluster membership. Its methods are
// safe to call from independent transport callbacks.
type Membership struct {
	mu               sync.RWMutex
	self             string
	suspicionTimeout time.Duration
	members          map[string]Member
	timers           map[string]suspicionTimer
}

// NewMembership creates a membership view containing its own alive record.
func NewMembership(self string, suspicionTimeout time.Duration) (*Membership, error) {
	if self == "" {
		return nil, errors.New("self node ID is required")
	}
	if suspicionTimeout <= 0 {
		return nil, errors.New("suspicion timeout must be positive")
	}
	return &Membership{
		self:             self,
		suspicionTimeout: suspicionTimeout,
		members: map[string]Member{
			self: {NodeID: self, State: Alive},
		},
		timers: make(map[string]suspicionTimer),
	}, nil
}

// Self returns the node ID represented by this local membership view.
func (m *Membership) Self() string {
	return m.self
}

// Snapshot returns a stable, node-ID-sorted copy of all known records.
func (m *Membership) Snapshot() []Member {
	m.mu.RLock()
	defer m.mu.RUnlock()

	result := make([]Member, 0, len(m.members))
	for _, member := range m.members {
		result = append(result, member)
	}
	sort.Slice(result, func(i, j int) bool {
		return result[i].NodeID < result[j].NodeID
	})
	return result
}

// Member returns a copy of the current local record for id.
func (m *Membership) Member(id string) (Member, bool) {
	m.mu.RLock()
	defer m.mu.RUnlock()
	member, ok := m.members[id]
	return member, ok
}

// Apply merges a received membership record. Older incarnations and equal-
// incarnation state regressions are rejected. If a non-alive record accuses
// this node, it increments its own incarnation and returns an alive
// refutation for gossip.
func (m *Membership) Apply(update Update, now time.Duration) ApplyResult {
	if !validUpdate(update) {
		return ApplyResult{}
	}

	m.mu.Lock()
	defer m.mu.Unlock()
	return m.applyLocked(update, now)
}

func (m *Membership) applyLocked(update Update, now time.Duration) ApplyResult {
	current, exists := m.members[update.NodeID]
	if update.NodeID == m.self && update.State != Alive {
		if !exists || update.Incarnation < current.Incarnation || current.Incarnation == math.MaxUint64 || update.Incarnation == math.MaxUint64 {
			return ApplyResult{}
		}
		incarnation := current.Incarnation
		if update.Incarnation > incarnation {
			incarnation = update.Incarnation
		}
		incarnation++
		alive := Update{NodeID: m.self, Incarnation: incarnation, State: Alive}
		m.members[m.self] = Member{
			NodeID:      m.self,
			Incarnation: incarnation,
			State:       Alive,
			UpdatedAt:   now,
		}
		delete(m.timers, m.self)
		return ApplyResult{Changed: true, Refutation: &alive}
	}

	if exists {
		comparison := compareUpdates(update, Update{
			NodeID:      current.NodeID,
			Incarnation: current.Incarnation,
			State:       current.State,
		})
		if comparison <= 0 {
			return ApplyResult{}
		}
	}

	m.members[update.NodeID] = Member{
		NodeID:      update.NodeID,
		Incarnation: update.Incarnation,
		State:       update.State,
		UpdatedAt:   now,
	}
	if update.State == Suspect {
		m.scheduleSuspicionLocked(update.NodeID, update.Incarnation, now)
	} else {
		delete(m.timers, update.NodeID)
	}
	return ApplyResult{Changed: true}
}

// MarkSuspect starts a suspicion period for a currently alive remote member.
// Duplicate suspicion calls do not extend the existing deadline.
func (m *Membership) MarkSuspect(id string, now time.Duration) (Update, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()

	current, ok := m.members[id]
	if !ok || id == m.self || current.State != Alive {
		return Update{}, false
	}
	current.State = Suspect
	current.UpdatedAt = now
	m.members[id] = current
	m.scheduleSuspicionLocked(id, current.Incarnation, now)
	return Update{NodeID: id, Incarnation: current.Incarnation, State: Suspect}, true
}

// Tick expires due suspicion timers and returns the resulting dead records.
func (m *Membership) Tick(now time.Duration) []Update {
	m.mu.Lock()
	defer m.mu.Unlock()

	ids := make([]string, 0, len(m.timers))
	for id := range m.timers {
		ids = append(ids, id)
	}
	sort.Strings(ids)

	updates := make([]Update, 0)
	for _, id := range ids {
		timer := m.timers[id]
		if timer.deadline > now {
			continue
		}
		member, ok := m.members[id]
		if !ok || member.State != Suspect || member.Incarnation != timer.incarnation {
			delete(m.timers, id)
			continue
		}
		member.State = Dead
		member.UpdatedAt = now
		m.members[id] = member
		delete(m.timers, id)
		updates = append(updates, Update{NodeID: id, Incarnation: member.Incarnation, State: Dead})
	}
	return updates
}

func (m *Membership) scheduleSuspicionLocked(id string, incarnation uint64, now time.Duration) {
	deadline := time.Duration(math.MaxInt64)
	if now <= time.Duration(math.MaxInt64)-m.suspicionTimeout {
		deadline = now + m.suspicionTimeout
	}
	m.timers[id] = suspicionTimer{
		incarnation: incarnation,
		deadline:    deadline,
	}
}
