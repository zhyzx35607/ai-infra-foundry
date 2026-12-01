package simulator

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
)

type Record struct {
	Policy  *Policy  `json:"policy,omitempty"`
	Request *Request `json:"request,omitempty"`
}

// ReadJSONL accepts one policy record followed by any number of request records.
func ReadJSONL(r io.Reader) (Policy, []Request, error) {
	scanner := bufio.NewScanner(r)
	scanner.Buffer(make([]byte, 4096), 4<<20)
	var policy Policy
	havePolicy := false
	requests := []Request{}
	line := 0
	for scanner.Scan() {
		line++
		if len(scanner.Bytes()) == 0 {
			continue
		}
		var rec Record
		if err := json.Unmarshal(scanner.Bytes(), &rec); err != nil {
			return Policy{}, nil, fmt.Errorf("line %d: %w", line, err)
		}
		if (rec.Policy == nil) == (rec.Request == nil) {
			return Policy{}, nil, fmt.Errorf("line %d: specify exactly one of policy or request", line)
		}
		if rec.Policy != nil {
			if havePolicy {
				return Policy{}, nil, fmt.Errorf("line %d: duplicate policy", line)
			}
			policy = *rec.Policy
			havePolicy = true
		} else {
			requests = append(requests, *rec.Request)
		}
	}
	if err := scanner.Err(); err != nil {
		return Policy{}, nil, err
	}
	if !havePolicy {
		return Policy{}, nil, fmt.Errorf("missing policy record")
	}
	return policy, requests, nil
}

// WriteJSON encodes a simulation result as one JSON document.
func WriteJSON(w io.Writer, result Result) error {
	enc := json.NewEncoder(w)
	enc.SetIndent("", "  ")
	return enc.Encode(result)
}
