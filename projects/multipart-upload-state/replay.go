package multipart

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
)

func Replay(r io.Reader) *State {
	s := NewState()
	scanner := bufio.NewScanner(r)
	scanner.Buffer(make([]byte, 4096), 4*1024*1024)
	line := 0
	for scanner.Scan() {
		line++
		var e Event
		if err := json.Unmarshal(scanner.Bytes(), &e); err != nil {
			s.Errors = append(s.Errors, fmt.Sprintf("line %d: invalid JSON: %v", line, err))
			continue
		}
		if err := s.Apply(e); err != nil {
			s.Errors = append(s.Errors, fmt.Sprintf("line %d: %v", line, err))
		}
	}
	if err := scanner.Err(); err != nil {
		s.Errors = append(s.Errors, "read: "+err.Error())
	}
	return s
}
