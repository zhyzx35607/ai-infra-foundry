package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"strconv"
	"strings"
	"time"

	journal "github.com/zhyzx35607/ai-infra-foundry/projects/jsonl-transaction-engine"
)

func open(path, durability string, indexes string) (*journal.Store, error) {
	mode := journal.DurabilityBatch
	switch durability {
	case "none":
		mode = journal.DurabilityNone
	case "always":
		mode = journal.DurabilityAlways
	case "batch":
	default:
		return nil, fmt.Errorf("durability must be none, batch, or always")
	}
	fields := []string{}
	if indexes != "" {
		fields = strings.Split(indexes, ",")
	}
	return journal.Open(path, journal.Options{Durability: mode, IndexedFields: fields})
}
func main() {
	if len(os.Args) < 2 {
		usage()
		os.Exit(2)
	}
	var err error
	switch os.Args[1] {
	case "append":
		err = appendCmd(os.Args[2:])
	case "query":
		err = queryCmd(os.Args[2:])
	case "inspect":
		err = inspectCmd(os.Args[2:])
	case "recover":
		err = recoverCmd(os.Args[2:])
	case "benchmark":
		err = benchmarkCmd(os.Args[2:])
	default:
		usage()
		os.Exit(2)
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
func usage() {
	fmt.Fprintln(os.Stderr, "usage: journal {append|query|inspect|recover|benchmark} [flags]")
}
func appendCmd(args []string) error {
	f := flag.NewFlagSet("append", flag.ContinueOnError)
	path := f.String("file", "events.jsonl", "log file")
	dur := f.String("durability", "batch", "none, batch, always")
	fields := f.String("indexes", "", "comma-separated indexed field names")
	raw := f.String("json", "{}", "JSON object to append")
	if err := f.Parse(args); err != nil {
		return err
	}
	var item map[string]any
	if err := json.Unmarshal([]byte(*raw), &item); err != nil {
		return err
	}
	s, err := open(*path, *dur, *fields)
	if err != nil {
		return err
	}
	defer s.Close()
	records, err := s.Append(item)
	if err == nil {
		return json.NewEncoder(os.Stdout).Encode(records[0])
	}
	return err
}
func queryCmd(args []string) error {
	f := flag.NewFlagSet("query", flag.ContinueOnError)
	path := f.String("file", "events.jsonl", "log file")
	fields := f.String("indexes", "", "comma-separated indexed field names")
	field := f.String("field", "", "equality field")
	value := f.String("value", "", "JSON equality value")
	start := f.Uint64("from", 0, "inclusive sequence start")
	end := f.Uint64("to", ^uint64(0), "inclusive sequence end")
	if err := f.Parse(args); err != nil {
		return err
	}
	s, err := open(*path, "none", *fields)
	if err != nil {
		return err
	}
	defer s.Close()
	var out any
	if *field != "" {
		var v any
		if err = json.Unmarshal([]byte(*value), &v); err != nil {
			return err
		}
		out = s.Equal(*field, v)
	} else {
		out = s.Range(*start, *end)
	}
	return json.NewEncoder(os.Stdout).Encode(out)
}
func inspectCmd(args []string) error {
	f := flag.NewFlagSet("inspect", flag.ContinueOnError)
	path := f.String("file", "events.jsonl", "log file")
	fields := f.String("indexes", "", "comma-separated indexed field names")
	if err := f.Parse(args); err != nil {
		return err
	}
	s, err := open(*path, "none", *fields)
	if err != nil {
		return err
	}
	defer s.Close()
	n, tx, ix := s.Stats()
	st, err := os.Stat(*path)
	if err != nil {
		return err
	}
	return json.NewEncoder(os.Stdout).Encode(map[string]any{"records": n, "transactions": tx, "index_entries": ix, "bytes": st.Size()})
}
func recoverCmd(args []string) error {
	f := flag.NewFlagSet("recover", flag.ContinueOnError)
	path := f.String("file", "events.jsonl", "log file")
	fields := f.String("indexes", "", "comma-separated indexed field names")
	if err := f.Parse(args); err != nil {
		return err
	}
	start := time.Now()
	s, err := open(*path, "none", *fields)
	if err != nil {
		return err
	}
	defer s.Close()
	n, tx, ix := s.Stats()
	return json.NewEncoder(os.Stdout).Encode(map[string]any{"records": n, "transactions": tx, "index_entries": ix, "recovery_ms": time.Since(start).Milliseconds()})
}
func benchmarkCmd(args []string) error {
	f := flag.NewFlagSet("benchmark", flag.ContinueOnError)
	path := f.String("file", "", "optional log path (temporary file by default)")
	count := f.Int("records", 10000, "deterministic fixture size")
	if err := f.Parse(args); err != nil {
		return err
	}
	if *count < 1 {
		return fmt.Errorf("records must be positive")
	}
	file := *path
	if file == "" {
		tmp, err := os.CreateTemp("", "journal-bench-*.jsonl")
		if err != nil {
			return err
		}
		file = tmp.Name()
		tmp.Close()
		defer os.Remove(file)
	}
	os.Remove(file)
	s, err := open(file, "none", "group")
	if err != nil {
		return err
	}
	batch := make([]map[string]any, 0, 256)
	began := time.Now()
	for i := 0; i < *count; i++ {
		batch = append(batch, map[string]any{"group": i % 100, "value": strconv.Itoa(i)})
		if len(batch) == cap(batch) {
			if _, err = s.AppendBatch(batch); err != nil {
				return err
			}
			batch = batch[:0]
		}
	}
	if len(batch) > 0 {
		if _, err = s.AppendBatch(batch); err != nil {
			return err
		}
	}
	appendElapsed := time.Since(began)
	target := (*count / 2) % 100
	began = time.Now()
	indexed := s.Equal("group", target)
	indexedElapsed := time.Since(began)
	began = time.Now()
	scan := make([]journal.Record, 0)
	for _, r := range s.All() {
		if value, ok := r.Fields["group"].(int); ok && value == target {
			scan = append(scan, r)
		}
	}
	scanElapsed := time.Since(began)
	s.Close()
	began = time.Now()
	s, err = open(file, "none", "group")
	if err != nil {
		return err
	}
	recovery := time.Since(began)
	n, tx, ix := s.Stats()
	s.Close()
	st, err := os.Stat(file)
	if err != nil {
		return err
	}
	return json.NewEncoder(os.Stdout).Encode(map[string]any{"fixture_records": n, "transactions": tx, "append_records_per_second": float64(*count) / appendElapsed.Seconds(), "indexed_matches": len(indexed), "scan_matches": len(scan), "indexed_query_ns": indexedElapsed.Nanoseconds(), "full_scan_ns": scanElapsed.Nanoseconds(), "recovery_ms": recovery.Milliseconds(), "index_entries": ix, "index_bytes_estimate": ix * 32, "log_bytes": st.Size()})
}
