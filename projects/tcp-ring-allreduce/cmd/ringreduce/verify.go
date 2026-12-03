package main

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"math/rand"
	"net"
	"os"
	"os/exec"
	"strings"
	"time"
)

type verifySummary struct {
	AllCasesMatch         bool     `json:"all_cases_match"`
	Cases                 int      `json:"cases"`
	Ranks                 int      `json:"ranks"`
	Seed                  uint64   `json:"seed"`
	CaseLengths           []int    `json:"case_lengths"`
	TotalElements         uint64   `json:"total_elements"`
	TransferredBytes      uint64   `json:"transferred_bytes"`
	CollectiveElapsedMS   float64  `json:"collective_elapsed_ms"`
	ThroughputBytesPerSec float64  `json:"throughput_bytes_per_second"`
	MaxBufferBytes        uint64   `json:"max_buffer_bytes"`
	BufferLimitBytes      uint64   `json:"buffer_limit_bytes"`
	MaxFrameBytes         uint64   `json:"max_frame_bytes"`
	AbortTestPassed       bool     `json:"abort_test_passed"`
	AbortLatencyMS        *float64 `json:"abort_latency_ms,omitempty"`
	WallElapsedMS         float64  `json:"wall_elapsed_ms"`
}

type childProcess struct {
	rank   int
	cmd    *exec.Cmd
	stdout bytes.Buffer
	stderr bytes.Buffer
}

type processWait struct {
	child *childProcess
	err   error
}

func runVerify(args []string) error {
	flags := flag.NewFlagSet("verify", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	seedFlag := flags.Uint64("seed", 1, "deterministic case and tensor seed")
	ranksFlag := flags.Int("ranks", 4, "number of rank processes")
	casesFlag := flags.Int("cases", 100, "number of successful collectives to verify")
	failureFlag := flags.Bool("inject-peer-failure", false, "verify that a disconnected peer aborts the collective")
	timeoutFlag := flags.Duration("timeout", 15*time.Second, "deadline for each collective")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return fmt.Errorf("unexpected verify argument %q", flags.Arg(0))
	}
	ranks, cases, timeout := *ranksFlag, *casesFlag, *timeoutFlag
	if ranks < 1 || ranks > 256 {
		return errors.New("--ranks must be between 1 and 256")
	}
	if cases < 1 || cases > 100000 {
		return errors.New("--cases must be between 1 and 100000")
	}
	if timeout <= 0 {
		return errors.New("--timeout must be positive")
	}
	if *failureFlag && ranks < 2 {
		return errors.New("--inject-peer-failure requires at least two ranks")
	}
	executable, err := os.Executable()
	if err != nil {
		return fmt.Errorf("locate ringreduce executable: %w", err)
	}
	started := time.Now()
	rng := rand.New(rand.NewSource(int64(*seedFlag)))
	summary := verifySummary{
		AllCasesMatch: true,
		Cases:         cases,
		Ranks:         ranks,
		Seed:          *seedFlag,
		CaseLengths:   make([]int, 0, cases),
	}
	var collectiveElapsed time.Duration
	for caseIndex := 0; caseIndex < cases; caseIndex++ {
		length := chooseCaseLength(caseIndex, ranks, rng)
		results, elapsed, err := runRankGroup(executable, ranks, length, *seedFlag+uint64(caseIndex)*0x9e3779b97f4a7c15, uint64(caseIndex+1), timeout, false, false)
		if err != nil {
			return fmt.Errorf("case %d (length %d): %w", caseIndex, length, err)
		}
		collectiveElapsed += elapsed
		summary.CaseLengths = append(summary.CaseLengths, length)
		summary.TotalElements += uint64(length) * uint64(ranks)
		for _, result := range results {
			if result.Rank >= uint32(ranks) || !result.MatchesReference || result.ElementsChecked != length {
				return fmt.Errorf("case %d rank %d returned incomplete or mismatched output: %+v", caseIndex, result.Rank, result)
			}
			if result.MaxBufferBytes > result.BufferLimitBytes || (ranks > 1 && (result.BufferLimitBytes == 0 || result.TransferredBytes == 0)) {
				return fmt.Errorf("case %d rank %d reported invalid transport bounds or counters: %+v", caseIndex, result.Rank, result)
			}
			summary.TransferredBytes += result.TransferredBytes
			if result.MaxBufferBytes > summary.MaxBufferBytes {
				summary.MaxBufferBytes = result.MaxBufferBytes
			}
			if result.BufferLimitBytes > summary.BufferLimitBytes {
				summary.BufferLimitBytes = result.BufferLimitBytes
			}
			if result.MaxFrameBytes > summary.MaxFrameBytes {
				summary.MaxFrameBytes = result.MaxFrameBytes
			}
		}
	}
	summary.CollectiveElapsedMS = float64(collectiveElapsed) / float64(time.Millisecond)
	if collectiveElapsed > 0 {
		summary.ThroughputBytesPerSec = float64(summary.TransferredBytes) / collectiveElapsed.Seconds()
	}
	if *failureFlag {
		failureStarted := time.Now()
		_, _, err := runRankGroup(executable, ranks, ranks+1, *seedFlag^0xd1b54a32d192ed03, uint64(cases+1), timeout, true, true)
		latency := time.Since(failureStarted)
		if err != nil {
			return fmt.Errorf("injected peer failure did not abort all rank processes: %w", err)
		}
		summary.AbortTestPassed = true
		latencyMS := float64(latency) / float64(time.Millisecond)
		summary.AbortLatencyMS = &latencyMS
	}
	summary.WallElapsedMS = float64(time.Since(started)) / float64(time.Millisecond)
	return json.NewEncoder(os.Stdout).Encode(summary)
}

func chooseCaseLength(index, ranks int, rng *rand.Rand) int {
	switch index % 16 {
	case 0:
		return 0
	case 1:
		return rng.Intn(ranks)
	case 2:
		return ranks + 1
	case 3:
		return 2*ranks + 1
	case 4:
		return 4097 + rng.Intn(4096)
	default:
		return rng.Intn(ranks*16 + 257)
	}
}

func runRankGroup(executable string, ranks, length int, seed, collectiveID uint64, timeout time.Duration, injectFailure, expectFailure bool) ([]workerResult, time.Duration, error) {
	peers, err := reserveEndpoints(ranks)
	if err != nil {
		return nil, 0, err
	}
	ctx, cancel := context.WithTimeout(context.Background(), timeout)
	defer cancel()
	started := time.Now()
	children := make([]*childProcess, 0, ranks)
	for rank := 0; rank < ranks; rank++ {
		child := &childProcess{rank: rank}
		child.cmd = exec.CommandContext(ctx, executable, workerArguments(rank, ranks, length, peers, 1, collectiveID, seed, timeout, injectFailure && rank == ranks-1)...)
		child.cmd.Stdout = &child.stdout
		child.cmd.Stderr = &child.stderr
		if err := child.cmd.Start(); err != nil {
			cancel()
			stopChildren(children)
			return nil, time.Since(started), fmt.Errorf("start rank %d: %w", rank, err)
		}
		children = append(children, child)
	}
	waits := make(chan processWait, ranks)
	for _, child := range children {
		go func(child *childProcess) {
			waits <- processWait{child: child, err: child.cmd.Wait()}
		}(child)
	}
	completed := make(map[int]processWait, ranks)
	var firstFailure error
	deadline := ctx.Done()
	for len(completed) < ranks {
		select {
		case result := <-waits:
			completed[result.child.rank] = result
			if result.err != nil && firstFailure == nil && !expectFailure {
				firstFailure = result.err
				cancel()
			}
		case <-deadline:
			if firstFailure == nil {
				firstFailure = ctx.Err()
			}
			cancel()
			deadline = nil
		}
	}
	elapsed := time.Since(started)
	if firstFailure != nil {
		return nil, elapsed, describeChildFailure(firstFailure, completed, children)
	}
	if expectFailure {
		for _, child := range children {
			if completed[child.rank].err == nil {
				return nil, elapsed, fmt.Errorf("rank %d exited successfully after an injected peer disconnect", child.rank)
			}
		}
		return nil, elapsed, nil
	}
	results := make([]workerResult, ranks)
	for _, child := range children {
		var result workerResult
		if err := json.Unmarshal(child.stdout.Bytes(), &result); err != nil {
			return nil, elapsed, fmt.Errorf("rank %d produced invalid result JSON: %w; stderr: %s", child.rank, err, strings.TrimSpace(child.stderr.String()))
		}
		if result.Rank != uint32(child.rank) {
			return nil, elapsed, fmt.Errorf("rank %d reported rank identity %d", child.rank, result.Rank)
		}
		results[child.rank] = result
	}
	return results, elapsed, nil
}

func reserveEndpoints(count int) ([]string, error) {
	listeners := make([]net.Listener, 0, count)
	addresses := make([]string, 0, count)
	for i := 0; i < count; i++ {
		listener, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			for _, open := range listeners {
				_ = open.Close()
			}
			return nil, fmt.Errorf("reserve rank endpoint: %w", err)
		}
		listeners = append(listeners, listener)
		addresses = append(addresses, listener.Addr().String())
	}
	for _, listener := range listeners {
		if err := listener.Close(); err != nil {
			return nil, fmt.Errorf("release reserved endpoint: %w", err)
		}
	}
	return addresses, nil
}

func stopChildren(children []*childProcess) {
	for _, child := range children {
		if child.cmd.Process != nil {
			_ = child.cmd.Process.Kill()
		}
	}
	for _, child := range children {
		if child.cmd.Process != nil {
			_ = child.cmd.Wait()
		}
	}
}

func describeChildFailure(cause error, completed map[int]processWait, children []*childProcess) error {
	var details strings.Builder
	fmt.Fprintf(&details, "rank process group failed: %v", cause)
	for _, child := range children {
		if result, ok := completed[child.rank]; ok && result.err != nil {
			fmt.Fprintf(&details, "\nrank %d exit: %v", child.rank, result.err)
		}
		if stderr := strings.TrimSpace(child.stderr.String()); stderr != "" {
			fmt.Fprintf(&details, "\nrank %d stderr: %s", child.rank, stderr)
		}
	}
	return errors.New(details.String())
}
