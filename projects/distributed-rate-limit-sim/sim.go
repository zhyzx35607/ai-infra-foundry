// Package simulator provides deterministic discrete-event simulations of distributed rate limiters.
package simulator

import (
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"math/rand"
	"sort"
)

type Scenario struct {
	Seed         int64     `json:"seed"`
	Duration     int64     `json:"duration"` // simulation ticks; one tick is the unit used by rates and delays
	Replicas     int       `json:"replicas"`
	Clients      int       `json:"clients"`
	Policy       string    `json:"policy"`       // token_bucket or sliding_window
	Coordination string    `json:"coordination"` // local, periodic, centralized
	Limit        int       `json:"limit"`
	Window       int64     `json:"window,omitempty"`
	Capacity     int       `json:"capacity,omitempty"` // token bucket burst capacity
	Rate         int       `json:"rate,omitempty"`     // tokens per tick
	SyncInterval int64     `json:"sync_interval,omitempty"`
	Requests     []Request `json:"requests,omitempty"`
	Arrivals     int       `json:"arrivals,omitempty"` // generate this many uniformly distributed requests if Requests is empty
	Faults       []Fault   `json:"faults,omitempty"`
}
type Request struct {
	At      int64  `json:"at"`
	Client  string `json:"client"`
	Replica int    `json:"replica"`
}
type Fault struct {
	From    int64 `json:"from"`
	To      int64 `json:"to"`
	Delay   int64 `json:"delay,omitempty"`
	Drop    bool  `json:"drop,omitempty"`
	Reorder int64 `json:"reorder,omitempty"`
}
type Outcome struct {
	At       int64  `json:"at"`
	Client   string `json:"client"`
	Replica  int    `json:"replica"`
	Admitted bool   `json:"admitted"`
}
type Metrics struct {
	Requests         int     `json:"requests"`
	Admitted         int     `json:"admitted"`
	AdmittedRate     float64 `json:"admitted_rate"`
	BurstOvershoot   int     `json:"burst_overshoot"`
	JainFairness     float64 `json:"jain_fairness"`
	ConvergenceTicks int64   `json:"convergence_ticks"`
	Messages         int     `json:"messages"`
	LostMessages     int     `json:"lost_messages"`
}
type Report struct {
	Scenario Scenario  `json:"scenario"`
	Metrics  Metrics   `json:"metrics"`
	Outcomes []Outcome `json:"outcomes"`
}

var ErrScenario = errors.New("invalid scenario")

func validate(s Scenario) error {
	if s.Duration <= 0 || s.Replicas < 1 || s.Clients < 1 || s.Limit < 1 {
		return fmt.Errorf("%w: duration, replicas, clients, and limit must be positive", ErrScenario)
	}
	if s.Policy != "token_bucket" && s.Policy != "sliding_window" {
		return fmt.Errorf("%w: policy must be token_bucket or sliding_window", ErrScenario)
	}
	if s.Coordination != "local" && s.Coordination != "periodic" && s.Coordination != "centralized" {
		return fmt.Errorf("%w: coordination must be local, periodic, or centralized", ErrScenario)
	}
	if s.Policy == "token_bucket" && (s.Capacity < 1 || s.Rate < 0) {
		return fmt.Errorf("%w: token bucket requires positive capacity and nonnegative rate", ErrScenario)
	}
	if s.Policy == "sliding_window" && s.Window < 1 {
		return fmt.Errorf("%w: sliding window requires positive window", ErrScenario)
	}
	if s.Coordination == "periodic" && s.SyncInterval < 1 {
		return fmt.Errorf("%w: periodic coordination requires positive sync_interval", ErrScenario)
	}
	for i, r := range s.Requests {
		if r.At < 0 || r.At >= s.Duration || r.Client == "" || r.Replica < 0 || r.Replica >= s.Replicas {
			return fmt.Errorf("%w: invalid request at index %d", ErrScenario, i)
		}
	}
	for _, f := range s.Faults {
		if f.From < 0 || f.To < f.From || f.Delay < 0 || f.Reorder < 0 {
			return fmt.Errorf("%w: invalid fault interval", ErrScenario)
		}
	}
	return nil
}

type event struct {
	at    int64
	order int
	req   Request
}

func Generate(s Scenario) []Request {
	r := rand.New(rand.NewSource(s.Seed))
	out := make([]Request, s.Arrivals)
	for i := range out {
		out[i] = Request{At: r.Int63n(s.Duration), Client: fmt.Sprintf("client-%d", r.Intn(s.Clients)), Replica: r.Intn(s.Replicas)}
	}
	return out
}
func Simulate(s Scenario) (Report, error) {
	if err := validate(s); err != nil {
		return Report{}, err
	}
	requests := s.Requests
	if len(requests) == 0 && s.Arrivals > 0 {
		requests = Generate(s)
	}
	for i := range requests {
		if requests[i].Replica >= s.Replicas {
			requests[i].Replica %= s.Replicas
		}
		if requests[i].Client == "" {
			requests[i].Client = fmt.Sprintf("client-%d", i%s.Clients)
		}
	}
	events := make([]event, len(requests))
	for i, r := range requests {
		events[i] = event{r.At, i, r}
	}
	sort.SliceStable(events, func(i, j int) bool {
		if events[i].at == events[j].at {
			return events[i].order < events[j].order
		}
		return events[i].at < events[j].at
	})
	out := make([]Outcome, 0, len(events))
	admittedByClient := map[string]int{}
	totalByClient := map[string]int{}
	localTokens := make([]float64, s.Replicas)
	for i := range localTokens {
		localTokens[i] = float64(s.Capacity)
	}
	lastRefill := make([]int64, s.Replicas)
	localWindows := make([][]int64, s.Replicas)
	globalTokens := float64(s.Capacity)
	globalLast := int64(0)
	globalWindow := []int64{}
	var lastSync int64
	messages, lost := 0, 0
	maxSkew := int64(0)
	totalAdmitted := 0
	maxAllowed := s.Limit
	if s.Policy == "token_bucket" {
		maxAllowed = s.Capacity
	}
	for _, ev := range events {
		r := ev.req
		totalByClient[r.Client]++
		admitted := false
		if s.Coordination == "periodic" && (messages == 0 || ev.at-lastSync >= s.SyncInterval) {
			messages += s.Replicas - 1
			for _, f := range s.Faults {
				if f.From <= ev.at && ev.at <= f.To {
					if f.Drop {
						lost += s.Replicas - 1
					}
					if f.Delay+f.Reorder > maxSkew {
						maxSkew = f.Delay + f.Reorder
					}
				}
			}
			lastSync = ev.at
		}
		if s.Coordination == "centralized" {
			if s.Policy == "token_bucket" {
				dt := ev.at - globalLast
				globalTokens = math.Min(float64(s.Capacity), globalTokens+float64(dt)*float64(s.Rate))
				globalLast = ev.at
				if globalTokens >= 1 {
					globalTokens--
					admitted = true
				}
			} else {
				globalWindow = prune(globalWindow, ev.at-s.Window)
				if len(globalWindow) < s.Limit {
					globalWindow = append(globalWindow, ev.at)
					admitted = true
				}
			}
		} else if s.Policy == "token_bucket" {
			i := r.Replica
			dt := ev.at - lastRefill[i]
			localTokens[i] = math.Min(float64(s.Capacity), localTokens[i]+float64(dt)*float64(s.Rate))
			lastRefill[i] = ev.at
			if localTokens[i] >= 1 {
				localTokens[i]--
				admitted = true
			}
		} else {
			i := r.Replica
			localWindows[i] = prune(localWindows[i], ev.at-s.Window)
			localLimit := s.Limit
			if s.Coordination == "local" {
				localLimit = s.Limit
			} else {
				localLimit = int(math.Ceil(float64(s.Limit) / float64(s.Replicas)))
			}
			if len(localWindows[i]) < localLimit {
				localWindows[i] = append(localWindows[i], ev.at)
				admitted = true
			}
		}
		if admitted {
			admittedByClient[r.Client]++
			totalAdmitted++
		}
		out = append(out, Outcome{At: ev.at, Client: r.Client, Replica: r.Replica, Admitted: admitted})
	}
	// Local coordination gives each replica the full configured budget. Periodic coordination uses
	// disjoint shares; dropped/delayed synchronization can expose additional stale allowance.
	// Overshoot is measured against one configured limiter's burst envelope, regardless
	// of the coordination scheme. Replica-local copies can therefore reveal amplification.
	overshoot := totalAdmitted - maxAllowed
	if overshoot < 0 {
		overshoot = 0
	}
	var sum, sq float64
	for client, n := range totalByClient {
		ratio := float64(admittedByClient[client]) / float64(n)
		sum += ratio
		sq += ratio * ratio
	}
	fair := 0.0
	if sq > 0 {
		fair = sum * sum / (float64(len(totalByClient)) * sq)
	}
	conv := int64(0)
	if s.Coordination == "periodic" {
		conv = lastSync + maxSkew
		if conv > s.Duration {
			conv = s.Duration
		}
	}
	return Report{Scenario: s, Metrics: Metrics{Requests: len(events), Admitted: totalAdmitted, AdmittedRate: float64(totalAdmitted) / float64(s.Duration), BurstOvershoot: overshoot, JainFairness: fair, ConvergenceTicks: conv, Messages: messages, LostMessages: lost}, Outcomes: out}, nil
}
func prune(in []int64, cutoff int64) []int64 {
	i := 0
	for i < len(in) && in[i] <= cutoff {
		i++
	}
	return append([]int64(nil), in[i:]...)
}
func DecodeJSON(data []byte) (Scenario, error) {
	var s Scenario
	err := json.Unmarshal(data, &s)
	return s, err
}
