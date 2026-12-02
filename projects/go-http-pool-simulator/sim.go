package poolsim

import (
	"container/heap"
	"errors"
	"math"
	"math/rand"
	"sort"
)

type Config struct {
	Requests    int     `json:"requests"`
	Hosts       int     `json:"hosts"`
	MaxConns    int     `json:"max_conns"`
	ArrivalRate float64 `json:"arrival_rate"`
	ServiceMean float64 `json:"service_mean"`
	Timeout     float64 `json:"timeout"`
	IdleTTL     float64 `json:"idle_ttl"`
	Seed        int64   `json:"seed"`
}
type Metrics struct {
	Requests          int     `json:"requests"`
	Completed         int     `json:"completed"`
	TimedOut          int     `json:"timed_out"`
	QueueDelayP50     float64 `json:"queue_delay_p50"`
	QueueDelayP95     float64 `json:"queue_delay_p95"`
	ReuseRatio        float64 `json:"reuse_ratio"`
	Reuses            int     `json:"reuses"`
	Created           int     `json:"created"`
	Evicted           int     `json:"evicted"`
	MaxActive         int     `json:"max_active"`
	MaxIdle           int     `json:"max_idle"`
	Utilization       float64 `json:"utilization"`
	LifecycleBalanced bool    `json:"lifecycle_balanced"`
}

type event struct {
	t                                      float64
	kind, req, host, conn, seq, generation int
}
type events []event

func (q events) Len() int { return len(q) }
func (q events) Less(i, j int) bool {
	if q[i].t == q[j].t {
		return q[i].seq < q[j].seq
	}
	return q[i].t < q[j].t
}
func (q events) Swap(i, j int) { q[i], q[j] = q[j], q[i] }
func (q *events) Push(x any)   { *q = append(*q, x.(event)) }
func (q *events) Pop() any     { o := *q; x := o[len(o)-1]; *q = o[:len(o)-1]; return x }

type conn struct {
	busy       bool
	last       float64
	generation int
}
type request struct {
	arrive  float64
	host    int
	done    bool
	started bool
}

func Simulate(c Config) (Metrics, error) {
	var m Metrics
	if c.Requests < 0 || c.Hosts < 1 || c.MaxConns < 1 || c.ArrivalRate <= 0 || c.ServiceMean <= 0 || c.Timeout < 0 || c.IdleTTL < 0 {
		return m, errors.New("invalid simulation configuration")
	}
	m.Requests = c.Requests
	r := rand.New(rand.NewSource(c.Seed))
	byHost := make([][]*conn, c.Hosts)
	queues := make([][]int, c.Hosts)
	reqs := make([]request, c.Requests)
	q := events{}
	seq := 0
	push := func(e event) { e.seq = seq; seq++; heap.Push(&q, e) }
	for i := range reqs {
		t := r.ExpFloat64() / c.ArrivalRate
		if i > 0 {
			t += reqs[i-1].arrive
		}
		reqs[i] = request{arrive: t, host: i % c.Hosts}
		push(event{t: t, kind: 0, req: i, host: i % c.Hosts})
	}
	delays := []float64{}
	busyArea := 0.0
	last := 0.0
	makespan := 0.0
	active := 0
	for q.Len() > 0 {
		e := heap.Pop(&q).(event)
		if e.t > last {
			busyArea += float64(active) * (e.t - last)
			last = e.t
		}
		cs := byHost[e.host]
		switch e.kind {
		case 0: // arrival
			queues[e.host] = append(queues[e.host], e.req)
			if c.Timeout > 0 {
				push(event{t: e.t + c.Timeout, kind: 3, req: e.req, host: e.host})
			}
		case 1: // idle expiry, invalidated by subsequent use
			if e.conn < len(cs) {
				x := cs[e.conn]
				if x != nil && !x.busy && x.generation == e.generation {
					cs[e.conn] = nil
					m.Evicted++
				}
			}
		case 2: // service completion
			var x *conn
			if e.conn < len(cs) {
				x = cs[e.conn]
			}
			if x != nil && x.busy {
				x.busy = false
				x.last = e.t
				active--
				m.Completed++
				if e.t > makespan {
					makespan = e.t
				}
				reqs[e.req].done = true
				push(event{t: e.t + c.IdleTTL, kind: 1, host: e.host, conn: e.conn, generation: x.generation})
			}
		case 3: // queue timeout
			if !reqs[e.req].done && !reqs[e.req].started {
				reqs[e.req].done = true
				m.TimedOut++
				if e.t > makespan {
					makespan = e.t
				}
			}
		}
		// Dispatch queued work in FIFO order whenever a slot is available.
		for len(queues[e.host]) > 0 {
			idx := -1
			for i, x := range cs {
				if x != nil && !x.busy {
					idx = i
					break
				}
				if x == nil && idx < 0 {
					idx = i
				}
			}
			if idx < 0 && len(cs) < c.MaxConns {
				cs = append(cs, &conn{})
				byHost[e.host] = cs
				idx = len(cs) - 1
				m.Created++
			}
			if idx >= 0 && cs[idx] == nil {
				cs[idx] = &conn{}
				m.Created++
			}
			if idx < 0 {
				idle := -1
				for i, x := range cs {
					if x != nil && !x.busy && (idle < 0 || x.last < cs[idle].last) {
						idle = i
					}
				}
				if idle >= 0 {
					idx = idle
				}
			}
			if idx < 0 {
				break
			}
			reqID := queues[e.host][0]
			queues[e.host] = queues[e.host][1:]
			if reqs[reqID].done {
				continue
			}
			x := cs[idx]
			if x.last > 0 {
				m.Reuses++
			}
			reqs[reqID].started = true
			x.busy = true
			x.generation++
			active++
			if active > m.MaxActive {
				m.MaxActive = active
			}
			delays = append(delays, e.t-reqs[reqID].arrive)
			push(event{t: e.t + r.ExpFloat64()*c.ServiceMean, kind: 2, req: reqID, host: e.host, conn: idx})
		}
		idle := 0
		for _, x := range byHost[e.host] {
			if x != nil && !x.busy {
				idle++
			}
		}
		if idle > m.MaxIdle {
			m.MaxIdle = idle
		}
	}
	sort.Float64s(delays)
	quant := func(p float64) float64 {
		if len(delays) == 0 {
			return 0
		}
		i := int(math.Ceil(float64(len(delays))*p)) - 1
		return delays[i]
	}
	m.QueueDelayP50 = quant(.5)
	m.QueueDelayP95 = quant(.95)
	if m.Completed > 0 {
		m.ReuseRatio = float64(m.Reuses) / float64(m.Completed)
	}
	if makespan > 0 {
		m.Utilization = busyArea / (makespan * float64(c.Hosts*c.MaxConns))
	}
	m.LifecycleBalanced = m.Completed+m.TimedOut == m.Requests
	return m, nil
}
