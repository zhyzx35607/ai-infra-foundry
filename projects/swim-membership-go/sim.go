package swim

import (
	"container/heap"
	"errors"
	"fmt"
	"math/rand"
	"sort"
	"strings"
	"time"
)

// Config controls a deterministic, in-memory SWIM run. FailNode is either a
// canonical node ID such as "node-7" or its numeric suffix such as "7".
type Config struct {
	Nodes            int
	Seed             int64
	Duration         time.Duration
	ProbeInterval    time.Duration
	ProbeTimeout     time.Duration
	IndirectTimeout  time.Duration
	SuspicionTimeout time.Duration
	IndirectFanout   int
	GossipFanout     int
	GossipCapacity   int
	FailNode         string
	FailAt           time.Duration
}

// Transition records one observer's view of a membership state change.
type Transition struct {
	At       time.Duration `json:"at"`
	Observer string        `json:"observer"`
	Subject  string        `json:"subject"`
	From     State         `json:"from"`
	To       State         `json:"to"`
	Reason   string        `json:"reason"`
}

// Result contains stable aggregate metrics and a deterministic transition
// trace for one simulation run.
type Result struct {
	Seed             int64         `json:"seed"`
	Messages         int           `json:"messages"`
	DetectionLatency time.Duration `json:"detection_latency"`
	FalseSuspicions  int           `json:"false_suspicions"`
	Converged        bool          `json:"converged"`
	ConvergedAt      time.Duration `json:"converged_at"`
	Trace            []Transition  `json:"trace"`
}

type eventKind uint8

const (
	eventProbeTick eventKind = iota
	eventDirectAck
	eventDirectTimeout
	eventHelperRequest
	eventIndirectAck
	eventIndirectTimeout
	eventGossipTick
	eventGossipPacket
	eventSuspicionExpire
	eventFailure
)

type simulationEvent struct {
	at       time.Duration
	sequence uint64
	kind     eventKind
	from     string
	to       string
	target   string
	probeID  uint64
	updates  []Update
}

type eventQueue []simulationEvent

func (q eventQueue) Len() int { return len(q) }
func (q eventQueue) Less(i, j int) bool {
	if q[i].at == q[j].at {
		return q[i].sequence < q[j].sequence
	}
	return q[i].at < q[j].at
}
func (q eventQueue) Swap(i, j int)  { q[i], q[j] = q[j], q[i] }
func (q *eventQueue) Push(item any) { *q = append(*q, item.(simulationEvent)) }
func (q *eventQueue) Pop() any {
	old := *q
	last := len(old) - 1
	item := old[last]
	*q = old[:last]
	return item
}

type probeKey struct {
	initiator string
	id        uint64
}

type probeAttempt struct {
	probe Probe
	done  bool
}

type simNode struct {
	id         string
	membership *Membership
	scheduler  *Scheduler
	gossip     *GossipQueue
	rng        *rand.Rand
}

type simulation struct {
	config   Config
	ids      []string
	nodes    map[string]*simNode
	events   eventQueue
	sequence uint64
	attempts map[probeKey]*probeAttempt
	result   Result
}

const defaultWireDelay = time.Millisecond

// Run exercises the same membership, probing, and gossip state machines used
// by real transports over a seeded virtual-time event queue.
func Run(config Config) (Result, error) {
	c, err := normalizeConfig(config)
	if err != nil {
		return Result{}, err
	}

	s := &simulation{
		config:   c,
		ids:      make([]string, c.Nodes),
		nodes:    make(map[string]*simNode, c.Nodes),
		attempts: make(map[probeKey]*probeAttempt),
		result: Result{
			Seed:             c.Seed,
			DetectionLatency: -1,
			ConvergedAt:      -1,
			Trace:            make([]Transition, 0),
		},
	}
	heap.Init(&s.events)

	for i := range s.ids {
		s.ids[i] = fmt.Sprintf("node-%d", i)
	}
	if c.FailNode != "" {
		if !containsNode(s.ids, c.FailNode) {
			return Result{}, fmt.Errorf("failed node %q is outside node range 0..%d", c.FailNode, c.Nodes-1)
		}
		if c.FailAt < 0 || c.FailAt > c.Duration {
			return Result{}, errors.New("failure time must be between zero and the simulation duration")
		}
	}

	for i, id := range s.ids {
		membership, err := NewMembership(id, c.SuspicionTimeout)
		if err != nil {
			return Result{}, err
		}
		gossip, err := NewGossipQueue(c.GossipCapacity)
		if err != nil {
			return Result{}, err
		}
		scheduler, err := NewScheduler(id, SchedulerConfig{
			Interval:        c.ProbeInterval,
			ProbeTimeout:    c.ProbeTimeout,
			IndirectTimeout: c.IndirectTimeout,
			IndirectFanout:  c.IndirectFanout,
		}, rand.New(rand.NewSource(c.Seed+int64(i+1)*7919)))
		if err != nil {
			return Result{}, err
		}
		s.nodes[id] = &simNode{
			id:         id,
			membership: membership,
			scheduler:  scheduler,
			gossip:     gossip,
			rng:        rand.New(rand.NewSource(c.Seed + int64(i+1)*104729)),
		}
	}

	// Every observer begins with the same seed membership view. Later updates
	// still flow through Apply and the gossip queue, including reordered rumors.
	for _, observerID := range s.ids {
		observer := s.nodes[observerID]
		for _, subjectID := range s.ids {
			if subjectID == observerID {
				continue
			}
			observer.membership.Apply(Update{NodeID: subjectID, State: Alive}, 0)
		}
	}

	gossipInterval := c.ProbeInterval / 2
	if gossipInterval > 250*time.Millisecond {
		gossipInterval = 250 * time.Millisecond
	}
	if gossipInterval < 10*time.Millisecond {
		gossipInterval = 10 * time.Millisecond
	}
	for _, id := range s.ids {
		s.schedule(0, eventProbeTick, id, "", "", 0, nil)
		s.schedule(0, eventGossipTick, id, "", "", 0, nil)
	}
	if c.FailNode != "" {
		s.schedule(c.FailAt, eventFailure, c.FailNode, "", "", 0, nil)
	}
	s.checkConvergence(0)

	for s.events.Len() > 0 {
		event := heap.Pop(&s.events).(simulationEvent)
		if event.at > c.Duration {
			break
		}
		s.process(event, gossipInterval)
		s.checkConvergence(event.at)
	}
	s.result.Converged = s.convergedAt(s.config.Duration)
	if s.result.Converged && s.result.ConvergedAt < 0 {
		s.result.ConvergedAt = s.config.Duration
	} else if !s.result.Converged {
		s.result.ConvergedAt = -1
	}
	s.sortTrace()
	return s.result, nil
}

func normalizeConfig(c Config) (Config, error) {
	if c.Nodes == 0 {
		c.Nodes = 5
	}
	if c.Nodes < 2 {
		return Config{}, errors.New("nodes must be at least 2")
	}
	if c.Duration == 0 {
		c.Duration = 30 * time.Second
	}
	if c.Duration < 0 {
		return Config{}, errors.New("duration cannot be negative")
	}
	if c.ProbeInterval == 0 {
		c.ProbeInterval = time.Second
	}
	if c.ProbeTimeout == 0 {
		c.ProbeTimeout = 500 * time.Millisecond
	}
	if c.IndirectTimeout == 0 {
		c.IndirectTimeout = 250 * time.Millisecond
	}
	if c.SuspicionTimeout == 0 {
		c.SuspicionTimeout = 5 * time.Second
	}
	if c.ProbeInterval < 0 || c.ProbeTimeout < 0 || c.IndirectTimeout < 0 || c.SuspicionTimeout < 0 {
		return Config{}, errors.New("probe and suspicion durations cannot be negative")
	}
	if c.IndirectFanout == 0 {
		c.IndirectFanout = 3
	}
	if c.GossipFanout == 0 {
		c.GossipFanout = 3
	}
	if c.GossipCapacity == 0 {
		c.GossipCapacity = 128
	}
	if c.IndirectFanout < 0 || c.GossipFanout < 0 || c.GossipCapacity < 0 {
		return Config{}, errors.New("fanout and gossip capacity cannot be negative")
	}
	if c.ProbeInterval == 0 || c.ProbeTimeout == 0 || c.IndirectTimeout == 0 || c.SuspicionTimeout == 0 {
		return Config{}, errors.New("probe and suspicion durations must be positive")
	}
	if c.GossipCapacity == 0 {
		return Config{}, errors.New("gossip capacity must be positive")
	}
	if c.FailNode != "" {
		c.FailNode = normalizeNodeID(c.FailNode)
	}
	return c, nil
}

func (s *simulation) schedule(at time.Duration, kind eventKind, from, to, target string, probeID uint64, updates []Update) {
	if at < 0 || at > s.config.Duration {
		return
	}
	s.sequence++
	copyUpdates := append([]Update(nil), updates...)
	heap.Push(&s.events, simulationEvent{
		at:       at,
		sequence: s.sequence,
		kind:     kind,
		from:     from,
		to:       to,
		target:   target,
		probeID:  probeID,
		updates:  copyUpdates,
	})
}

func (s *simulation) process(e simulationEvent, gossipInterval time.Duration) {
	switch e.kind {
	case eventProbeTick:
		s.probeTick(e)
		s.schedule(e.at+s.config.ProbeInterval, eventProbeTick, e.from, "", "", 0, nil)
	case eventDirectAck:
		s.completeAck(e, "direct acknowledgment")
	case eventDirectTimeout:
		s.directTimeout(e)
	case eventHelperRequest:
		s.helperRequest(e)
	case eventIndirectAck:
		s.completeAck(e, "indirect acknowledgment")
	case eventIndirectTimeout:
		s.finishProbe(e, true)
	case eventGossipTick:
		s.gossipTick(e)
		s.schedule(e.at+gossipInterval, eventGossipTick, e.from, "", "", 0, nil)
	case eventGossipPacket:
		s.gossipPacket(e)
	case eventSuspicionExpire:
		s.expireSuspicions(e.from, e.at)
	case eventFailure:
		// The node is considered failed at this instant. The event also causes a
		// convergence check after process returns.
	}
}

func (s *simulation) probeTick(e simulationEvent) {
	if !s.isAlive(e.from, e.at) {
		return
	}
	node := s.nodes[e.from]
	probe, ok := node.scheduler.Next(e.at, node.membership.Snapshot())
	if !ok {
		return
	}
	key := probeKey{initiator: e.from, id: probe.ID}
	s.attempts[key] = &probeAttempt{probe: probe}
	s.result.Messages++ // initiator -> target PING
	s.schedule(probe.Deadline, eventDirectTimeout, e.from, "", probe.Target, probe.ID, nil)
	if s.isAlive(probe.Target, e.at) {
		s.schedule(e.at+defaultWireDelay, eventDirectAck, e.from, "", probe.Target, probe.ID, nil)
	}
}

func (s *simulation) directTimeout(e simulationEvent) {
	key := probeKey{initiator: e.from, id: e.probeID}
	attempt := s.attempts[key]
	if attempt == nil || attempt.done || !s.isAlive(e.from, e.at) {
		return
	}
	initiator := s.nodes[e.from]
	indirect := initiator.scheduler.Indirect(attempt.probe, e.at, initiator.membership.Snapshot())
	s.schedule(indirect.Deadline, eventIndirectTimeout, e.from, "", attempt.probe.Target, attempt.probe.ID, nil)
	for _, helper := range indirect.Helpers {
		if helper == e.from || helper == attempt.probe.Target {
			continue
		}
		s.result.Messages++ // initiator -> helper PING-REQ
		s.schedule(e.at+defaultWireDelay, eventHelperRequest, e.from, helper, attempt.probe.Target, attempt.probe.ID, nil)
	}
}

func (s *simulation) helperRequest(e simulationEvent) {
	key := probeKey{initiator: e.from, id: e.probeID}
	if s.attempts[key] == nil || s.attempts[key].done || !s.isAlive(e.to, e.at) || !s.isAlive(e.from, e.at) {
		return
	}
	s.result.Messages++ // helper -> target PING
	if s.isAlive(e.target, e.at) {
		s.schedule(e.at+2*defaultWireDelay, eventIndirectAck, e.from, e.to, e.target, e.probeID, nil)
	}
}

func (s *simulation) completeAck(e simulationEvent, reason string) {
	key := probeKey{initiator: e.from, id: e.probeID}
	attempt := s.attempts[key]
	if attempt == nil || attempt.done || !s.isAlive(e.from, e.at) || !s.isAlive(e.target, e.at) {
		return
	}
	attempt.done = true
	s.nodes[e.from].scheduler.Complete(e.probeID)
	if e.kind == eventDirectAck {
		s.result.Messages++ // target -> initiator ACK
	} else {
		s.result.Messages += 2 // target -> helper ACK, helper -> initiator ACK
	}
	if member, ok := s.nodes[e.target].membership.Member(e.target); ok {
		s.applyUpdate(e.from, Update{NodeID: e.target, Incarnation: member.Incarnation, State: Alive}, e.at, reason)
	}
	delete(s.attempts, key)
}

func (s *simulation) finishProbe(e simulationEvent, suspect bool) {
	key := probeKey{initiator: e.from, id: e.probeID}
	attempt := s.attempts[key]
	if attempt == nil || attempt.done || !s.isAlive(e.from, e.at) {
		return
	}
	attempt.done = true
	s.nodes[e.from].scheduler.Complete(e.probeID)
	if suspect {
		update, changed := s.nodes[e.from].membership.MarkSuspect(attempt.probe.Target, e.at)
		if changed {
			s.recordCurrentTransition(e.from, update.NodeID, Suspect, e.at, "probe failure")
			s.nodes[e.from].gossip.Add(update)
			s.schedule(e.at+s.config.SuspicionTimeout, eventSuspicionExpire, e.from, "", "", 0, nil)
		}
	}
	delete(s.attempts, key)
}

func (s *simulation) gossipTick(e simulationEvent) {
	if !s.isAlive(e.from, e.at) {
		return
	}
	node := s.nodes[e.from]
	updates := node.gossip.Select(32, len(s.ids))
	if len(updates) == 0 {
		return
	}
	recipients := make([]string, 0, len(s.ids)-1)
	for _, id := range s.ids {
		if id != e.from && s.isAlive(id, e.at) {
			recipients = append(recipients, id)
		}
	}
	if len(recipients) == 0 {
		return
	}
	sort.Strings(recipients)
	node.rng.Shuffle(len(recipients), func(i, j int) { recipients[i], recipients[j] = recipients[j], recipients[i] })
	fanout := s.config.GossipFanout
	if fanout > len(recipients) {
		fanout = len(recipients)
	}
	for _, recipient := range recipients[:fanout] {
		s.result.Messages++ // one gossip packet carries a bounded update batch
		s.schedule(e.at+defaultWireDelay, eventGossipPacket, e.from, recipient, "", 0, updates)
	}
}

func (s *simulation) gossipPacket(e simulationEvent) {
	if !s.isAlive(e.to, e.at) {
		return
	}
	for _, update := range e.updates {
		s.applyUpdate(e.to, update, e.at, "gossip")
	}
}

func (s *simulation) applyUpdate(observer string, update Update, at time.Duration, reason string) {
	node := s.nodes[observer]
	before, hadBefore := node.membership.Member(update.NodeID)
	result := node.membership.Apply(update, at)
	after, ok := node.membership.Member(update.NodeID)
	if !ok {
		return
	}
	if hadBefore && before.State != after.State {
		s.recordTransition(observer, update.NodeID, before.State, after.State, at, reason)
	} else if !hadBefore && after.State != Unknown {
		s.recordTransition(observer, update.NodeID, Unknown, after.State, at, reason)
	}
	if result.Refutation != nil {
		refutation := *result.Refutation
		current, exists := node.membership.Member(refutation.NodeID)
		if exists && hadBefore && before.State != current.State {
			s.recordTransition(observer, refutation.NodeID, before.State, current.State, at, "self-refutation")
		}
		node.gossip.Add(refutation)
		return
	}
	if result.Changed {
		node.gossip.Add(update)
		if after.State == Suspect {
			s.schedule(at+s.config.SuspicionTimeout, eventSuspicionExpire, observer, "", "", 0, nil)
		}
	}
}

func (s *simulation) expireSuspicions(observer string, at time.Duration) {
	if !s.isAlive(observer, at) {
		return
	}
	node := s.nodes[observer]
	before := make(map[string]Member)
	for _, member := range node.membership.Snapshot() {
		before[member.NodeID] = member
	}
	updates := node.membership.Tick(at)
	for _, update := range updates {
		old := before[update.NodeID]
		current, ok := node.membership.Member(update.NodeID)
		if !ok || old.State == current.State {
			continue
		}
		s.recordTransition(observer, update.NodeID, old.State, current.State, at, "suspicion expired")
		node.gossip.Add(update)
	}
}

func (s *simulation) recordCurrentTransition(observer, subject string, next State, at time.Duration, reason string) {
	member, ok := s.nodes[observer].membership.Member(subject)
	if !ok {
		return
	}
	from := member.State
	// Membership mutations have already occurred, so the prior state is known
	// to have been Alive for MarkSuspect and is fixed by that operation's guard.
	if next == Suspect {
		from = Alive
	}
	s.recordTransition(observer, subject, from, next, at, reason)
}

func (s *simulation) recordTransition(observer, subject string, from, to State, at time.Duration, reason string) {
	s.result.Trace = append(s.result.Trace, Transition{
		At: at, Observer: observer, Subject: subject, From: from, To: to, Reason: reason,
	})
	if to == Suspect && !s.isFailed(subject, at) {
		s.result.FalseSuspicions++
	}
	if to == Dead {
		if s.isFailed(subject, at) && s.result.DetectionLatency < 0 {
			s.result.DetectionLatency = at - s.config.FailAt
		} else if !s.isFailed(subject, at) && from != Suspect {
			s.result.FalseSuspicions++
		}
	}
	if s.result.ConvergedAt < 0 && s.convergedAt(at) {
		s.result.ConvergedAt = at
	}
}

func (s *simulation) checkConvergence(at time.Duration) {
	if s.result.ConvergedAt >= 0 {
		return
	}
	if s.convergedAt(at) {
		s.result.ConvergedAt = at
	}
}

func (s *simulation) convergedAt(at time.Duration) bool {
	if s.config.FailNode != "" && at < s.config.FailAt {
		return false
	}
	for _, observerID := range s.ids {
		if !s.isAlive(observerID, at) {
			continue
		}
		observer := s.nodes[observerID]
		for _, subjectID := range s.ids {
			member, ok := observer.membership.Member(subjectID)
			if !ok {
				return false
			}
			want := Alive
			if s.isFailed(subjectID, at) {
				want = Dead
			}
			if member.State != want {
				return false
			}
		}
	}
	return true
}

func (s *simulation) isFailed(id string, at time.Duration) bool {
	return s.config.FailNode != "" && id == s.config.FailNode && at >= s.config.FailAt
}

func (s *simulation) isAlive(id string, at time.Duration) bool {
	_, exists := s.nodes[id]
	return exists && !s.isFailed(id, at)
}

func (s *simulation) sortTrace() {
	sort.SliceStable(s.result.Trace, func(i, j int) bool {
		a, b := s.result.Trace[i], s.result.Trace[j]
		if a.At != b.At {
			return a.At < b.At
		}
		if a.Observer != b.Observer {
			return a.Observer < b.Observer
		}
		if a.Subject != b.Subject {
			return a.Subject < b.Subject
		}
		return a.To < b.To
	})
}

func normalizeNodeID(id string) string {
	id = strings.TrimSpace(id)
	if strings.HasPrefix(id, "node-") {
		return id
	}
	return "node-" + id
}

func containsNode(ids []string, target string) bool {
	for _, id := range ids {
		if id == target {
			return true
		}
	}
	return false
}
