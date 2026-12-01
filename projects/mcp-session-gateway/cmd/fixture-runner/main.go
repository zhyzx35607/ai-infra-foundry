package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"

	gateway "github.com/zhyzx35607/ai-infra-foundry/projects/mcp-session-gateway"
)

type fixture struct {
	Name        string `json:"name"`
	EventBuffer int    `json:"event_buffer"`
	Steps       []step `json:"steps"`
}

type step struct {
	Op       string `json:"op"`
	Type     string `json:"type,omitempty"`
	Data     any    `json:"data,omitempty"`
	Cursor   uint64 `json:"cursor,omitempty"`
	Upstream string `json:"upstream,omitempty"`
	Method   string `json:"method,omitempty"`
	Params   any    `json:"params,omitempty"`
}

type output struct {
	Name   string        `json:"name"`
	Steps  []stepOutput  `json:"steps"`
	Events []eventOutput `json:"events,omitempty"`
}

type stepOutput struct {
	Op           string `json:"op"`
	Cursor       uint64 `json:"cursor,omitempty"`
	Gap          bool   `json:"gap,omitempty"`
	OldestCursor uint64 `json:"oldest_cursor,omitempty"`
	LatestCursor uint64 `json:"latest_cursor,omitempty"`
	Count        int    `json:"count,omitempty"`
	Acknowledged bool   `json:"acknowledged,omitempty"`
	Error        string `json:"error,omitempty"`
	Result       any    `json:"result,omitempty"`
}

type eventOutput struct {
	Cursor uint64 `json:"cursor"`
	Type   string `json:"type"`
	Data   any    `json:"data,omitempty"`
}

type testUpstream struct {
	mode    string
	started chan<- struct{}
}

func (u testUpstream) Call(ctx context.Context, request gateway.Request) (any, error) {
	switch u.mode {
	case "failure":
		return nil, errors.New("fixture upstream failure")
	case "cancel":
		close(u.started)
		<-ctx.Done()
		return nil, ctx.Err()
	default:
		return map[string]any{"method": request.Method, "params": request.Params}, nil
	}
}

func run(f fixture) (output, error) {
	if f.Name == "" {
		return output{}, errors.New("fixture name is required")
	}
	capacity := f.EventBuffer
	if capacity <= 0 {
		capacity = 2
	}
	manager := gateway.NewSessionManager(gateway.Limits{EventBuffer: capacity})
	session := manager.Create()
	out := output{Name: f.Name, Steps: make([]stepOutput, 0, len(f.Steps))}
	connected := true
	for _, action := range f.Steps {
		result := stepOutput{Op: action.Op}
		switch action.Op {
		case "publish":
			event, err := session.Publish(action.Type, action.Data)
			if err != nil {
				result.Error = err.Error()
			} else {
				result.Cursor = event.Cursor
			}
		case "disconnect":
			connected = false
		case "reconnect":
			connected = true
		case "ack":
			if err := session.Acknowledge(action.Cursor); err != nil {
				result.Error = err.Error()
			} else {
				result.Cursor = action.Cursor
				result.Acknowledged = true
			}
		case "resume":
			if !connected {
				result.Error = "disconnected"
				break
			}
			replay, err := session.Resume(action.Cursor)
			if err != nil {
				result.Error = err.Error()
				break
			}
			result.Gap = replay.Gap
			result.OldestCursor = replay.OldestCursor
			result.LatestCursor = replay.LatestCursor
			result.Count = len(replay.Events)
			for _, event := range replay.Events {
				out.Events = append(out.Events, eventOutput{Cursor: event.Cursor, Type: event.Type, Data: event.Data})
			}
		case "call":
			ctx := context.Background()
			upstream := testUpstream{mode: action.Upstream}
			var cancel context.CancelFunc
			var started chan struct{}
			var done chan callResult
			if action.Upstream == "cancel" {
				ctx, cancel = context.WithCancel(ctx)
				started = make(chan struct{})
				done = make(chan callResult, 1)
				upstream.started = started
				go func() {
					value, err := session.Call(ctx, upstream, action.Method, action.Params)
					done <- callResult{value: value, err: err}
				}()
				<-started
				cancel()
			}
			var value any
			var err error
			if done != nil {
				call := <-done
				value, err = call.value, call.err
			} else {
				value, err = session.Call(ctx, upstream, action.Method, action.Params)
			}
			if err != nil {
				result.Error = err.Error()
			} else {
				result.Result = value
			}
		default:
			return output{}, fmt.Errorf("%s: unsupported op %q", f.Name, action.Op)
		}
		out.Steps = append(out.Steps, result)
	}
	return out, nil
}

type callResult struct {
	value any
	err   error
}

func readFixtures(r io.Reader) ([]fixture, error) {
	scanner := bufio.NewScanner(r)
	scanner.Buffer(make([]byte, 4096), 4*1024*1024)
	var fixtures []fixture
	for line := 1; scanner.Scan(); line++ {
		if strings.TrimSpace(scanner.Text()) == "" {
			continue
		}
		var f fixture
		if err := json.Unmarshal(scanner.Bytes(), &f); err != nil {
			return nil, fmt.Errorf("line %d: %w", line, err)
		}
		fixtures = append(fixtures, f)
	}
	return fixtures, scanner.Err()
}

func main() {
	input := flag.String("input", "fixtures/scenarios.jsonl", "JSONL fixture file")
	flag.Parse()
	paths := flag.Args()
	if len(paths) == 0 {
		paths = []string{*input}
	}
	sort.Strings(paths)
	encoder := json.NewEncoder(os.Stdout)
	for _, path := range paths {
		files, err := filepath.Glob(path)
		if err != nil {
			fatal(err)
		}
		if len(files) == 0 {
			files = []string{path}
		}
		for _, file := range files {
			f, err := os.Open(file)
			if err != nil {
				fatal(err)
			}
			fixtures, readErr := readFixtures(f)
			closeErr := f.Close()
			if readErr != nil {
				fatal(fmt.Errorf("%s: %w", file, readErr))
			}
			if closeErr != nil {
				fatal(closeErr)
			}
			for _, item := range fixtures {
				result, err := run(item)
				if err != nil {
					fatal(err)
				}
				if err := encoder.Encode(result); err != nil {
					fatal(err)
				}
			}
		}
	}
}

func fatal(err error) {
	fmt.Fprintln(os.Stderr, err)
	os.Exit(1)
}
