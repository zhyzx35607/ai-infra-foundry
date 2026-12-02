package shedder

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
)

type TraceRecord struct {
	Version int     `json:"version"`
	Request Request `json:"request"`
}
type Summary struct {
	Policy           string     `json:"policy"`
	Requests         int        `json:"requests"`
	Admitted         int        `json:"admitted"`
	Deferred         int        `json:"deferred"`
	Rejected         int        `json:"rejected"`
	DeadlineRejected int        `json:"deadline_rejected"`
	RejectionRate    float64    `json:"rejection_rate"`
	MeanQueueDelay   float64    `json:"mean_queue_delay"`
	MaxTenantState   int        `json:"max_tenant_state"`
	Decisions        []Decision `json:"decisions"`
}

func ReadTrace(r io.Reader) ([]Request, error) {
	s := bufio.NewScanner(r)
	s.Buffer(make([]byte, 4096), 4*1024*1024)
	var out []Request
	line := 0
	for s.Scan() {
		line++
		var rec TraceRecord
		if err := json.Unmarshal(s.Bytes(), &rec); err != nil {
			return nil, fmt.Errorf("trace line %d: %w", line, err)
		}
		if rec.Version != 1 {
			return nil, fmt.Errorf("trace line %d: unsupported version %d", line, rec.Version)
		}
		out = append(out, rec.Request)
	}
	if err := s.Err(); err != nil {
		return nil, err
	}
	return out, nil
}

func Replay(name string, cfg Config, trace []Request) (Summary, error) {
	e, err := New(cfg)
	if err != nil {
		return Summary{}, err
	}
	out := Summary{Policy: name, Requests: len(trace)}
	arrivals := make(map[string]int64, len(trace))
	for _, r := range trace {
		arrivals[r.ID] = r.Arrival
		for len(e.busyUntil) > 0 {
			earliest := e.busyUntil[0]
			for _, v := range e.busyUntil[1:] {
				if v < earliest {
					earliest = v
				}
			}
			if earliest > r.Arrival {
				break
			}
			e.Complete(r.Arrival)
			break
		}
		d := e.Admit(r)
		out.Decisions = append(out.Decisions, d)
		if d.Kind == Defer {
			out.Deferred++
		}
		if n := e.TenantCount(); n > out.MaxTenantState {
			out.MaxTenantState = n
		}
	}
	for e.QueueLen() > 0 {
		before := e.QueueLen()
		e.Complete(maxFinish(e.busyUntil))
		if e.QueueLen() == before {
			break
		}
	}
	out.Decisions = e.Decisions()
	var delay int64
	for _, d := range out.Decisions {
		if d.Kind == Admit {
			out.Admitted++
			delay += d.Start - arrivals[d.RequestID]
		} else if d.Kind == Reject {
			countOutcome(&out, d)
		}
	}
	if out.Requests > 0 {
		out.RejectionRate = float64(out.Rejected) / float64(out.Requests)
	}
	if out.Admitted > 0 {
		out.MeanQueueDelay = float64(delay) / float64(out.Admitted)
	}
	return out, nil
}

func countOutcome(out *Summary, d Decision) {
	out.Rejected++
	if d.Reason == "deadline_infeasible" || d.Reason == "insufficient_deadline_slack" {
		out.DeadlineRejected++
	}
}
func maxFinish(v []int64) int64 {
	var m int64
	for _, x := range v {
		if x > m {
			m = x
		}
	}
	return m
}
