package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"tcp-ring-allreduce/internal/ring"
)

type rankResult struct {
	Rank             uint32 `json:"rank"`
	MatchesReference bool   `json:"matches_reference"`
	TransferredBytes uint64 `json:"transferred_bytes"`
	MaxBufferBytes   uint64 `json:"max_buffer_bytes"`
	BufferLimitBytes uint64 `json:"buffer_limit_bytes"`
	MaxFrameBytes    uint64 `json:"max_frame_bytes"`
	ElementsChecked  int    `json:"elements_checked"`
}

type summary struct {
	AllRanksMatch    bool         `json:"all_ranks_match"`
	Length           int          `json:"length"`
	RankResults      []rankResult `json:"rank_results"`
	TransferredBytes uint64       `json:"transferred_bytes"`
	ElapsedMS        float64      `json:"elapsed_ms"`
	MaxBufferBytes   uint64       `json:"max_buffer_bytes"`
	BufferLimitBytes uint64       `json:"buffer_limit_bytes"`
	MaxFrameBytes    uint64       `json:"max_frame_bytes"`
}

type child struct {
	rank   int
	cmd    *exec.Cmd
	stdout bytes.Buffer
	stderr bytes.Buffer
}

type waitResult struct {
	child *child
	err   error
}

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "launcher:", err)
		os.Exit(1)
	}
}

func run() error {
	flags := flag.NewFlagSet("launcher", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	ranksFlag := flags.Int("ranks", 0, "number of rank processes")
	lengthFlag := flags.Int("length", -1, "vector length on every rank")
	seedFlag := flags.Uint64("seed", 0, "deterministic input seed")
	timeoutFlag := flags.Duration("timeout", 5*time.Second, "per-rank collective deadline")
	chunkFlag := flags.Int("chunk-elements", ring.DefaultChunkElements, "maximum FP32 values per network frame")
	failFlag := flags.Bool("inject-rank-failure", false, "terminate one rank during setup")
	corruptFlag := flags.Bool("inject-corrupt-frame", false, "corrupt one frame checksum")
	if err := flags.Parse(os.Args[1:]); err != nil {
		return err
	}
	ranks, length, timeout, chunkElements := *ranksFlag, *lengthFlag, *timeoutFlag, *chunkFlag
	if ranks < 1 || ranks > 256 {
		return errors.New("--ranks must be between 1 and 256")
	}
	if length < 0 {
		return errors.New("--length must be nonnegative")
	}
	if timeout <= 0 {
		return errors.New("--timeout must be positive")
	}
	if chunkElements <= 0 {
		return errors.New("--chunk-elements must be positive")
	}
	if *failFlag && ranks < 2 {
		return errors.New("rank failure injection requires at least two ranks")
	}
	projectDir, err := os.Getwd()
	if err != nil {
		return err
	}
	if _, err := os.Stat(filepath.Join(projectDir, "go.mod")); err != nil {
		return fmt.Errorf("run launcher from the tcp-ring-allreduce module directory: %w", err)
	}
	tempDir, err := os.MkdirTemp(projectDir, ".tcp-ring-launch-")
	if err != nil {
		return fmt.Errorf("create temporary rank build directory: %w", err)
	}
	defer os.RemoveAll(tempDir)
	rankBinary := filepath.Join(tempDir, "rank")
	build := exec.Command("go", "build", "-o", rankBinary, "./cmd/rank")
	build.Dir = projectDir
	buildOutput, err := build.CombinedOutput()
	if err != nil {
		return fmt.Errorf("build rank CLI: %w: %s", err, strings.TrimSpace(string(buildOutput)))
	}
	peers, err := reserveEndpoints(ranks)
	if err != nil {
		return err
	}
	runID, err := randomRunID()
	if err != nil {
		return fmt.Errorf("create run identity: %w", err)
	}
	peerList := strings.Join(peers, ",")
	ctx, cancel := context.WithTimeout(context.Background(), timeout+2*time.Second)
	defer cancel()
	started := time.Now()
	children := make([]*child, 0, ranks)
	for rank := 0; rank < ranks; rank++ {
		args := []string{
			"--rank", strconv.Itoa(rank),
			"--ranks", strconv.Itoa(ranks),
			"--listen", peers[rank],
			"--peers", peerList,
			"--run-id", runID,
			"--length", strconv.Itoa(length),
			"--seed", strconv.FormatUint(*seedFlag, 10),
			"--timeout", timeout.String(),
			"--chunk-elements", strconv.Itoa(chunkElements),
		}
		if *failFlag && rank == ranks-1 {
			args = append(args, "--inject-failure")
		}
		if *corruptFlag && rank == 0 {
			args = append(args, "--inject-corrupt-frame")
		}
		c := &child{rank: rank}
		c.cmd = exec.CommandContext(ctx, rankBinary, args...)
		c.cmd.Dir = projectDir
		c.cmd.Stdout = &c.stdout
		c.cmd.Stderr = &c.stderr
		if err := c.cmd.Start(); err != nil {
			terminate(children)
			return fmt.Errorf("start rank %d: %w", rank, err)
		}
		children = append(children, c)
	}
	waits := make(chan waitResult, ranks)
	for _, c := range children {
		go func(c *child) { waits <- waitResult{child: c, err: c.cmd.Wait()} }(c)
	}
	completed := make(map[int]waitResult, ranks)
	var firstFailure error
	for len(completed) < ranks {
		select {
		case result := <-waits:
			completed[result.child.rank] = result
			if result.err != nil && firstFailure == nil {
				firstFailure = result.err
			}
		case <-ctx.Done():
			if firstFailure == nil {
				firstFailure = ctx.Err()
				terminate(children)
			}
		}
	}
	if firstFailure != nil {
		return childFailure(firstFailure, completed, children)
	}
	results := make([]rankResult, ranks)
	for _, c := range children {
		waited := completed[c.rank]
		if waited.err != nil {
			return childFailure(waited.err, completed, children)
		}
		var result rankResult
		if err := json.Unmarshal(c.stdout.Bytes(), &result); err != nil {
			return fmt.Errorf("rank %d produced invalid result JSON: %w; stderr: %s", c.rank, err, strings.TrimSpace(c.stderr.String()))
		}
		if int(result.Rank) != c.rank || !result.MatchesReference || result.ElementsChecked != length {
			return fmt.Errorf("rank %d reported incomplete/reference-mismatched result: %+v", c.rank, result)
		}
		results[c.rank] = result
	}
	s := summary{AllRanksMatch: true, Length: length, RankResults: results, ElapsedMS: float64(time.Since(started).Microseconds()) / 1000}
	for _, result := range results {
		s.TransferredBytes += result.TransferredBytes
		if result.MaxBufferBytes > s.MaxBufferBytes {
			s.MaxBufferBytes = result.MaxBufferBytes
		}
		if result.BufferLimitBytes > s.BufferLimitBytes {
			s.BufferLimitBytes = result.BufferLimitBytes
		}
		if result.MaxFrameBytes > s.MaxFrameBytes {
			s.MaxFrameBytes = result.MaxFrameBytes
		}
	}
	return json.NewEncoder(os.Stdout).Encode(s)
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

func randomRunID() (string, error) {
	var value [8]byte
	if _, err := rand.Read(value[:]); err != nil {
		return "", err
	}
	return hex.EncodeToString(value[:]), nil
}

func terminate(children []*child) {
	for _, c := range children {
		if c.cmd.Process != nil {
			_ = c.cmd.Process.Kill()
		}
	}
}

func childFailure(cause error, completed map[int]waitResult, children []*child) error {
	var details strings.Builder
	fmt.Fprintf(&details, "rank process failed: %v", cause)
	for _, c := range children {
		if result, ok := completed[c.rank]; ok && result.err != nil {
			fmt.Fprintf(&details, "\nrank %d exit: %v", c.rank, result.err)
		}
		if stderr := strings.TrimSpace(c.stderr.String()); stderr != "" {
			fmt.Fprintf(&details, "\nrank %d stderr: %s", c.rank, stderr)
		}
	}
	return errors.New(details.String())
}
