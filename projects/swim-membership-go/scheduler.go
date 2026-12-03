package swim

import (
	"errors"
	"math"
	"math/rand"
	"sort"
	"sync"
	"time"
)

// SchedulerConfig controls the timing and helper fanout for liveness probes.
type SchedulerConfig struct {
	Interval        time.Duration
	ProbeTimeout    time.Duration
	IndirectTimeout time.Duration
	IndirectFanout  int
}

// Probe is a direct liveness check selected by the scheduler.
type Probe struct {
	ID        uint64
	Target    string
	StartedAt time.Duration
	Deadline  time.Duration
}

// IndirectProbe asks a bounded set of helpers to probe the direct target.
type IndirectProbe struct {
	ProbeID  uint64
	Target   string
	Helpers  []string
	Deadline time.Duration
}

// Scheduler selects eligible peers and assigns deadlines. Callers execute the
// resulting probes over their chosen transport and report completion.
type Scheduler struct {
	mu       sync.Mutex
	self     string
	config   SchedulerConfig
	rng      *rand.Rand
	nextID   uint64
	nextAt   time.Duration
	started  bool
	inFlight map[uint64]Probe
	probing  map[string]struct{}
}

// NewScheduler creates a probe scheduler using the supplied seeded random
// source. Supplying the random source makes probe choice reproducible.
func NewScheduler(self string, config SchedulerConfig, rng *rand.Rand) (*Scheduler, error) {
	if self == "" {
		return nil, errors.New("self node ID is required")
	}
	if config.Interval <= 0 || config.ProbeTimeout <= 0 || config.IndirectTimeout <= 0 {
		return nil, errors.New("probe interval and timeouts must be positive")
	}
	if config.IndirectFanout < 0 {
		return nil, errors.New("indirect fanout cannot be negative")
	}
	if rng == nil {
		return nil, errors.New("deterministic random source is required")
	}
	return &Scheduler{
		self:     self,
		config:   config,
		rng:      rng,
		inFlight: make(map[uint64]Probe),
		probing:  make(map[string]struct{}),
	}, nil
}

// Next returns a direct probe when the configured interval has elapsed and an
// eligible remote member is available. Members are sorted before selection so
// a fixed seed yields the same target even if the caller's input order differs.
func (s *Scheduler) Next(now time.Duration, members []Member) (Probe, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.started && now < s.nextAt {
		return Probe{}, false
	}
	candidates := eligibleMembers(members, s.self)
	if len(candidates) == 0 {
		return Probe{}, false
	}
	available := candidates[:0]
	for _, member := range candidates {
		if _, busy := s.probing[member.NodeID]; !busy {
			available = append(available, member)
		}
	}
	if len(available) == 0 {
		return Probe{}, false
	}
	selected := available[s.rng.Intn(len(available))]
	s.nextID++
	if s.nextID == 0 {
		s.nextID++
	}
	probe := Probe{
		ID:        s.nextID,
		Target:    selected.NodeID,
		StartedAt: now,
		Deadline:  addDuration(now, s.config.ProbeTimeout),
	}
	s.inFlight[probe.ID] = probe
	s.probing[probe.Target] = struct{}{}
	s.nextAt = addDuration(now, s.config.Interval)
	s.started = true
	return probe, true
}

// Indirect selects up to the configured number of live or suspected helpers
// for a direct probe that has timed out.
func (s *Scheduler) Indirect(probe Probe, now time.Duration, members []Member) IndirectProbe {
	s.mu.Lock()
	defer s.mu.Unlock()

	result := IndirectProbe{ProbeID: probe.ID, Target: probe.Target}
	active, ok := s.inFlight[probe.ID]
	if !ok || active.Target != probe.Target {
		return result
	}
	result.Deadline = addDuration(now, s.config.IndirectTimeout)
	if s.config.IndirectFanout == 0 {
		return result
	}

	helpers := make([]string, 0, len(members))
	for _, member := range eligibleMembers(members, s.self) {
		if member.NodeID != probe.Target {
			helpers = append(helpers, member.NodeID)
		}
	}
	for i := len(helpers) - 1; i > 0; i-- {
		j := s.rng.Intn(i + 1)
		helpers[i], helpers[j] = helpers[j], helpers[i]
	}
	if len(helpers) > s.config.IndirectFanout {
		helpers = helpers[:s.config.IndirectFanout]
	}
	result.Helpers = helpers
	return result
}

// Complete releases the target and probe ID after success or final timeout.
func (s *Scheduler) Complete(probeID uint64) {
	s.mu.Lock()
	defer s.mu.Unlock()

	probe, ok := s.inFlight[probeID]
	if !ok {
		return
	}
	delete(s.inFlight, probeID)
	delete(s.probing, probe.Target)
}

func eligibleMembers(members []Member, self string) []Member {
	byID := make(map[string]Member, len(members))
	for _, member := range members {
		if member.NodeID == "" || member.NodeID == self || stateRank(member.State) == 0 || member.State == Dead {
			continue
		}
		if previous, ok := byID[member.NodeID]; !ok || compareUpdates(
			Update{NodeID: member.NodeID, Incarnation: member.Incarnation, State: member.State},
			Update{NodeID: previous.NodeID, Incarnation: previous.Incarnation, State: previous.State},
		) > 0 {
			byID[member.NodeID] = member
		}
	}
	result := make([]Member, 0, len(byID))
	for _, member := range byID {
		result = append(result, member)
	}
	sort.Slice(result, func(i, j int) bool {
		return result[i].NodeID < result[j].NodeID
	})
	return result
}

func addDuration(now, interval time.Duration) time.Duration {
	if now > time.Duration(math.MaxInt64)-interval {
		return time.Duration(math.MaxInt64)
	}
	return now + interval
}
