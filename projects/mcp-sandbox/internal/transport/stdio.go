// Package transport provides framing helpers for JSON-RPC stdio transports.
package transport

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
)

// ReadJSONLine reads one JSON-RPC message from newline-delimited stdio.
func ReadJSONLine(r *bufio.Reader, max int) (json.RawMessage, error) {
	if max <= 0 {
		max = 2 << 20
	}
	line, err := r.ReadBytes('\n')
	if err != nil && err != io.EOF {
		return nil, err
	}
	if len(line) == 0 && err == io.EOF {
		return nil, io.EOF
	}
	if len(line) > max {
		return nil, fmt.Errorf("stdio message exceeds %d bytes", max)
	}
	line = bytesTrimSpace(line)
	if !json.Valid(line) {
		return nil, fmt.Errorf("invalid JSON message")
	}
	return append(json.RawMessage(nil), line...), nil
}

// WriteJSONLine writes one compact JSON message followed by a newline.
func WriteJSONLine(w io.Writer, msg any) error {
	b, err := json.Marshal(msg)
	if err != nil {
		return err
	}
	if _, err = w.Write(append(b, '\n')); err != nil {
		return err
	}
	return nil
}
func bytesTrimSpace(b []byte) []byte {
	start, end := 0, len(b)
	for start < end && (b[start] == ' ' || b[start] == '\t' || b[start] == '\r' || b[start] == '\n') {
		start++
	}
	for end > start && (b[end-1] == ' ' || b[end-1] == '\t' || b[end-1] == '\r' || b[end-1] == '\n') {
		end--
	}
	return b[start:end]
}
