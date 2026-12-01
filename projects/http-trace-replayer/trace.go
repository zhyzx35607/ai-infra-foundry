package replay

import (
	"bufio"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"strings"
	"time"
)

const TraceVersion = 1
const DefaultMaxBodyBytes int64 = 1 << 20

var sensitiveHeaders = map[string]bool{"authorization": true, "proxy-authorization": true, "cookie": true, "set-cookie": true, "x-api-key": true}

// Request is one ordered trace event. Body is base64 encoded to preserve arbitrary bytes.
type Request struct {
	Version int           `json:"version"`
	ID      string        `json:"id"`
	Offset  time.Duration `json:"offset_ns"`
	Method  string        `json:"method"`
	Path    string        `json:"path"`
	Headers http.Header   `json:"headers,omitempty"`
	Body    string        `json:"body_base64,omitempty"`
}

func (r Request) body() ([]byte, error) {
	if r.Body == "" {
		return nil, nil
	}
	b, err := base64.StdEncoding.DecodeString(r.Body)
	return b, err
}

func WriteTrace(w io.Writer, requests []Request, maxBodyBytes int64) error {
	if maxBodyBytes <= 0 {
		maxBodyBytes = DefaultMaxBodyBytes
	}
	enc := json.NewEncoder(w)
	for i, req := range requests {
		if req.Version == 0 {
			req.Version = TraceVersion
		}
		if req.Version != TraceVersion {
			return fmt.Errorf("request %d: unsupported version %d", i, req.Version)
		}
		if req.Offset < 0 || (i > 0 && req.Offset < requests[i-1].Offset) {
			return fmt.Errorf("request %d: offsets must be non-negative and ordered", i)
		}
		body, err := req.body()
		if err != nil {
			return fmt.Errorf("request %d: invalid body: %w", i, err)
		}
		if int64(len(body)) > maxBodyBytes {
			return fmt.Errorf("request %d: body exceeds %d bytes", i, maxBodyBytes)
		}
		req.Headers = redact(req.Headers)
		if err := enc.Encode(req); err != nil {
			return err
		}
	}
	return nil
}

func ReadTrace(r io.Reader, maxBodyBytes int64) ([]Request, error) {
	if maxBodyBytes <= 0 {
		maxBodyBytes = DefaultMaxBodyBytes
	}
	s := bufio.NewScanner(r)
	s.Buffer(make([]byte, 4096), int(maxBodyBytes*2+1<<20))
	var out []Request
	for s.Scan() {
		line := bytes.TrimSpace(s.Bytes())
		if len(line) == 0 {
			continue
		}
		var req Request
		dec := json.NewDecoder(bytes.NewReader(line))
		dec.DisallowUnknownFields()
		if err := dec.Decode(&req); err != nil {
			return nil, fmt.Errorf("line %d: %w", len(out)+1, err)
		}
		if req.Version != TraceVersion {
			return nil, fmt.Errorf("line %d: unsupported trace version %d", len(out)+1, req.Version)
		}
		if req.Offset < 0 || (len(out) > 0 && req.Offset < out[len(out)-1].Offset) {
			return nil, fmt.Errorf("line %d: offsets must be non-negative and ordered", len(out)+1)
		}
		if req.Method == "" {
			return nil, fmt.Errorf("line %d: method is required", len(out)+1)
		}
		if req.Path == "" || !strings.HasPrefix(req.Path, "/") {
			return nil, fmt.Errorf("line %d: path must begin with /", len(out)+1)
		}
		body, err := req.body()
		if err != nil {
			return nil, fmt.Errorf("line %d: invalid base64 body: %w", len(out)+1, err)
		}
		if int64(len(body)) > maxBodyBytes {
			return nil, fmt.Errorf("line %d: body exceeds %d bytes", len(out)+1, maxBodyBytes)
		}
		req.Headers = cloneHeader(req.Headers)
		out = append(out, req)
	}
	if err := s.Err(); err != nil {
		return nil, err
	}
	if len(out) == 0 {
		return nil, errors.New("trace is empty")
	}
	return out, nil
}

func LoadTrace(path string, maxBodyBytes int64) ([]Request, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	return ReadTrace(f, maxBodyBytes)
}
func redact(h http.Header) http.Header {
	out := cloneHeader(h)
	for k := range out {
		if sensitiveHeaders[strings.ToLower(k)] {
			out[k] = []string{"[REDACTED]"}
		}
	}
	return out
}
func cloneHeader(h http.Header) http.Header {
	if h == nil {
		return make(http.Header)
	}
	out := make(http.Header, len(h))
	for k, v := range h {
		out[k] = append([]string(nil), v...)
	}
	return out
}

// ReadEvents accepts versioned request rows and optional expected-response metadata.
func ReadEvents(r io.Reader, maxBodyBytes int64) ([]Event, error) {
	if maxBodyBytes <= 0 {
		maxBodyBytes = DefaultMaxBodyBytes
	}
	s := bufio.NewScanner(r)
	s.Buffer(make([]byte, 4096), int(maxBodyBytes*2+1<<20))
	var events []Event
	for s.Scan() {
		line := bytes.TrimSpace(s.Bytes())
		if len(line) == 0 {
			continue
		}
		var ev Event
		if err := json.Unmarshal(line, &ev); err == nil && ev.Request.Version != 0 {
			if ev.Request.Version != TraceVersion {
				return nil, fmt.Errorf("line %d: unsupported version", len(events)+1)
			}
			events = append(events, ev)
			continue
		}
		var req Request
		if err := json.Unmarshal(line, &req); err != nil {
			return nil, fmt.Errorf("line %d: %w", len(events)+1, err)
		}
		events = append(events, Event{Request: req})
	}
	if err := s.Err(); err != nil {
		return nil, err
	}
	if len(events) == 0 {
		return nil, errors.New("trace is empty")
	}
	for i, ev := range events {
		req := ev.Request
		if req.Version != TraceVersion {
			return nil, fmt.Errorf("line %d: unsupported version %d", i+1, req.Version)
		}
		if req.Offset < 0 || (i > 0 && req.Offset < events[i-1].Request.Offset) {
			return nil, fmt.Errorf("line %d: offsets must be ordered", i+1)
		}
		if req.Method == "" || !strings.HasPrefix(req.Path, "/") {
			return nil, fmt.Errorf("line %d: method and absolute path are required", i+1)
		}
		b, err := req.body()
		if err != nil {
			return nil, fmt.Errorf("line %d: %w", i+1, err)
		}
		if int64(len(b)) > maxBodyBytes {
			return nil, fmt.Errorf("line %d: body exceeds limit", i+1)
		}
	}
	return events, nil
}
