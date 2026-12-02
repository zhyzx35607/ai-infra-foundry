package poolsim

import (
	"container/heap"
	"errors"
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
	t    float64
	kind int
	req  int
	host int
	conn int
	seq  int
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
func (q *events) Pop() any     { o := *q; n := len(o); x := o[n-1]; *q = o[:n-1]; return x }

type conn struct {
	id   int
	busy bool
	last float64
}
type request struct {
	arrive float64
	host   int
	done   bool
}

func Simulate(c Config) (Metrics, error) {
	var m Metrics
	if c.Requests < 0 || c.Hosts < 1 || c.MaxConns < 1 || c.ArrivalRate <= 0 || c.ServiceMean <= 0 || c.Timeout < 0 || c.IdleTTL < 0 {
		return m, errors.New("invalid simulation configuration")
	}
	m.Requests = c.Requests
	r := rand.New(rand.NewSource(c.Seed))
	byHost := make([][]*conn, c.Hosts)
	reqs := make([]request, c.Requests)
	q := events{}
	seq := 0
	for i := 0; i < c.Requests; i++ {
		t := r.ExpFloat64() / c.ArrivalRate
		if i > 0 {
			t += reqs[i-1].arrive
		}
		reqs[i] = request{arrive: t, host: i % c.Hosts}
		heap.Push(&q, event{t: t, kind: 0, req: i, seq: seq})
		seq++
	}
	delays := []float64{}
	area := 0.0
	last := 0.0
	active := 0
	for q.Len() > 0 {
		e := heap.Pop(&q).(event)
		if e.t > last {
			area += float64(active) * (e.t - last)
			last = e.t
		}
		if e.kind == 2 {
			cs := byHost[e.host]
			if e.conn < len(cs) && cs[e.conn].busy {
				cs[e.conn].busy = false
				cs[e.conn].last = e.t
				m.Completed++
				delays = append(delays, 0)
			}
		} else if e.kind == 3 {
			if !reqs[e.req].done {
				reqs[e.req].done = true
				m.TimedOut++
			}
		} else if e.kind == 0 {
			h := e.req % c.Hosts
			cs := byHost[h]
			var chosen *conn
			for _, x := range cs {
				if !x.busy && e.t-x.last <= c.IdleTTL {
					chosen = x
					break
				}
			}
			if chosen == nil {
				idle := 0
				for _, x := range cs {
					if !x.busy {
						idle++
					}
				}
				if len(cs) < c.MaxConns {
					chosen = &conn{id: len(cs)}
					cs = append(cs, chosen)
					byHost[h] = cs
					m.Created++
				} else if idle > 0 {
					for _, x := range cs {
						if !x.busy {
							chosen = x
							break
						}
					}
				}
			}
			if chosen != nil {
				if chosen.last > 0 {
					m.Reuses++
				}
				chosen.busy = true
				active++
				if active > m.MaxActive {
					m.MaxActive = active
				}
				d := e.t - reqs[e.req].arrive
				delays = append(delays, d)
				dur := r.ExpFloat64() * c.ServiceMean
				heap.Push(&q, event{t: e.t + dur, kind: 2, host: h, conn: chosen.id, seq: seq})
				seq++
				active--
				reqs[e.req].done = true
			} else if c.Timeout > 0 {
				heap.Push(&q, event{t: e.t + c.Timeout, kind: 3, req: e.req, seq: seq})
				seq++
			} else {
				reqs[e.req].done = true
				m.TimedOut++
			}
		}
	}
	sort.Float64s(delays)
	quant := func(p float64) float64 {
		if len(delays) == 0 {
			return 0
		}
		i := int(float64(len(delays)-1) * p)
		return delays[i]
	}
	m.QueueDelayP50 = quant(.5)
	m.QueueDelayP95 = quant(.95)
	if m.Completed > 0 {
		m.ReuseRatio = float64(m.Reuses) / float64(m.Completed)
	}
	if last > 0 {
		m.Utilization = area / (last * float64(c.Hosts*c.MaxConns))
	}
	m.LifecycleBalanced = m.Completed+m.TimedOut == m.Requests
	return m, nil
}
