package auditor

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"sort"
	"strings"
)

// Limits bounds both input consumption and JSON record complexity.
type Limits struct {
	MaxLogBytes      int64 `json:"max_log_bytes"`
	MaxSnapshotBytes int64 `json:"max_snapshot_bytes"`
	MaxLineBytes     int   `json:"max_line_bytes"`
	MaxRecords       int   `json:"max_records"`
}

func DefaultLimits() Limits {
	return Limits{MaxLogBytes: 64 << 20, MaxSnapshotBytes: 1 << 20, MaxLineBytes: 1 << 20, MaxRecords: 1_000_000}
}

// Record is one committed or uncommitted replicated-log entry.
type Record struct {
	Index uint64 `json:"index"`
	Term  uint64 `json:"term"`
	Type  string `json:"type,omitempty"`
}

// Snapshot records the last included Raft index and term.
type Snapshot struct {
	LastIncludedIndex uint64 `json:"last_included_index"`
	LastIncludedTerm  uint64 `json:"last_included_term"`
	CommitIndex       uint64 `json:"commit_index"`
}

// Node describes the artifacts loaded for one node. Source fields are paths used in diagnostics.
type Node struct {
	ID             string    `json:"id"`
	Snapshot       *Snapshot `json:"snapshot,omitempty"`
	SnapshotSource string    `json:"snapshot_source,omitempty"`
	Records        []Record  `json:"records"`
	LogSource      string    `json:"log_source,omitempty"`
}

// Diagnostic is stable, machine-readable evidence of one consistency issue.
type Diagnostic struct {
	Code     string   `json:"code"`
	Severity string   `json:"severity"`
	Node     string   `json:"node,omitempty"`
	Index    uint64   `json:"index,omitempty"`
	Message  string   `json:"message"`
	Sources  []string `json:"sources,omitempty"`
}
type Report struct {
	Nodes       []string     `json:"nodes"`
	Diagnostics []Diagnostic `json:"diagnostics"`
	OK          bool         `json:"ok"`
}

// ValidationError identifies malformed input and its location.
type ValidationError struct {
	Source  string `json:"source"`
	Line    int    `json:"line,omitempty"`
	Field   string `json:"field,omitempty"`
	Problem string `json:"problem"`
}

func (e *ValidationError) Error() string {
	if e.Line > 0 {
		return fmt.Sprintf("%s:%d: %s: %s", e.Source, e.Line, e.Field, e.Problem)
	}
	if e.Field != "" {
		return fmt.Sprintf("%s: %s: %s", e.Source, e.Field, e.Problem)
	}
	return e.Source + ": " + e.Problem
}

func decodeObject(data []byte, dst any, source string, line int) error {
	dec := json.NewDecoder(bytes.NewReader(data))
	dec.DisallowUnknownFields()
	if err := dec.Decode(dst); err != nil {
		return &ValidationError{Source: source, Line: line, Problem: err.Error()}
	}
	var extra any
	if err := dec.Decode(&extra); err != io.EOF {
		return &ValidationError{Source: source, Line: line, Problem: "multiple JSON values"}
	}
	return nil
}

func ParseSnapshot(r io.Reader, source string, limits Limits) (*Snapshot, error) {
	data, err := io.ReadAll(io.LimitReader(r, limits.MaxSnapshotBytes+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > limits.MaxSnapshotBytes {
		return nil, &ValidationError{Source: source, Problem: "snapshot exceeds byte limit"}
	}
	var s Snapshot
	if err = decodeObject(data, &s, source, 0); err != nil {
		return nil, err
	}
	if s.LastIncludedIndex == 0 && s.LastIncludedTerm != 0 {
		return nil, &ValidationError{Source: source, Field: "last_included_term", Problem: "must be zero when snapshot index is zero"}
	}
	if s.CommitIndex < s.LastIncludedIndex {
		return nil, &ValidationError{Source: source, Field: "commit_index", Problem: "precedes snapshot index"}
	}
	return &s, nil
}

func ParseLog(r io.Reader, source string, limits Limits) ([]Record, error) {
	br := bufio.NewReaderSize(io.LimitReader(r, limits.MaxLogBytes+1), min(limits.MaxLineBytes, 64<<10))
	records := make([]Record, 0)
	var total int64
	line := 0
	for {
		b, err := br.ReadBytes('\n')
		if len(b) > 0 {
			line++
			total += int64(len(b))
			if total > limits.MaxLogBytes {
				return nil, &ValidationError{Source: source, Line: line, Problem: "log exceeds byte limit"}
			}
			if len(b) > limits.MaxLineBytes {
				return nil, &ValidationError{Source: source, Line: line, Problem: "line exceeds byte limit"}
			}
			b = bytes.TrimSpace(b)
			if len(b) > 0 {
				if len(records) >= limits.MaxRecords {
					return nil, &ValidationError{Source: source, Line: line, Problem: "record count exceeds limit"}
				}
				var rec Record
				if e := decodeObject(b, &rec, source, line); e != nil {
					return nil, e
				}
				if rec.Index == 0 {
					return nil, &ValidationError{Source: source, Line: line, Field: "index", Problem: "must be positive"}
				}
				if rec.Term == 0 {
					return nil, &ValidationError{Source: source, Line: line, Field: "term", Problem: "must be positive"}
				}
				records = append(records, rec)
			}
		}
		if err == io.EOF {
			break
		}
		if err != nil {
			return nil, err
		}
	}
	if total > limits.MaxLogBytes {
		return nil, &ValidationError{Source: source, Problem: "log exceeds byte limit"}
	}
	return records, nil
}

func Audit(nodes []Node) Report {
	report := Report{Diagnostics: []Diagnostic{}, Nodes: make([]string, 0, len(nodes))}
	sorted := append([]Node(nil), nodes...)
	sort.Slice(sorted, func(i, j int) bool { return sorted[i].ID < sorted[j].ID })
	for _, n := range sorted {
		report.Nodes = append(report.Nodes, n.ID)
		seen := map[uint64]bool{}
		prevIndex, prevTerm := uint64(0), uint64(0)
		if n.Snapshot != nil {
			s := n.Snapshot
			if s.CommitIndex < s.LastIncludedIndex {
				report.Diagnostics = append(report.Diagnostics, diag("invalid_commit_bounds", "error", n.ID, s.LastIncludedIndex, "commit index precedes snapshot index", n.SnapshotSource))
			}
			if s.LastIncludedIndex > 0 {
				prevIndex = s.LastIncludedIndex
				prevTerm = s.LastIncludedTerm
			}
		}
		for i, r := range n.Records {
			src := fmt.Sprintf("%s:%d", n.LogSource, i+1)
			if seen[r.Index] {
				report.Diagnostics = append(report.Diagnostics, diag("duplicate_index", "error", n.ID, r.Index, "log index appears more than once", src))
			}
			seen[r.Index] = true
			if prevIndex == 0 && n.Snapshot == nil && r.Index != 1 {
				report.Diagnostics = append(report.Diagnostics, diag("index_discontinuity", "error", n.ID, r.Index, "expected index 1", src))
			} else if prevIndex > 0 && r.Index <= prevIndex {
				report.Diagnostics = append(report.Diagnostics, diag("snapshot_log_overlap", "error", n.ID, r.Index, "log record does not follow snapshot index", src, n.SnapshotSource))
			} else if prevIndex > 0 && r.Index != prevIndex+1 {
				report.Diagnostics = append(report.Diagnostics, diag("index_discontinuity", "error", n.ID, r.Index, fmt.Sprintf("expected index %d", prevIndex+1), src))
			}
			if prevTerm > 0 && r.Term < prevTerm {
				report.Diagnostics = append(report.Diagnostics, diag("term_regression", "error", n.ID, r.Index, fmt.Sprintf("term %d is lower than preceding term %d", r.Term, prevTerm), src))
			}
			prevIndex = r.Index
			prevTerm = r.Term
		}
		commit := uint64(0)
		if n.Snapshot != nil {
			commit = n.Snapshot.CommitIndex
		}
		if prevIndex < commit {
			report.Diagnostics = append(report.Diagnostics, diag("invalid_commit_bounds", "error", n.ID, commit, "commit index exceeds available log and snapshot", n.LogSource, n.SnapshotSource))
		}
	}
	// Compare each index that is committed by every node that has reached it.
	if len(sorted) > 1 {
		maxCommit := uint64(^uint64(0))
		for _, n := range sorted {
			c := uint64(0)
			if n.Snapshot != nil {
				c = n.Snapshot.CommitIndex
			}
			if c < maxCommit {
				maxCommit = c
			}
		}
		for idx := uint64(1); idx <= maxCommit; idx++ {
			var expected *Record
			var expectedNode Node
			for _, n := range sorted {
				rec, ok := recordAt(n, idx)
				if !ok {
					continue
				}
				if expected == nil {
					copy := rec
					expected = &copy
					expectedNode = n
					continue
				}
				if rec.Term != expected.Term || rec.Type != expected.Type {
					report.Diagnostics = append(report.Diagnostics, Diagnostic{Code: "committed_prefix_conflict", Severity: "error", Index: idx, Message: fmt.Sprintf("committed record differs between %s and %s", expectedNode.ID, n.ID), Sources: []string{sourceAt(expectedNode, idx), sourceAt(n, idx)}})
					break
				}
			}
		}
	}
	sort.Slice(report.Diagnostics, func(i, j int) bool {
		a, b := report.Diagnostics[i], report.Diagnostics[j]
		if a.Code != b.Code {
			return a.Code < b.Code
		}
		if a.Node != b.Node {
			return a.Node < b.Node
		}
		if a.Index != b.Index {
			return a.Index < b.Index
		}
		return strings.Join(a.Sources, "\x00") < strings.Join(b.Sources, "\x00")
	})
	report.OK = len(report.Diagnostics) == 0
	return report
}
func recordAt(n Node, idx uint64) (Record, bool) {
	if n.Snapshot != nil && idx == n.Snapshot.LastIncludedIndex {
		return Record{Index: idx, Term: n.Snapshot.LastIncludedTerm}, true
	}
	for _, r := range n.Records {
		if r.Index == idx {
			return r, true
		}
	}
	return Record{}, false
}
func sourceAt(n Node, idx uint64) string {
	if n.Snapshot != nil && idx == n.Snapshot.LastIncludedIndex {
		return n.SnapshotSource
	}
	for i, r := range n.Records {
		if r.Index == idx {
			return fmt.Sprintf("%s:%d", n.LogSource, i+1)
		}
	}
	return n.LogSource
}
func diag(code, severity, node string, index uint64, message string, sources ...string) Diagnostic {
	return Diagnostic{Code: code, Severity: severity, Node: node, Index: index, Message: message, Sources: sources}
}

var ErrInvalidInput = errors.New("invalid input")
