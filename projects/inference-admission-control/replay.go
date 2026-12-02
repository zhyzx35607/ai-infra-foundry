package admission

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
)

type Trace struct {
	Config   Config    `json:"config"`
	Requests []Request `json:"requests"`
}

func ReadJSONL(r io.Reader) (Trace, error) {
	s := bufio.NewScanner(r)
	s.Buffer(make([]byte, 4096), 4<<20)
	var out Trace
	have := false
	line := 0
	for s.Scan() {
		line++
		if len(s.Bytes()) == 0 {
			continue
		}
		var row struct {
			Config  *Config  `json:"config,omitempty"`
			Request *Request `json:"request,omitempty"`
		}
		if err := json.Unmarshal(s.Bytes(), &row); err != nil {
			return Trace{}, fmt.Errorf("line %d: %w", line, err)
		}
		if (row.Config == nil) == (row.Request == nil) {
			return Trace{}, fmt.Errorf("line %d: exactly one of config or request required", line)
		}
		if row.Config != nil {
			if have {
				return Trace{}, fmt.Errorf("line %d: duplicate config", line)
			}
			out.Config = *row.Config
			have = true
		} else {
			out.Requests = append(out.Requests, *row.Request)
		}
	}
	if err := s.Err(); err != nil {
		return Trace{}, err
	}
	if !have {
		return Trace{}, fmt.Errorf("missing config")
	}
	return out, nil
}
func WriteReport(w io.Writer, d []Decision, s Snapshot) error {
	return json.NewEncoder(w).Encode(struct {
		Decisions         []Decision         `json:"decisions"`
		Summary           Snapshot           `json:"summary"`
		Accepted          int                `json:"accepted"`
		Deferred          int                `json:"deferred"`
		Rejected          int                `json:"rejected"`
		DeadlineOutcomes  int                `json:"deadline_outcomes"`
		BudgetUtilization map[string]float64 `json:"budget_utilization"`
	}{d, s, count(d, "accept"), count(d, "defer"), count(d, "reject"), reasonCount(d, "deadline"), utilization(s)})
}
func count(d []Decision, status string) int {
	n := 0
	for _, x := range d {
		if x.Status == status {
			n++
		}
	}
	return n
}
func reasonCount(d []Decision, reason string) int {
	n := 0
	for _, x := range d {
		if x.Reason == reason {
			n++
		}
	}
	return n
}
func utilization(s Snapshot) map[string]float64 {
	m := map[string]float64{}
	for t, b := range s.BudgetByTenant {
		if b > 0 {
			m[t] = float64(s.UsedByTenant[t]) / float64(b)
		} else {
			m[t] = 0
		}
	}
	return m
}
