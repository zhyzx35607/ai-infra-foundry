// Package swim simulates SWIM membership using seeded virtual-time events.
package swim

import (
	"container/heap"
	"errors"
	"fmt"
	"math/rand"
	"sort"
	"time"
)

type State string

const (
	Alive   State = "alive"
	Suspect State = "suspect"
	Dead    State = "dead"
)

type Config struct {
	Nodes                                                   int
	Seed                                                    int64
	Duration, ProbeInterval, ProbeTimeout, SuspicionTimeout time.Duration
	IndirectChecks                                          int
	Loss                                                    float64
	MaxDelay                                                time.Duration
	Failures                                                map[string]time.Duration
	Partitions                                              []Partition
}
type Partition struct {
	Start, End time.Duration
	A, B       []string
}
type Transition struct {
	At                time.Duration `json:"at"`
	Observer, Subject string
	From, To          State
	Reason            string
}
type Result struct {
	Seed             int64                    `json:"seed"`
	Messages         int                      `json:"messages"`
	Dropped          int                      `json:"dropped"`
	DetectionLatency map[string]time.Duration `json:"detection_latency"`
	FalsePositives   int                      `json:"false_positives"`
	Converged        bool                     `json:"converged"`
	ConvergedAt      time.Duration            `json:"converged_at"`
	Trace            []Transition             `json:"trace"`
}
type event struct {
	at       time.Duration
	seq      uint64
	kind     string
	from, to string
	gen      int
}
type queue []event

func (q queue) Len() int { return len(q) }
func (q queue) Less(i, j int) bool {
	if q[i].at == q[j].at {
		return q[i].seq < q[j].seq
	}
	return q[i].at < q[j].at
}
func (q queue) Swap(i, j int) { q[i], q[j] = q[j], q[i] }
func (q *queue) Push(x any)   { *q = append(*q, x.(event)) }
func (q *queue) Pop() any     { o := *q; n := len(o); x := o[n-1]; *q = o[:n-1]; return x }

type observation struct {
	state State
	gen   int
	since time.Duration
}

func Run(c Config) (Result, error) {
	if c.Nodes < 2 || c.Duration <= 0 {
		return Result{}, errors.New("nodes >= 2 and positive duration required")
	}
	if c.ProbeInterval <= 0 {
		c.ProbeInterval = time.Second
	}
	if c.ProbeTimeout <= 0 {
		c.ProbeTimeout = 500 * time.Millisecond
	}
	if c.SuspicionTimeout <= 0 {
		c.SuspicionTimeout = 5 * time.Second
	}
	if c.IndirectChecks < 0 {
		return Result{}, errors.New("indirect checks cannot be negative")
	}
	if c.Loss < 0 || c.Loss > 1 || c.MaxDelay < 0 {
		return Result{}, errors.New("invalid network parameters")
	}
	rng := rand.New(rand.NewSource(c.Seed))
	names := make([]string, c.Nodes)
	for i := range names {
		names[i] = fmt.Sprintf("node-%d", i)
	}
	views := make(map[string]map[string]observation)
	for _, n := range names {
		views[n] = map[string]observation{}
		for _, p := range names {
			views[n][p] = observation{state: Alive}
		}
	}
	res := Result{Seed: c.Seed, DetectionLatency: map[string]time.Duration{}, ConvergedAt: -1}
	q := queue{}
	heap.Init(&q)
	var seq uint64
	messages := 0
	schedule := func(at time.Duration, kind, from, to string, gen int) {
		seq++
		heap.Push(&q, event{at, seq, kind, from, to, gen})
	}
	connected := func(a, b string, t time.Duration) bool {
		for _, p := range c.Partitions {
			if t >= p.Start && t < p.End && contains(p.A, a) && contains(p.B, b) || t >= p.Start && t < p.End && contains(p.B, a) && contains(p.A, b) {
				return false
			}
		}
		return true
	}
	failed := func(n string, t time.Duration) bool { x, ok := c.Failures[n]; return ok && t >= x }
	trans := func(observer, subject string, to State, at time.Duration, reason string) {
		v := views[observer][subject]
		if v.state == to {
			return
		}
		views[observer][subject] = observation{state: to, gen: v.gen + 1, since: at}
		res.Trace = append(res.Trace, Transition{at, observer, subject, v.state, to, reason})
		if to == Dead {
			if _, ok := c.Failures[subject]; ok && at >= c.Failures[subject] {
				if _, exists := res.DetectionLatency[subject]; !exists {
					res.DetectionLatency[subject] = at - c.Failures[subject]
				}
			} else {
				res.FalsePositives++
			}
		}
	}
	for _, n := range names {
		schedule(0, "probe", n, "", 0)
	}
	for q.Len() > 0 {
		e := heap.Pop(&q).(event)
		if e.at > c.Duration {
			break
		}
		switch e.kind {
		case "probe":
			if failed(e.from, e.at) {
				continue
			}
			target := ""
			peers := []string{}
			for _, n := range names {
				if n != e.from {
					peers = append(peers, n)
				}
			}
			if len(peers) > 0 {
				sort.Strings(peers)
				target = peers[int(e.at/c.ProbeInterval)%len(peers)]
				messages++
				gotAck := false
				ackDelay := time.Duration(0)
				if !failed(target, e.at) && connected(e.from, target, e.at) {
					delay := time.Duration(0)
					if c.MaxDelay > 0 {
						delay = time.Duration(rng.Int63n(int64(c.MaxDelay) + 1))
					}
					if rng.Float64() >= c.Loss {
						gotAck = true
						ackDelay = delay
						schedule(e.at+delay, "ack", target, e.from, 0)
					} else {
						res.Dropped++
					}
				}
				if !gotAck || ackDelay > c.ProbeTimeout {
					schedule(e.at+c.ProbeTimeout, "timeout", e.from, target, 0)
				}
			}
			schedule(e.at+c.ProbeInterval, "probe", e.from, "", 0)
		case "ack":
			if !failed(e.from, e.at) && !failed(e.to, e.at) {
				v := views[e.to][e.from]
				if v.state == Suspect || v.state == Dead {
					trans(e.to, e.from, Alive, e.at, "refutation")
				}
			}
		case "timeout":
			if failed(e.from, e.at) || views[e.from][e.to].state == Dead {
				continue
			}
			if c.IndirectChecks > 0 {
				helpers := 0
				for _, h := range names {
					if h == e.from || h == e.to || failed(h, e.at) || !connected(e.from, h, e.at) || !connected(h, e.to, e.at) {
						continue
					}
					if helpers >= c.IndirectChecks {
						break
					}
					helpers++
					messages++
					if !failed(e.to, e.at) && rng.Float64() >= c.Loss {
						schedule(e.at, "ack", e.to, e.from, 0)
					} else {
						res.Dropped++
					}
				}
			}
			if views[e.from][e.to].state == Alive {
				trans(e.from, e.to, Suspect, e.at, "probe timeout")
			}
			schedule(e.at+c.SuspicionTimeout, "expire", e.from, e.to, views[e.from][e.to].gen)
		case "expire":
			v := views[e.from][e.to]
			if v.state == Suspect && v.gen == e.gen {
				trans(e.from, e.to, Dead, e.at, "suspicion expired")
			}
		}
	}
	res.Messages = messages
	all := true
	for _, observer := range names {
		if failed(observer, c.Duration) {
			continue
		}
		for _, subject := range names {
			want := Alive
			if failed(subject, c.Duration) {
				want = Dead
			}
			if views[observer][subject].state != want {
				all = false
			}
		}
	}
	res.Converged = all
	if all {
		res.ConvergedAt = c.Duration
	}
	sort.Slice(res.Trace, func(i, j int) bool {
		a, b := res.Trace[i], res.Trace[j]
		if a.At == b.At {
			if a.Observer == b.Observer {
				return a.Subject < b.Subject
			}
			return a.Observer < b.Observer
		}
		return a.At < b.At
	})
	return res, nil
}
func contains(a []string, s string) bool {
	for _, x := range a {
		if x == s {
			return true
		}
	}
	return false
}
