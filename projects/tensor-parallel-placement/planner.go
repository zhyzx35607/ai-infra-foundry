// Package placement plans tensor-parallel ranks on a bounded hardware graph.
package placement

import (
	"container/heap"
	"errors"
	"fmt"
	"math"
	"sort"
)

const MaxDevices = 12

type Device struct {
	ID          string `json:"id"`
	MemoryBytes uint64 `json:"memory_bytes"`
}
type Link struct {
	From                 string  `json:"from"`
	To                   string  `json:"to"`
	BandwidthBytesPerSec float64 `json:"bandwidth_bytes_per_sec"`
	LatencyMicros        float64 `json:"latency_micros"`
}
type Topology struct {
	Devices []Device `json:"devices"`
	Links   []Link   `json:"links"`
}
type Workload struct {
	ParallelDegree     int    `json:"parallel_degree"`
	MemoryPerRankBytes uint64 `json:"memory_per_rank_bytes"`
	CollectiveBytes    uint64 `json:"collective_bytes"`
	Collective         string `json:"collective"`
}
type Weights struct {
	Latency   float64 `json:"latency"`
	Bandwidth float64 `json:"bandwidth"`
	Hops      float64 `json:"hops"`
}
type Config struct {
	Weights Weights `json:"weights"`
}
type Result struct {
	Feasible        bool     `json:"feasible"`
	Mapping         []string `json:"rank_mapping,omitempty"`
	Collective      string   `json:"collective"`
	EstimatedMicros float64  `json:"estimated_collective_micros,omitempty"`
	HopCount        int      `json:"hop_count,omitempty"`
	MemoryFeasible  bool     `json:"memory_feasible"`
	Objective       float64  `json:"objective,omitempty"`
	Rejected        []string `json:"rejections,omitempty"`
}
type edge struct {
	to      int
	bw, lat float64
}
type pathInfo struct {
	lat, sec float64
	hops     int
}

func (t Topology) validate() (map[string]int, [][]edge, error) {
	n := len(t.Devices)
	if n == 0 || n > MaxDevices {
		return nil, nil, fmt.Errorf("device count must be between 1 and %d", MaxDevices)
	}
	ids := map[string]int{}
	for i, d := range t.Devices {
		if d.ID == "" {
			return nil, nil, errors.New("device id cannot be empty")
		}
		if _, ok := ids[d.ID]; ok {
			return nil, nil, fmt.Errorf("duplicate device id %q", d.ID)
		}
		ids[d.ID] = i
	}
	g := make([][]edge, n)
	for _, l := range t.Links {
		a, ok := ids[l.From]
		if !ok {
			return nil, nil, fmt.Errorf("link references unknown device %q", l.From)
		}
		b, ok := ids[l.To]
		if !ok {
			return nil, nil, fmt.Errorf("link references unknown device %q", l.To)
		}
		if a == b || l.BandwidthBytesPerSec <= 0 || math.IsNaN(l.BandwidthBytesPerSec) || math.IsInf(l.BandwidthBytesPerSec, 0) || l.LatencyMicros < 0 || math.IsNaN(l.LatencyMicros) || math.IsInf(l.LatencyMicros, 0) {
			return nil, nil, errors.New("links need distinct endpoints, positive finite bandwidth, and nonnegative finite latency")
		}
		g[a] = append(g[a], edge{b, l.BandwidthBytesPerSec, l.LatencyMicros})
		g[b] = append(g[b], edge{a, l.BandwidthBytesPerSec, l.LatencyMicros})
	}
	for i := range g {
		sort.Slice(g[i], func(a, b int) bool { return g[i][a].to < g[i][b].to })
	}
	return ids, g, nil
}

type item struct {
	node int
	cost float64
	hops int
}
type queue []*item

func (q queue) Len() int { return len(q) }
func (q queue) Less(i, j int) bool {
	if q[i].cost != q[j].cost {
		return q[i].cost < q[j].cost
	}
	if q[i].hops != q[j].hops {
		return q[i].hops < q[j].hops
	}
	return q[i].node < q[j].node
}
func (q queue) Swap(i, j int) { q[i], q[j] = q[j], q[i] }
func (q *queue) Push(x any)   { *q = append(*q, x.(*item)) }
func (q *queue) Pop() any     { old := *q; n := len(old); v := old[n-1]; *q = old[:n-1]; return v }
func path(g [][]edge, from, to int, nbytes uint64) (pathInfo, bool) {
	n := len(g)
	dist := make([]float64, n)
	hops := make([]int, n)
	prev := make([]int, n)
	for i := range dist {
		dist[i] = math.Inf(1)
		hops[i] = math.MaxInt
		prev[i] = -1
	}
	dist[from] = 0
	hops[from] = 0
	q := queue{&item{node: from}}
	heap.Init(&q)
	for q.Len() > 0 {
		u := heap.Pop(&q).(*item)
		if u.cost != dist[u.node] || u.hops != hops[u.node] {
			continue
		}
		if u.node == to {
			break
		}
		for _, e := range g[u.node] {
			w := e.lat + float64(nbytes)/e.bw*1e6
			nd := u.cost + w
			nh := u.hops + 1
			if nd < dist[e.to]-1e-9 || (math.Abs(nd-dist[e.to]) <= 1e-9 && nh < hops[e.to]) {
				dist[e.to], hops[e.to], prev[e.to] = nd, nh, u.node
				heap.Push(&q, &item{e.to, nd, nh})
			}
		}
	}
	if math.IsInf(dist[to], 1) {
		return pathInfo{}, false
	}
	lat, sec := 0.0, 0.0
	for v := to; v != from; v = prev[v] {
		p := prev[v]
		found := false
		for _, e := range g[p] {
			if e.to == v {
				lat += e.lat
				sec += float64(nbytes) / e.bw * 1e6
				found = true
				break
			}
		}
		if !found {
			return pathInfo{}, false
		}
	}
	return pathInfo{lat, sec, hops[to]}, true
}
func collectiveEdges(kind string, p int, bytes uint64) ([][2]int, []uint64, error) {
	var es [][2]int
	var vs []uint64
	switch kind {
	case "ring":
		if p > 1 {
			chunk := bytes / uint64(p)
			if bytes%uint64(p) != 0 {
				chunk++
			}
			for s := 0; s < 2*(p-1); s++ {
				for r := 0; r < p; r++ {
					es = append(es, [2]int{r, (r + 1) % p})
					vs = append(vs, chunk)
				}
			}
		}
	case "tree":
		for r := 1; r < p; r++ {
			es = append(es, [2]int{(r - 1) / 2, r})
			vs = append(vs, bytes)
		}
	default:
		return nil, nil, errors.New("collective must be ring or tree")
	}
	return es, vs, nil
}

func Plan(t Topology, w Workload, c Config) (Result, error) {
	_, g, err := t.validate()
	if err != nil {
		return Result{}, err
	}
	if err = ValidateWorkload(w); err != nil {
		return Result{}, err
	}
	if c.Weights.Latency < 0 || c.Weights.Bandwidth < 0 || c.Weights.Hops < 0 || math.IsNaN(c.Weights.Latency) || math.IsNaN(c.Weights.Bandwidth) || math.IsNaN(c.Weights.Hops) || math.IsInf(c.Weights.Latency, 0) || math.IsInf(c.Weights.Bandwidth, 0) || math.IsInf(c.Weights.Hops, 0) {
		return Result{}, errors.New("objective weights must be finite and nonnegative")
	}
	if c.Weights == (Weights{}) {
		c.Weights = Weights{Latency: 1, Bandwidth: 1}
	}
	out := Result{Collective: w.Collective, Rejected: []string{}}
	p := w.ParallelDegree
	if p > len(t.Devices) {
		out.Rejected = append(out.Rejected, fmt.Sprintf("rank count %d exceeds available device count %d", p, len(t.Devices)))
		return out, nil
	}
	es, vs, _ := collectiveEdges(w.Collective, p, w.CollectiveBytes)
	used := make([]bool, len(t.Devices))
	mapping := make([]int, p)
	best := math.Inf(1)
	var bestMap []int
	var bestLatency float64
	var bestHops int
	var visit func(int)
	visit = func(rank int) {
		if rank == p {
			for _, d := range mapping {
				if t.Devices[d].MemoryBytes < w.MemoryPerRankBytes {
					return
				}
			}
			objective, latency, hops := 0.0, 0.0, 0
			for i, e := range es {
				pi, ok := path(g, mapping[e[0]], mapping[e[1]], vs[i])
				if !ok {
					objective = math.Inf(1)
					break
				}
				latency += pi.lat + pi.sec
				objective += pi.lat*c.Weights.Latency + pi.sec*c.Weights.Bandwidth + float64(pi.hops)*c.Weights.Hops
				hops += pi.hops
			}
			if objective < best-1e-9 {
				best, bestLatency, bestHops = objective, latency, hops
				bestMap = append([]int(nil), mapping...)
			}
			return
		}
		for d := 0; d < len(t.Devices); d++ {
			// Ring rank rotations are equivalent, so rank 0 is the lowest
			// device index in its selected subset. Tree rank labels are not
			// rotationally equivalent and retain the full search.
			if w.Collective == "ring" && d < mapping[0] {
				continue
			}
			if rank > 0 && w.Collective == "ring" && d < mapping[0] {
				continue
			}
			if !used[d] {
				used[d] = true
				mapping[rank] = d
				visit(rank + 1)
				used[d] = false
			}
		}
	}
	lastFirst := len(t.Devices) - 1
	if w.Collective == "ring" {
		lastFirst = len(t.Devices) - p
	}
	for first := 0; first <= lastFirst; first++ {
		if w.Collective == "ring" {
			mapping[0], used[first] = first, true
			visit(1)
			used[first] = false
		} else {
			mapping[0], used[first] = first, true
			visit(1)
			used[first] = false
		}
	}
	if bestMap == nil {
		memOK := 0
		for _, d := range t.Devices {
			if d.MemoryBytes >= w.MemoryPerRankBytes {
				memOK++
			}
		}
		if memOK < p {
			out.Rejected = append(out.Rejected, fmt.Sprintf("device memory is insufficient: %d devices meet the %d-byte per-rank requirement, but %d ranks are needed", memOK, w.MemoryPerRankBytes, p))
		} else {
			out.Rejected = append(out.Rejected, "no memory-feasible placement has connected paths for every collective transfer")
		}
		return out, nil
	}
	out.Feasible = true
	out.MemoryFeasible = true
	out.EstimatedMicros = bestLatency
	out.HopCount = bestHops
	out.Objective = best
	out.Mapping = make([]string, p)
	for r, d := range bestMap {
		out.Mapping[r] = t.Devices[d].ID
	}
	return out, nil
}
func ValidateWorkload(w Workload) error {
	if w.ParallelDegree < 1 {
		return errors.New("parallel_degree must be positive")
	}
	if w.MemoryPerRankBytes == 0 {
		return errors.New("memory_per_rank_bytes must be positive")
	}
	if w.CollectiveBytes == 0 {
		return errors.New("collective_bytes must be positive")
	}
	if w.Collective != "ring" && w.Collective != "tree" {
		return errors.New("collective must be ring or tree")
	}
	return nil
}
