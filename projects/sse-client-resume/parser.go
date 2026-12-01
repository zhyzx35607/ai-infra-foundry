package sseclient

import (
	"errors"
	"strconv"
	"strings"
	"time"
)

// Event is one dispatched SSE record. Retry is populated when the record
// contained a valid retry field; HasRetry distinguishes it from a zero value.
type Event struct {
	Data     string
	HasData  bool
	Type     string
	ID       string
	Retry    time.Duration
	HasRetry bool
}

// Limits bounds memory used for an unfinished line and event. Zero values use
// conservative defaults. Event bytes count field values and separators.
type Limits struct {
	MaxLineBytes  int
	MaxEventBytes int
}

func (l Limits) normalized() Limits {
	if l.MaxLineBytes <= 0 {
		l.MaxLineBytes = 64 * 1024
	}
	if l.MaxEventBytes <= 0 {
		l.MaxEventBytes = 1024 * 1024
	}
	return l
}

var ErrLineTooLarge = errors.New("sse: line exceeds configured limit")
var ErrEventTooLarge = errors.New("sse: event exceeds configured limit")

// Parser incrementally parses UTF-8-compatible SSE byte streams. It accepts
// arbitrary chunk boundaries, including boundaries inside CRLF pairs.
type Parser struct {
	limits     Limits
	line       []byte
	data       []string
	eventType  string
	lastID     string
	eventBytes int
	firstLine  bool
	pendingCR  bool
	closed     bool
	failed     error
	retry      time.Duration
	hasRetry   bool
	emitted    []Event
}

func NewParser(limits Limits) *Parser { return &Parser{limits: limits.normalized(), firstLine: true} }

// LastEventID returns the most recently parsed valid id field, including an
// id update from a block that did not dispatch data.
func (p *Parser) LastEventID() string { return p.lastID }

// Feed consumes bytes and returns all records dispatched by blank lines.
func (p *Parser) Feed(chunk []byte) ([]Event, error) {
	if p.failed != nil {
		return nil, p.failed
	}
	if p.closed {
		return nil, errors.New("sse: feed after close")
	}
	var out []Event
	for _, b := range chunk {
		if p.pendingCR {
			p.pendingCR = false
			if b == '\n' {
				continue
			}
		}
		if b == '\r' || b == '\n' {
			if err := p.consumeLine(); err != nil {
				p.failed = err
				return out, err
			}
			p.line = p.line[:0]
			if b == '\r' {
				p.pendingCR = true
			}
			continue
		}
		if len(p.line) >= p.limits.MaxLineBytes {
			p.failed = ErrLineTooLarge
			return out, ErrLineTooLarge
		}
		p.line = append(p.line, b)
	}
	out = append(out, p.emitted...)
	p.emitted = nil
	return out, nil
}

// consumeLine applies one complete line. A blank line dispatches the pending
// event, while comments are ignored and do not count toward event limits.
func (p *Parser) consumeLine() error {
	line := string(p.line)
	if p.firstLine {
		p.firstLine = false
		line = strings.TrimPrefix(line, "\ufeff")
	}
	if len(line) == 0 {
		if len(p.data) > 0 || p.hasRetry {
			p.emitted = append(p.emitted, p.dispatch())
		} else {
			p.eventType = ""
			p.eventBytes = 0
		}
		return nil
	}
	if strings.HasPrefix(line, ":") {
		return nil
	}
	i := strings.IndexByte(line, ':')
	field, value := line, ""
	if i >= 0 {
		field, value = line[:i], line[i+1:]
		if strings.HasPrefix(value, " ") {
			value = value[1:]
		}
	}
	if p.eventBytes+len(field)+len(value) > p.limits.MaxEventBytes {
		return ErrEventTooLarge
	}
	p.eventBytes += len(field) + len(value)
	switch field {
	case "data":
		p.data = append(p.data, value)
	case "event":
		p.eventType = value
	case "id":
		if !strings.ContainsRune(value, '\x00') {
			p.lastID = value
		}
	case "retry":
		if value != "" {
			valid := true
			for _, r := range value {
				if r < '0' || r > '9' {
					valid = false
					break
				}
			}
			if valid {
				if ms, err := strconv.ParseUint(value, 10, 64); err == nil && ms <= uint64((1<<63-1)/int64(time.Millisecond)) {
					p.retry = time.Duration(ms) * time.Millisecond
					p.hasRetry = true
				}
			}
		}
	}
	return nil
}

// Close processes a final unterminated line and dispatches any pending record.
// It is idempotent; subsequent calls return no events.
func (p *Parser) Close() ([]Event, error) {
	if p.failed != nil {
		return nil, p.failed
	}
	if p.closed {
		return nil, nil
	}
	p.closed = true
	var out []Event
	if len(p.line) > 0 {
		if err := p.consumeLine(); err != nil {
			p.failed = err
			return nil, err
		}
	}
	if len(p.data) > 0 || p.hasRetry {
		out = append(out, p.dispatch())
	}
	return out, nil
}

func (p *Parser) dispatch() Event {
	e := Event{Data: strings.Join(p.data, "\n"), HasData: len(p.data) > 0, Type: p.eventType, ID: p.lastID, Retry: p.retry, HasRetry: p.hasRetry}
	p.data = nil
	p.eventType = ""
	p.eventBytes = 0
	p.hasRetry = false
	return e
}
