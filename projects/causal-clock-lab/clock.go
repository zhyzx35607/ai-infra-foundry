// Package hlc implements hybrid logical clocks with strict, portable values.
package hlc

import (
	"errors"
	"fmt"
	"math"
	"strconv"
	"strings"
	"sync"
)

var (
	ErrSkew     = errors.New("clock skew limit exceeded")
	ErrOverflow = errors.New("hybrid clock counter overflow")
	ErrNode     = errors.New("invalid node identifier")
)

// Timestamp orders events by physical milliseconds, logical counter, then node.
type Timestamp struct {
	Physical uint64
	Counter  uint64
	Node     string
}

func validNode(s string) bool {
	if len(s) == 0 || len(s) > 128 {
		return false
	}
	for _, c := range s {
		if !(c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9' || strings.ContainsRune("._-", c)) {
			return false
		}
	}
	return true
}
func (t Timestamp) Validate() error {
	if !validNode(t.Node) {
		return ErrNode
	}
	return nil
}
func (t Timestamp) Compare(u Timestamp) int {
	if t.Physical < u.Physical {
		return -1
	}
	if t.Physical > u.Physical {
		return 1
	}
	if t.Counter < u.Counter {
		return -1
	}
	if t.Counter > u.Counter {
		return 1
	}
	if t.Node < u.Node {
		return -1
	}
	if t.Node > u.Node {
		return 1
	}
	return 0
}

// String is the canonical wire form: physical:counter:node.
func (t Timestamp) String() string {
	return strconv.FormatUint(t.Physical, 10) + ":" + strconv.FormatUint(t.Counter, 10) + ":" + t.Node
}
func Parse(s string) (Timestamp, error) {
	p := strings.Split(s, ":")
	if len(p) != 3 {
		return Timestamp{}, fmt.Errorf("timestamp must have three fields")
	}
	ph, e := strconv.ParseUint(p[0], 10, 64)
	if e != nil || strconv.FormatUint(ph, 10) != p[0] {
		return Timestamp{}, fmt.Errorf("invalid physical timestamp")
	}
	c, e := strconv.ParseUint(p[1], 10, 64)
	if e != nil || strconv.FormatUint(c, 10) != p[1] {
		return Timestamp{}, fmt.Errorf("invalid logical counter")
	}
	t := Timestamp{ph, c, p[2]}
	if e = t.Validate(); e != nil {
		return Timestamp{}, e
	}
	return t, nil
}

// Clock serializes local operations. now returns Unix milliseconds; maxSkew is
// the permitted lead of a remote physical timestamp over the local wall clock.
type Clock struct {
	mu      sync.Mutex
	node    string
	last    Timestamp
	now     func() uint64
	maxSkew uint64
}

func New(node string, now func() uint64, maxSkew uint64) (*Clock, error) {
	if !validNode(node) {
		return nil, ErrNode
	}
	if now == nil {
		return nil, errors.New("nil time source")
	}
	return &Clock{node: node, last: Timestamp{Node: node}, now: now, maxSkew: maxSkew}, nil
}
func (c *Clock) Last() Timestamp { c.mu.Lock(); defer c.mu.Unlock(); return c.last }
func increment(n uint64) (uint64, error) {
	if n == math.MaxUint64 {
		return 0, ErrOverflow
	}
	return n + 1, nil
}
func (c *Clock) Tick() (Timestamp, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	w := c.now()
	if w > c.last.Physical {
		c.last = Timestamp{w, 0, c.node}
	} else {
		n, e := increment(c.last.Counter)
		if e != nil {
			return Timestamp{}, e
		}
		c.last.Counter = n
	}
	return c.last, nil
}
func (c *Clock) Merge(remote Timestamp) (Timestamp, error) {
	if e := remote.Validate(); e != nil {
		return Timestamp{}, e
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	w := c.now()
	if remote.Physical > w && remote.Physical-w > c.maxSkew {
		return Timestamp{}, fmt.Errorf("%w: remote=%d wall=%d limit=%d", ErrSkew, remote.Physical, w, c.maxSkew)
	}
	p := w
	if c.last.Physical > p {
		p = c.last.Physical
	}
	if remote.Physical > p {
		p = remote.Physical
	}
	var n uint64
	var e error
	switch {
	case p == c.last.Physical && p == remote.Physical:
		if c.last.Counter > remote.Counter {
			n, e = increment(c.last.Counter)
		} else {
			n, e = increment(remote.Counter)
		}
	case p == c.last.Physical:
		n, e = increment(c.last.Counter)
	case p == remote.Physical:
		n, e = increment(remote.Counter)
	default:
		n = 0
	}
	if e != nil {
		return Timestamp{}, e
	}
	c.last = Timestamp{p, n, c.node}
	return c.last, nil
}
