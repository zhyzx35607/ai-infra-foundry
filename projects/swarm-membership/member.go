package swarm

import (
	"errors"
	"fmt"
	"sort"
	"sync"
	"time"
)

// State is the local view of a member's liveness.
type State string

const (
	Alive   State = "alive"
	Suspect State = "suspect"
	Dead    State = "dead"
	Left    State = "left"
)

// Member is an immutable snapshot of one participant.
type Member struct {
	ID          string    `json:"id"`
	Address     string    `json:"address"`
	Incarnation uint64    `json:"incarnation"`
	State       State     `json:"state"`
	Changed     time.Time `json:"changed,omitempty"`
}

type Config struct {
	ProbeInterval    time.Duration
	ProbeTimeout     time.Duration
	IndirectChecks   int
	SuspicionTimeout time.Duration
	GossipInterval   time.Duration
	GossipQueue      int
	MaxPacketBytes   int
}

func (c Config) normalized() (Config, error) {
	if c.ProbeInterval == 0 {
		c.ProbeInterval = time.Second
	}
	if c.ProbeTimeout == 0 {
		c.ProbeTimeout = 500 * time.Millisecond
	}
	if c.IndirectChecks == 0 {
		c.IndirectChecks = 3
	}
	if c.SuspicionTimeout == 0 {
		c.SuspicionTimeout = 5 * time.Second
	}
	if c.GossipInterval == 0 {
		c.GossipInterval = 100 * time.Millisecond
	}
	if c.GossipQueue == 0 {
		c.GossipQueue = 256
	}
	if c.MaxPacketBytes == 0 {
		c.MaxPacketBytes = 64 << 10
	}
	if c.ProbeInterval <= 0 || c.ProbeTimeout <= 0 || c.SuspicionTimeout <= 0 || c.GossipInterval <= 0 || c.IndirectChecks < 0 || c.GossipQueue < 1 || c.MaxPacketBytes < 128 {
		return c, errors.New("invalid membership configuration")
	}
	return c, nil
}

type Stats struct {
	DirectProbes    uint64 `json:"direct_probes"`
	IndirectProbes  uint64 `json:"indirect_probes"`
	Acks            uint64 `json:"acks"`
	Suspicions      uint64 `json:"suspicions"`
	Deaths          uint64 `json:"deaths"`
	DroppedGossip   uint64 `json:"dropped_gossip"`
	InvalidMessages uint64 `json:"invalid_messages"`
}

// Table maintains monotonic incarnation and liveness state under concurrent network updates.
type Table struct {
	mu      sync.RWMutex
	self    string
	config  Config
	members map[string]Member
	gossip  []Member
	stats   Stats
}

func NewTable(self, address string, config Config) (*Table, error) {
	if self == "" || address == "" {
		return nil, errors.New("member id and address are required")
	}
	c, err := config.normalized()
	if err != nil {
		return nil, err
	}
	t := &Table{self: self, config: c, members: make(map[string]Member)}
	t.members[self] = Member{ID: self, Address: address, Incarnation: 1, State: Alive, Changed: time.Now()}
	return t, nil
}

func (t *Table) Snapshot() []Member {
	t.mu.RLock()
	defer t.mu.RUnlock()
	out := make([]Member, 0, len(t.members))
	for _, m := range t.members {
		out = append(out, m)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].ID < out[j].ID })
	return out
}
func (t *Table) Stats() Stats { t.mu.RLock(); defer t.mu.RUnlock(); return t.stats }
func (t *Table) Self() Member { t.mu.RLock(); defer t.mu.RUnlock(); return t.members[t.self] }

// Apply accepts only strictly newer incarnations; for equal incarnation, liveness can only worsen
// (alive < suspect < dead/left). A self-suspicion is refuted by incrementing our incarnation.
func (t *Table) Apply(m Member) bool {
	if m.ID == "" || m.Address == "" || m.Incarnation == 0 || (m.State != Alive && m.State != Suspect && m.State != Dead && m.State != Left) {
		t.mu.Lock()
		t.stats.InvalidMessages++
		t.mu.Unlock()
		return false
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if m.ID == t.self {
		cur := t.members[t.self]
		if m.State == Suspect && m.Incarnation >= cur.Incarnation {
			cur.Incarnation = m.Incarnation + 1
			cur.State = Alive
			cur.Changed = time.Now()
			t.members[t.self] = cur
			t.enqueueLocked(cur)
			return true
		}
		return false
	}
	cur, ok := t.members[m.ID]
	if ok && (m.Incarnation < cur.Incarnation || (m.Incarnation == cur.Incarnation && stateRank(m.State) <= stateRank(cur.State))) {
		return false
	}
	m.Changed = time.Now()
	t.members[m.ID] = m
	t.enqueueLocked(m)
	if m.State == Suspect {
		t.stats.Suspicions++
	}
	if m.State == Dead || m.State == Left {
		t.stats.Deaths++
	}
	return true
}
func stateRank(s State) int {
	switch s {
	case Alive:
		return 0
	case Suspect:
		return 1
	case Dead, Left:
		return 2
	}
	return -1
}
func (t *Table) enqueueLocked(m Member) {
	for i, x := range t.gossip {
		if x.ID == m.ID {
			if m.Incarnation > x.Incarnation || (m.Incarnation == x.Incarnation && stateRank(m.State) > stateRank(x.State)) {
				t.gossip[i] = m
			}
			return
		}
	}
	if len(t.gossip) >= t.config.GossipQueue {
		// Preserve bounded memory while allowing fresh state (especially a
		// tombstone) to displace the oldest queued update.
		t.stats.DroppedGossip++
		copy(t.gossip, t.gossip[1:])
		t.gossip = t.gossip[:len(t.gossip)-1]
	}
	t.gossip = append(t.gossip, m)
}

// DrainGossip returns at most limit unique updates; the internal queue is bounded and coalesces updates by id.
func (t *Table) DrainGossip(limit int) []Member {
	if limit < 1 {
		return nil
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if limit > len(t.gossip) {
		limit = len(t.gossip)
	}
	out := append([]Member(nil), t.gossip[:limit]...)
	t.gossip = append([]Member(nil), t.gossip[limit:]...)
	return out
}
func (t *Table) QueueLen() int { t.mu.RLock(); defer t.mu.RUnlock(); return len(t.gossip) }

func (t *Table) MarkSuspect(id string) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	m, ok := t.members[id]
	if !ok {
		return fmt.Errorf("unknown member %q", id)
	}
	if id == t.self {
		return errors.New("cannot suspect self")
	}
	if m.State != Alive {
		return nil
	}
	m.State = Suspect
	m.Changed = time.Now()
	t.members[id] = m
	t.enqueueLocked(m)
	t.stats.Suspicions++
	return nil
}
func (t *Table) MarkDead(id string) error {
	t.mu.Lock()
	defer t.mu.Unlock()
	m, ok := t.members[id]
	if !ok {
		return fmt.Errorf("unknown member %q", id)
	}
	if id == t.self {
		return errors.New("cannot kill self")
	}
	if m.State == Dead || m.State == Left {
		return nil
	}
	m.State = Dead
	m.Changed = time.Now()
	t.members[id] = m
	t.enqueueLocked(m)
	t.stats.Deaths++
	return nil
}
func (t *Table) Leave() {
	t.mu.Lock()
	defer t.mu.Unlock()
	m := t.members[t.self]
	m.Incarnation++
	m.State = Left
	m.Changed = time.Now()
	t.members[t.self] = m
	t.enqueueLocked(m)
}
