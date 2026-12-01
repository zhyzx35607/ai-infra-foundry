package mux

import (
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"io"
	"strconv"
	"strings"
)

var ErrFrameTooLarge = errors.New("sse frame exceeds configured limit")

// Parser accepts arbitrary byte chunks and dispatches complete SSE frames.
type Parser struct {
	buf               []byte
	frame             []byte
	max               int
	data              []string
	event, id, source string
	retry             int
	seenData          bool
}

func NewParser(maxFrameBytes int) *Parser {
	if maxFrameBytes <= 0 {
		maxFrameBytes = 1 << 20
	}
	return &Parser{max: maxFrameBytes}
}

func (p *Parser) Feed(chunk []byte) ([]Event, error) {
	if len(p.buf)+len(chunk) > p.max && !bytes.Contains(chunk, []byte("\n")) {
		p.reset()
		p.buf = nil
		return nil, ErrFrameTooLarge
	}
	p.buf = append(p.buf, chunk...)
	var out []Event
	for {
		i := bytes.IndexByte(p.buf, '\n')
		if i < 0 {
			break
		}
		line := bytes.TrimSuffix(p.buf[:i], []byte("\r"))
		p.buf = p.buf[i+1:]
		p.frame = append(p.frame, line...)
		p.frame = append(p.frame, '\n')
		if len(p.frame) > p.max {
			p.reset()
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
		case "source":
			p.source = string(value)
		case "id":
			if !bytes.Contains(value, []byte{0}) {
				p.id = string(value)
			}
		case "retry":
			if n, err := strconv.Atoi(string(value)); err == nil && n >= 0 {
				p.retry = n
			}
		}
	}
	if len(p.buf)+len(p.frame) > p.max {
		p.reset()
		p.buf = nil
		return out, ErrFrameTooLarge
	}
	return out, nil
}

func (p *Parser) Flush() ([]Event, error) {
	if len(p.buf) > 0 {
		line := bytes.TrimSuffix(p.buf, []byte("\r"))
		if len(p.frame)+len(line) > p.max {
			p.reset()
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
		p.buf = nil
	}
	if e, ok := p.dispatch(); ok {
		return []Event{e}, nil
	}
	return nil, nil
}
func (p *Parser) dispatch() (Event, bool) {
	e := Event{Data: strings.Join(p.data, "\n"), Event: p.event, ID: p.id, Source: p.source, Retry: p.retry}
	ok := p.seenData || p.event != ""
	p.reset()
	return e, ok
}
func (p *Parser) reset() {
	p.frame = nil
	p.data = nil
	p.event = ""
	p.source = ""
	p.retry = 0
	p.seenData = false
}

func Encode(w io.Writer, e Event) error {
	if strings.ContainsAny(e.ID, "\r\n\x00") || strings.ContainsAny(e.Source, "\r\n") || strings.ContainsAny(e.Event, "\r\n") {
		return errors.New("invalid SSE field")
	}
	if e.ID != "" {
		if _, err := fmt.Fprintf(w, "id: %s\n", e.ID); err != nil {
			return err
		}
	}
	if e.Source != "" {
		if _, err := fmt.Fprintf(w, "source: %s\n", e.Source); err != nil {
			return err
		}
	}
	if e.Event != "" {
		if _, err := fmt.Fprintf(w, "event: %s\n", e.Event); err != nil {
			return err
		}
	}
	for _, line := range strings.Split(e.Data, "\n") {
		if _, err := fmt.Fprintf(w, "data: %s\n", line); err != nil {
			return err
		}
	}
	if e.Retry > 0 {
		if _, err := fmt.Fprintf(w, "retry: %d\n", e.Retry); err != nil {
			return err
		}
	}
	_, err := io.WriteString(w, "\n")
	return err
}

func ReadEvents(r io.Reader, max int, emit func(Event) error) error {
	p := NewParser(max)
	b := make([]byte, 4096)
	for {
		n, err := r.Read(b)
		if n > 0 {
			events, e := p.Feed(b[:n])
			if e != nil {
				return e
			}
			for _, ev := range events {
				if e = emit(ev); e != nil {
					return e
				}
			}
		}
		if err == io.EOF {
			events, e := p.Flush()
			if e != nil {
				return e
			}
			for _, ev := range events {
				if e = emit(ev); e != nil {
					return e
				}
			}
			return nil
		}
		if err != nil {
			return err
		}
	}
}

func formatID(id uint64) string { return strconv.FormatUint(id, 10) }
func parseID(s string) (uint64, error) {
	if s == "" {
		return 0, nil
	}
	return strconv.ParseUint(s, 10, 64)
}
func ParseStream(r io.Reader, max int, emit func(Event) error) error {
	return ReadEvents(bufio.NewReader(r), max, emit)
}
