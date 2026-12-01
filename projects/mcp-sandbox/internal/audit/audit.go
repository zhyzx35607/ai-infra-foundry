package audit

import (
	"encoding/json"
	"io"
	"sync"
	"time"
)

type Event struct {
	Time       time.Time `json:"time"`
	Method     string    `json:"method"`
	Tool       string    `json:"tool,omitempty"`
	Allowed    bool      `json:"allowed"`
	Reason     string    `json:"reason"`
	Digest     string    `json:"digest,omitempty"`
	DurationMS int64     `json:"duration_ms,omitempty"`
}
type Logger struct {
	mu sync.Mutex
	w  io.Writer
}

func New(w io.Writer) *Logger { return &Logger{w: w} }
func (l *Logger) Write(e Event) error {
	if e.Time.IsZero() {
		e.Time = time.Now().UTC()
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	return json.NewEncoder(l.w).Encode(e)
}
