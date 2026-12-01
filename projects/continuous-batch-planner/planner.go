package planner

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"sort"
)

const WorkloadVersion = 1

type Request struct {
	ID           string `json:"id"`
	Arrival      int64  `json:"arrival_ms"`
	PromptTokens int    `json:"prompt_tokens"`
	DecodeTokens int    `json:"decode_tokens_estimate"`
	Deadline     int64  `json:"deadline_ms"`
}

type Workload struct {
	Version  int       `json:"version"`
	Requests []Request `json:"requests"`
}

// ReadJSONL accepts one versioned workload header followed by bounded request events.
func ReadJSONL(r io.Reader, maxLineBytes, maxEvents int) (Workload, error) {
	if maxLineBytes <= 0 || maxEvents <= 0 {
		return Workload{}, errors.New("line and event limits must be positive")
	}
	s := bufio.NewScanner(r)
	initialBuffer := 4096
	if maxLineBytes < initialBuffer {
		initialBuffer = maxLineBytes
	}
	s.Buffer(make([]byte, initialBuffer), maxLineBytes)
	var w Workload
	line := 0
	for s.Scan() {
		line++
		var raw json.RawMessage
		if err := json.Unmarshal(s.Bytes(), &raw); err != nil {
			return Workload{}, fmt.Errorf("line %d: %w", line, err)
		}
		if line == 1 {
			if err := json.Unmarshal(raw, &w); err != nil {
				return Workload{}, fmt.Errorf("header: %w", err)
			}
			if w.Version != WorkloadVersion {
				return Workload{}, fmt.Errorf("unsupported workload version %d", w.Version)
			}
			if len(w.Requests) > 0 {
				return Workload{}, errors.New("header must not embed requests")
			}
			continue
		}
		if line-1 > maxEvents {
			return Workload{}, errors.New("event limit exceeded")
		}
		var req Request
		if err := json.Unmarshal(raw, &req); err != nil {
			return Workload{}, fmt.Errorf("line %d: %w", line, err)
		}
		w.Requests = append(w.Requests, req)
	}
	if err := s.Err(); err != nil {
		return Workload{}, err
	}
	if line == 0 {
		return Workload{}, errors.New("empty workload")
	}
	if err := Validate(w); err != nil {
		return Workload{}, err
	}
	return w, nil
}

func Validate(w Workload) error {
	if w.Version != WorkloadVersion {
		return fmt.Errorf("unsupported workload version %d", w.Version)
	}
	seen := make(map[string]bool, len(w.Requests))
	for i, r := range w.Requests {
		if r.ID == "" || seen[r.ID] {
			return fmt.Errorf("request %d has empty or duplicate id", i)
		}
		seen[r.ID] = true
		if r.Arrival < 0 || r.PromptTokens <= 0 || r.DecodeTokens < 0 || r.Deadline < r.Arrival {
			return fmt.Errorf("request %q has invalid fields", r.ID)
		}
	}
	return nil
}

type Policy string

const (
	FIFO          Policy = "fifo"
	DeadlineAware Policy = "deadline"
)

type Config struct {
	TokenBudget    int
	SequenceBudget int
	BatchWaitMS    int64
	Policy         Policy
}

type Outcome string

const (
	Admitted Outcome = "admitted"
	Deferred Outcome = "deferred"
	Rejected Outcome = "rejected"
)

type Decision struct {
	RequestID string  `json:"request_id"`
	Outcome   Outcome `json:"outcome"`
	Reason    string  `json:"reason,omitempty"`
	Batch     int     `json:"batch,omitempty"`
}
type Batch struct {
	StartedAt      int64    `json:"started_at_ms"`
	CompletedAt    int64    `json:"completed_at_ms"`
	Requests       []string `json:"requests"`
	ReservedTokens int      `json:"reserved_tokens"`
	UsefulTokens   int      `json:"useful_tokens"`
	PaddingTokens  int      `json:"padding_tokens"`
}
type Summary struct {
	Policy              Policy     `json:"policy"`
	Requests            int        `json:"requests"`
	Admitted            int        `json:"admitted"`
	Deferred            int        `json:"deferred"`
	Rejected            int        `json:"rejected"`
	ThroughputPerSecond float64    `json:"throughput_per_second"`
	MeanQueueDelayMS    float64    `json:"mean_queue_delay_ms"`
	P50LatencyMS        int64      `json:"p50_latency_ms"`
	P95LatencyMS        int64      `json:"p95_latency_ms"`
	DeadlineMisses      int        `json:"deadline_misses"`
	BatchUtilization    float64    `json:"batch_utilization"`
	PaddingWaste        float64    `json:"padding_waste"`
	Batches             []Batch    `json:"batches"`
	Decisions           []Decision `json:"decisions"`
	Deferrals           []string   `json:"deferrals"`
}

type queued struct {
	req      Request
	deferred bool
}

func Simulate(w Workload, c Config) (Summary, error) {
	if err := Validate(w); err != nil {
		return Summary{}, err
	}
	if c.TokenBudget <= 0 || c.SequenceBudget <= 0 || c.BatchWaitMS < 0 {
		return Summary{}, errors.New("budgets must be positive and batch wait nonnegative")
	}
	if c.Policy != FIFO && c.Policy != DeadlineAware {
		return Summary{}, fmt.Errorf("unknown policy %q", c.Policy)
	}
	requests := append([]Request(nil), w.Requests...)
	sort.SliceStable(requests, func(i, j int) bool {
		if requests[i].Arrival != requests[j].Arrival {
			return requests[i].Arrival < requests[j].Arrival
		}
		return requests[i].ID < requests[j].ID
	})
	out := Summary{Policy: c.Policy, Requests: len(requests), Batches: make([]Batch, 0), Decisions: make([]Decision, 0, len(requests)), Deferrals: make([]string, 0)}
	decisions := make(map[string]Decision, len(requests))
	deferredIDs := make(map[string]bool)
	var pending []queued
	next, now, batchNum := 0, int64(0), 0
	var latencies []int64
	var delaySum int64
	var usefulTotal, reservedTotal int64
	for next < len(requests) || len(pending) > 0 {
		if len(pending) == 0 && next < len(requests) && now < requests[next].Arrival {
			now = requests[next].Arrival
		}
		for next < len(requests) && requests[next].Arrival <= now {
			pending = append(pending, queued{req: requests[next]})
			next++
		}
		// Gather arrivals during the bounded batch window while the scheduler is idle.
		windowEnd := now + c.BatchWaitMS
		if len(pending) > 0 && next < len(requests) && requests[next].Arrival <= windowEnd {
			arrivalEnd := windowEnd
			if requests[next].Arrival < arrivalEnd {
				arrivalEnd = requests[next].Arrival
			}
			now = arrivalEnd
			for next < len(requests) && requests[next].Arrival <= now {
				pending = append(pending, queued{req: requests[next]})
				next++
			}
		}
		order := append([]queued(nil), pending...)
		if c.Policy == DeadlineAware {
			sort.SliceStable(order, func(i, j int) bool {
				if order[i].req.Deadline != order[j].req.Deadline {
					return order[i].req.Deadline < order[j].req.Deadline
				}
				if order[i].req.Arrival != order[j].req.Arrival {
					return order[i].req.Arrival < order[j].req.Arrival
				}
				return order[i].req.ID < order[j].req.ID
			})
		}
		selected := make([]queued, 0, c.SequenceBudget)
		used := 0
		for _, q := range order {
			cost := q.req.PromptTokens + q.req.DecodeTokens
			if cost > c.TokenBudget {
				decisions[q.req.ID] = Decision{RequestID: q.req.ID, Outcome: Rejected, Reason: "request exceeds token budget"}
				continue
			}
			if len(selected) >= c.SequenceBudget || used+cost > c.TokenBudget {
				continue
			}
			selected = append(selected, q)
			used += cost
		}
		selectedIDs := make(map[string]bool, len(selected))
		maxDecode := 0
		for _, q := range selected {
			selectedIDs[q.req.ID] = true
			if q.req.DecodeTokens > maxDecode {
				maxDecode = q.req.DecodeTokens
			}
		}
		for _, q := range pending {
			if d, ok := decisions[q.req.ID]; ok && d.Outcome == Rejected {
				continue
			}
			if !selectedIDs[q.req.ID] && !deferredIDs[q.req.ID] {
				deferredIDs[q.req.ID] = true
				out.Deferrals = append(out.Deferrals, q.req.ID)
			}
		}
		kept := pending[:0]
		for _, q := range pending {
			if !selectedIDs[q.req.ID] {
				if d, ok := decisions[q.req.ID]; ok && d.Outcome == Rejected {
					continue
				}
				kept = append(kept, q)
			}
		}
		pending = kept
		if len(selected) == 0 { // Every pending request was rejected. Advance to the next arrival.
			if next < len(requests) {
				now = requests[next].Arrival
				continue
			}
			break
		}
		batchNum++
		reserved := 0
		batch := Batch{StartedAt: now, Requests: make([]string, 0, len(selected))}
		batch.CompletedAt = now + int64(maxDecode)
		if batch.CompletedAt <= now {
			batch.CompletedAt = now + 1
		}
		for _, q := range selected {
			cost := q.req.PromptTokens + q.req.DecodeTokens
			reserved += cost
			batch.UsefulTokens += cost
			batch.Requests = append(batch.Requests, q.req.ID)
			decisions[q.req.ID] = Decision{RequestID: q.req.ID, Outcome: Admitted, Batch: batchNum}
			delaySum += now - q.req.Arrival
			latencies = append(latencies, batch.CompletedAt-q.req.Arrival)
			if batch.CompletedAt > q.req.Deadline {
				out.DeadlineMisses++
			}
		}
		batch.ReservedTokens = reserved
		batch.PaddingTokens = len(selected) * maxDecode
		out.Batches = append(out.Batches, batch)
		usefulTotal += int64(batch.UsefulTokens)
		reservedTotal += int64(batch.ReservedTokens)
		now = batch.CompletedAt
	}
	for _, r := range requests {
		if _, ok := decisions[r.ID]; !ok {
			decisions[r.ID] = Decision{RequestID: r.ID, Outcome: Rejected, Reason: "not schedulable"}
		}
	}
	for _, r := range requests {
		d := decisions[r.ID]
		out.Decisions = append(out.Decisions, d)
		switch d.Outcome {
		case Admitted:
			out.Admitted++
		case Rejected:
			out.Rejected++
		}
	}
	out.Deferred = len(out.Deferrals)
	sort.Slice(latencies, func(i, j int) bool { return latencies[i] < latencies[j] })
	if out.Admitted > 0 {
		out.MeanQueueDelayMS = float64(delaySum) / float64(out.Admitted)
		out.P50LatencyMS = percentile(latencies, .50)
		out.P95LatencyMS = percentile(latencies, .95)
	}
	if len(out.Batches) > 0 {
		elapsed := out.Batches[len(out.Batches)-1].CompletedAt - out.Batches[0].StartedAt
		if elapsed > 0 {
			out.ThroughputPerSecond = float64(usefulTotal) * 1000 / float64(elapsed)
		}
	}
	if len(out.Batches) > 0 {
		out.BatchUtilization = float64(usefulTotal) / float64(len(out.Batches)*c.TokenBudget)
		padding := int64(0)
		for _, b := range out.Batches {
			padding += int64(b.PaddingTokens)
		}
		if padding+usefulTotal > 0 {
			out.PaddingWaste = float64(padding) / float64(padding+usefulTotal)
		}
	}
	return out, nil
}

func percentile(v []int64, p float64) int64 {
	if len(v) == 0 {
		return 0
	}
	idx := int(float64(len(v)-1)*p + 0.999999)
	if idx >= len(v) {
		idx = len(v) - 1
	}
	return v[idx]
}
