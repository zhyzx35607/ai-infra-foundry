package sampler

import (
	"bufio"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"time"
)

// JSONLSpan is the documented standalone ingestion format. Timestamps use RFC3339Nano.
type JSONLSpan struct {
	TraceID      string            `json:"trace_id"`
	SpanID       string            `json:"span_id"`
	ParentSpanID string            `json:"parent_span_id,omitempty"`
	Start        time.Time         `json:"start"`
	End          time.Time         `json:"end"`
	Status       uint64            `json:"status"`
	Attributes   map[string]string `json:"attributes,omitempty"`
}

// ReadJSONL consumes validated records. The caller controls downstream handling,
// making the format useful for offline replay and seeded benchmarks.
func ReadJSONL(r io.Reader, visit func(JSONLSpan) error) error {
	sc := bufio.NewScanner(r)
	sc.Buffer(make([]byte, 4096), 1<<20)
	line := 0
	for sc.Scan() {
		line++
		var v JSONLSpan
		if err := json.Unmarshal(sc.Bytes(), &v); err != nil {
			return fmt.Errorf("line %d: %w", line, err)
		}
		if len(v.TraceID) != 32 {
			return fmt.Errorf("line %d: trace_id must be 32 hex characters", line)
		}
		if _, err := hex.DecodeString(v.TraceID); err != nil {
			return fmt.Errorf("line %d: invalid trace_id", line)
		}
		if len(v.SpanID) != 16 {
			return fmt.Errorf("line %d: span_id must be 16 hex characters", line)
		}
		if _, err := hex.DecodeString(v.SpanID); err != nil {
			return fmt.Errorf("line %d: invalid span_id", line)
		}
		if v.ParentSpanID != "" {
			if len(v.ParentSpanID) != 16 {
				return fmt.Errorf("line %d: parent_span_id must be 16 hex characters", line)
			}
			if _, err := hex.DecodeString(v.ParentSpanID); err != nil {
				return fmt.Errorf("line %d: invalid parent_span_id", line)
			}
		}
		if v.End.Before(v.Start) {
			return fmt.Errorf("line %d: end precedes start", line)
		}
		if visit != nil {
			if err := visit(v); err != nil {
				return err
			}
		}
	}
	return sc.Err()
}
