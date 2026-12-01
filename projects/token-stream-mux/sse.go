package mux

import (
	"bufio"
	"bytes"
	"errors"
	"io"
	"strings"
)

// Event is one dispatched server-sent event. Data lines are joined with LF.
type Event struct {
	Data, Event, ID string
	Retry           int
}

var ErrFrameTooLarge = errors.New("sse frame exceeds configured limit")

// Parser incrementally parses SSE input. Feed arbitrary fragments; Flush handles EOF.
type Parser struct {
	buf       []byte
	max       int
	data      []string
	event, id string
	retry     int
	seenData  bool
}

func NewParser(maxFrameBytes int) *Parser {
	if maxFrameBytes <= 0 {
		maxFrameBytes = 1 << 20
	}
	return &Parser{max: maxFrameBytes}
}

func (p *Parser) Feed(chunk []byte) ([]Event, error) {
	p.buf = append(p.buf, chunk...)
	if len(p.buf) > p.max && !bytes.Contains(p.buf, []byte("\n")) {
		p.resetEvent()
		p.buf = nil
		return nil, ErrFrameTooLarge
	}
	var out []Event
	for {
		i := bytes.IndexByte(p.buf, '\n')
		if i < 0 {
			break
		}
		line := p.buf[:i]
		p.buf = p.buf[i+1:]
		line = bytes.TrimSuffix(line, []byte("\r"))
		if len(line) > p.max {
			p.resetEvent()
			return out, ErrFrameTooLarge
		}
		if len(line) == 0 {
			if e, ok := p.dispatch(); ok {
				out = append(out, e)
			}
			continue
		}
		if line[0] == ':' {
			continue
		}
		field, value, found := bytes.Cut(line, []byte(":"))
		if !found {
			value = nil
		} else if len(value) > 0 && value[0] == ' ' {
			value = value[1:]
		}
		switch string(field) {
		case "data":
			p.data = append(p.data, string(value))
			p.seenData = true
		case "event":
			p.event = string(value)
		case "id":
			if !bytes.Contains(value, []byte{0}) {
				p.id = string(value)
			}
		case "retry":
			if n, err := parseRetry(value); err == nil {
				p.retry = n
			}
		}
		if len(p.buf)+p.eventBytes() > p.max {
			p.resetEvent()
			return out, ErrFrameTooLarge
		}
	}
	return out, nil
}

func (p *Parser) Flush() ([]Event, error) {
	if len(p.buf) > 0 {
		line := bytes.TrimSuffix(p.buf, []byte("\r"))
		p.buf = nil
		if len(line) > p.max {
			p.resetEvent()
			return nil, ErrFrameTooLarge
		}
		if len(line) > 0 && line[0] != ':' {
			field, value, found := bytes.Cut(line, []byte(":"))
			if !found {
				value = nil
			} else if len(value) > 0 && value[0] == ' ' {
				value = value[1:]
			}
			if string(field) == "data" {
				p.data = append(p.data, string(value))
				p.seenData = true
			}
		}
	}
	if e, ok := p.dispatch(); ok {
		return []Event{e}, nil
	}
	return nil, nil
}
func (p *Parser) eventBytes() int {
	n := len(p.event) + len(p.id)
	for _, s := range p.data {
		n += len(s) + 1
	}
	return n
}
func (p *Parser) dispatch() (Event, bool) {
	e := Event{Data: strings.Join(p.data, "\n"), Event: p.event, ID: p.id, Retry: p.retry}
	ok := p.seenData || p.event != ""
	p.resetEvent()
	return e, ok
}
func (p *Parser) resetEvent() { p.data = nil; p.event = ""; p.retry = 0; p.seenData = false }
func parseRetry(b []byte) (int, error) {
	if len(b) == 0 {
		return 0, io.ErrUnexpectedEOF
	}
	n := 0
	for _, c := range b {
		if c < '0' || c > '9' {
			return 0, errors.New("invalid retry")
		}
		n = n*10 + int(c-'0')
		if n > int(^uint(0)>>1)/10 {
			return 0, errors.New("retry overflow")
		}
	}
	return n, nil
}

// ReadEvents adapts a reader into the incremental parser API.
func ReadEvents(r io.Reader, max int, emit func(Event) error) error {
	p := NewParser(max)
	s := bufio.NewScanner(r)
	s.Split(bufio.ScanLines)
	s.Buffer(make([]byte, 4096), max)
	for s.Scan() {
		line := append([]byte(s.Text()), '\n')
		ev, err := p.Feed(line)
		if err != nil {
			return err
		}
		for _, e := range ev {
			if err := emit(e); err != nil {
				return err
			}
		}
	}
	if err := s.Err(); err != nil {
		return err
	}
	ev, err := p.Flush()
	if err != nil {
		return err
	}
	for _, e := range ev {
		if err := emit(e); err != nil {
			return err
		}
	}
	return nil
}
