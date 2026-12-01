package policy

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"path"
	"regexp"
	"strings"
	"sync"
	"time"
)

type Rule struct {
	Tool      string              `json:"tool" yaml:"tool"`
	Allow     bool                `json:"allow" yaml:"allow"`
	Arguments map[string][]string `json:"arguments,omitempty" yaml:"arguments,omitempty"`
	RateLimit int                 `json:"rate_limit,omitempty" yaml:"rate_limit,omitempty"`
	Approval  bool                `json:"approval,omitempty" yaml:"approval,omitempty"`
}
type Config struct {
	DefaultAllow bool     `json:"default_allow" yaml:"default_allow"`
	Rules        []Rule   `json:"rules" yaml:"rules"`
	Redact       []string `json:"redact,omitempty" yaml:"redact,omitempty"`
}
type Engine struct {
	cfg     Config
	regexps []*regexp.Regexp
	mu      sync.Mutex
	windows map[string][]time.Time
}

func New(cfg Config) (*Engine, error) {
	e := &Engine{cfg: cfg, windows: map[string][]time.Time{}}
	for _, p := range cfg.Redact {
		r, err := regexp.Compile(p)
		if err != nil {
			return nil, fmt.Errorf("invalid redaction regex %q: %w", p, err)
		}
		e.regexps = append(e.regexps, r)
	}
	for _, r := range cfg.Rules {
		if _, err := path.Match(r.Tool, "probe"); err != nil {
			return nil, fmt.Errorf("invalid tool glob %q: %w", r.Tool, err)
		}
	}
	return e, nil
}

type Decision struct {
	Allowed          bool
	RequiresApproval bool
	Digest           string
	Reason           string
}

func (e *Engine) Authorize(tool string, args json.RawMessage) Decision {
	var values map[string]any
	_ = json.Unmarshal(args, &values)
	for _, r := range e.cfg.Rules {
		ok, _ := path.Match(r.Tool, tool)
		if !ok {
			continue
		}
		if !r.Allow {
			return Decision{Reason: "tool denied by policy"}
		}
		for p, globs := range r.Arguments {
			v, found := lookup(values, p)
			if !found {
				continue
			}
			s := fmt.Sprint(v)
			allowed := false
			for _, g := range globs {
				m, _ := path.Match(g, s)
				if m {
					allowed = true
					break
				}
			}
			if !allowed {
				return Decision{Reason: "argument denied: " + p}
			}
		}
		if r.RateLimit > 0 && !e.take(tool, r.RateLimit) {
			return Decision{Reason: "rate limit exceeded"}
		}
		h := sha256.Sum256(append(append([]byte(tool+"\x00"), args...), byte(0)))
		return Decision{Allowed: true, RequiresApproval: r.Approval, Digest: hex.EncodeToString(h[:]), Reason: "allowed"}
	}
	if !e.cfg.DefaultAllow {
		return Decision{Reason: "no matching allow rule"}
	}
	h := sha256.Sum256(args)
	return Decision{Allowed: true, Digest: hex.EncodeToString(h[:]), Reason: "default allow"}
}
func lookup(m map[string]any, p string) (any, bool) {
	cur := any(m)
	for _, part := range strings.Split(strings.TrimPrefix(p, "$."), ".") {
		obj, ok := cur.(map[string]any)
		if !ok {
			return nil, false
		}
		cur, ok = obj[part]
		if !ok {
			return nil, false
		}
	}
	return cur, true
}
func (e *Engine) take(tool string, limit int) bool {
	e.mu.Lock()
	defer e.mu.Unlock()
	now := time.Now()
	xs := e.windows[tool]
	j := 0
	for _, t := range xs {
		if now.Sub(t) < time.Minute {
			xs[j] = t
			j++
		}
	}
	xs = xs[:j]
	if len(xs) >= limit {
		e.windows[tool] = xs
		return false
	}
	e.windows[tool] = append(xs, now)
	return true
}
func (e *Engine) Redact(b []byte) []byte {
	s := string(b)
	for _, r := range e.regexps {
		s = r.ReplaceAllString(s, "[REDACTED]")
	}
	return []byte(s)
}
