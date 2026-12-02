package main

import (
	"bufio"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"strconv"
	"strings"
	"time"

	gcra "distributed-gcra-limiter"
)

type event struct {
	Version int    `json:"version"`
	Key     string `json:"key"`
	Time    string `json:"timestamp"`
	Cost    int64  `json:"cost,omitempty"`
}

type output struct {
	Version     int           `json:"version"`
	Policy      string        `json:"policy"`
	Key         string        `json:"key"`
	Timestamp   string        `json:"timestamp"`
	Allowed     bool          `json:"allowed"`
	RetryAfter  time.Duration `json:"retry_after_ns"`
	Entries     int           `json:"entries"`
	Capacity    int           `json:"capacity"`
	Evictions   uint64        `json:"evictions"`
	Expirations uint64        `json:"expirations"`
}

type namedPolicy struct {
	name   string
	policy gcra.Policy
}

func main() {
	if err := run(os.Args[1:], os.Stdin, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
}

func run(args []string, input io.Reader, outputWriter io.Writer) error {
	flags := flag.NewFlagSet("gcra-replay", flag.ContinueOnError)
	flags.SetOutput(io.Discard)
	capacity := flags.Int("capacity", 10000, "maximum keys retained in memory")
	ttl := flags.Duration("ttl", time.Hour, "idle state lifetime")
	var definitions stringList
	flags.Var(&definitions, "policy", "policy NAME:RATE_PER_SECOND:BURST, repeat for comparison")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if *capacity < 1 || *ttl <= 0 {
		return errors.New("capacity and ttl must be positive")
	}
	policies, err := parsePolicies(definitions)
	if err != nil {
		return err
	}
	if len(policies) == 0 {
		return errors.New("at least one --policy NAME:RATE_PER_SECOND:BURST is required")
	}
	w := bufio.NewWriter(outputWriter)
	defer w.Flush()
	enc := json.NewEncoder(w)
	stores := make([]gcra.Store, len(policies))
	for i := range policies {
		stores[i] = gcra.NewMemoryStore(*capacity, *ttl)
	}
	scanner := bufio.NewScanner(input)
	scanner.Buffer(make([]byte, 4096), 4*1024*1024)
	line := 0
	for scanner.Scan() {
		line++
		var e event
		if err := json.Unmarshal(scanner.Bytes(), &e); err != nil {
			return fmt.Errorf("line %d: %w", line, err)
		}
		if e.Version != 1 || e.Key == "" || e.Time == "" {
			return fmt.Errorf("line %d: expected version 1, non-empty key and timestamp", line)
		}
		now, err := time.Parse(time.RFC3339Nano, e.Time)
		if err != nil {
			return fmt.Errorf("line %d: invalid timestamp: %w", line, err)
		}
		cost := e.Cost
		if cost == 0 {
			cost = 1
		}
		for i, p := range policies {
			state, ok := stores[i].Get(e.Key, now)
			if !ok {
				state = gcra.State{}
			}
			decision, err := gcra.Evaluate(p.policy, state, now, cost)
			if err != nil {
				return fmt.Errorf("line %d policy %s: %w", line, p.name, err)
			}
			if decision.Allowed {
				stores[i].Set(e.Key, decision.State, now)
			}
			stats := stores[i].Stats()
			if err := enc.Encode(output{Version: 1, Policy: p.name, Key: e.Key, Timestamp: now.UTC().Format(time.RFC3339Nano), Allowed: decision.Allowed, RetryAfter: decision.RetryAfter, Entries: stats.Entries, Capacity: stats.Capacity, Evictions: stats.Evictions, Expirations: stats.Expirations}); err != nil {
				return err
			}
		}
	}
	if err := scanner.Err(); err != nil {
		return err
	}
	return w.Flush()
}

type stringList []string

func (s *stringList) String() string { return strings.Join(*s, ",") }
func (s *stringList) Set(value string) error {
	*s = append(*s, value)
	return nil
}

func parsePolicies(defs []string) ([]namedPolicy, error) {
	policies := make([]namedPolicy, 0, len(defs))
	seen := make(map[string]bool)
	for _, def := range defs {
		parts := strings.Split(def, ":")
		if len(parts) != 3 || parts[0] == "" {
			return nil, fmt.Errorf("invalid policy %q, expected NAME:RATE_PER_SECOND:BURST", def)
		}
		rate, err := strconv.ParseInt(parts[1], 10, 64)
		if err != nil {
			return nil, fmt.Errorf("invalid rate in policy %q", def)
		}
		burst, err := strconv.ParseInt(parts[2], 10, 64)
		if err != nil {
			return nil, fmt.Errorf("invalid burst in policy %q", def)
		}
		if rate <= 0 || rate > int64(time.Second) || burst <= 0 {
			return nil, fmt.Errorf("policy %q requires a rate from 1 to 1000000000 and a positive burst", parts[0])
		}
		if seen[parts[0]] {
			return nil, fmt.Errorf("duplicate policy name %q", parts[0])
		}
		seen[parts[0]] = true
		policies = append(policies, namedPolicy{name: parts[0], policy: gcra.Policy{RatePerSecond: rate, Burst: burst}})
	}
	return policies, nil
}
