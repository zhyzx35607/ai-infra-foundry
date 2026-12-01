// Package analyzer models bounded RPC retry schedules without making network calls.
package analyzer

import (
	"errors"
	"fmt"
	"math"
)

const ModelVersion = "v1"

// Policy uses nanoseconds throughout to keep JSON inputs deterministic and precise.
type Policy struct {
	Version        string  `json:"version"`
	Name           string  `json:"name,omitempty"`
	DeadlineNS     int64   `json:"deadline_ns"`
	AttemptTimeout int64   `json:"attempt_timeout_ns"`
	RetryBudget    int     `json:"retry_budget"`
	Backoff        Backoff `json:"backoff"`
}

type Backoff struct {
	InitialNS      int64   `json:"initial_ns"`
	Multiplier     float64 `json:"multiplier"`
	MaxNS          int64   `json:"max_ns"`
	JitterFraction float64 `json:"jitter_fraction"`
}

type Attempt struct {
	Number          int   `json:"number"`
	StartNS         int64 `json:"start_ns"`
	EndNS           int64 `json:"end_ns"`
	TimeoutNS       int64 `json:"timeout_ns"`
	BackoffBeforeNS int64 `json:"backoff_before_ns"`
	FitsDeadline    bool  `json:"fits_deadline"`
}

type Diagnostic struct {
	Code    string `json:"code"`
	Message string `json:"message"`
}

type Result struct {
	Version               string       `json:"version"`
	Name                  string       `json:"name,omitempty"`
	Attempts              []Attempt    `json:"attempts"`
	AttemptAmplification  float64      `json:"attempt_amplification"`
	WorstCaseCompletionNS int64        `json:"worst_case_completion_ns"`
	DeadlineExhausted     bool         `json:"deadline_exhausted"`
	Diagnostics           []Diagnostic `json:"diagnostics"`
}

func (p Policy) Validate() error {
	if p.Version != ModelVersion {
		return fmt.Errorf("unsupported version %q", p.Version)
	}
	if p.DeadlineNS <= 0 {
		return errors.New("deadline_ns must be positive")
	}
	if p.AttemptTimeout <= 0 {
		return errors.New("attempt_timeout_ns must be positive")
	}
	if p.RetryBudget < 0 {
		return errors.New("retry_budget must be nonnegative")
	}
	if p.Backoff.InitialNS < 0 || p.Backoff.MaxNS < 0 {
		return errors.New("backoff durations must be nonnegative")
	}
	if p.Backoff.Multiplier < 1 || math.IsNaN(p.Backoff.Multiplier) || math.IsInf(p.Backoff.Multiplier, 0) {
		return errors.New("backoff multiplier must be finite and at least 1")
	}
	if p.Backoff.JitterFraction < 0 || p.Backoff.JitterFraction > 1 || math.IsNaN(p.Backoff.JitterFraction) || math.IsInf(p.Backoff.JitterFraction, 0) {
		return errors.New("jitter_fraction must be between 0 and 1")
	}
	if p.Backoff.InitialNS > 0 && p.Backoff.MaxNS == 0 {
		return errors.New("max_ns must be positive when initial_ns is positive")
	}
	return nil
}
