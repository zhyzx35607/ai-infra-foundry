package replay

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"sync"
	"time"
)

// InteractionStore is the persistence surface needed by the proxy.
type InteractionStore interface {
	Append(Interaction) error
	Records() []Interaction
	Find(key string) (Interaction, bool)
}

// Config controls proxy operation. Mode is "capture" or "replay".
type Config struct {
	Mode           string
	Upstream       *url.URL
	MaxBodyBytes   int64
	IncludeHeaders []string
	RedactionRules []RedactionRule
	Transport      http.RoundTripper
}

// Proxy is an HTTP handler for capture and offline replay.
type Proxy struct {
	store         InteractionStore
	cfg           Config
	mu            sync.Mutex
	miss          map[string]int64
	seen          int64
	compiledRules []*regexp.Regexp
}

func NewProxy(cfg Config, store InteractionStore) (*Proxy, error) {
	if store == nil {
		return nil, errors.New("proxy requires a store")
	}
	if cfg.Mode != "capture" && cfg.Mode != "replay" {
		return nil, fmt.Errorf("mode must be capture or replay")
	}
	if cfg.MaxBodyBytes <= 0 {
		cfg.MaxBodyBytes = 8 << 20
	}
	if cfg.Mode == "capture" && (cfg.Upstream == nil || cfg.Upstream.Scheme == "" || cfg.Upstream.Host == "") {
		return nil, errors.New("capture mode requires an absolute upstream URL")
	}
	if cfg.Transport == nil {
		cfg.Transport = http.DefaultTransport
	}
	compiled, err := CompileRedactionRules(cfg.RedactionRules)
	if err != nil {
		return nil, fmt.Errorf("invalid redaction rules: %w", err)
	}
	return &Proxy{store: store, cfg: cfg, miss: make(map[string]int64), compiledRules: compiled}, nil
}

func (p *Proxy) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	body, err := readBounded(r.Body, p.cfg.MaxBodyBytes)
	if err != nil {
		http.Error(w, "request body exceeds configured limit", http.StatusRequestEntityTooLarge)
		return
	}
	keyURL := p.keyURL(r)
	key, err := CanonicalKey(r.Method, keyURL, r.Header, body, p.cfg.IncludeHeaders)
	if err != nil {
		http.Error(w, "invalid request key", http.StatusBadRequest)
		return
	}
	p.mu.Lock()
	p.seen++
	p.mu.Unlock()
	if p.cfg.Mode == "replay" {
		if rec, ok := p.find(key); ok {
			copyHeaders(w.Header(), rec.ResponseHeaders)
			if rec.StatusCode == 0 {
				rec.StatusCode = http.StatusOK
			}
			w.WriteHeader(rec.StatusCode)
			_, _ = w.Write(rec.ResponseBody)
			return
		}
		p.mu.Lock()
		p.miss[key]++
		p.mu.Unlock()
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusNotFound)
		_ = json.NewEncoder(w).Encode(map[string]any{"error": "replay_miss", "key": key})
		return
	}
	upstreamReq, err := http.NewRequestWithContext(r.Context(), r.Method, p.upstreamURL(r), bytes.NewReader(body))
	if err != nil {
		http.Error(w, "invalid upstream request", http.StatusBadRequest)
		return
	}
	upstreamReq.Header = r.Header.Clone()
	upstreamReq.Host = r.Host
	resp, err := p.cfg.Transport.RoundTrip(upstreamReq)
	if err != nil {
		http.Error(w, "upstream unavailable", http.StatusBadGateway)
		return
	}
	defer resp.Body.Close()
	responseBody, err := readBounded(resp.Body, p.cfg.MaxBodyBytes)
	if err != nil {
		http.Error(w, "upstream response exceeds configured limit", http.StatusBadGateway)
		return
	}
	// Sanitize before writing to durable storage. Redaction helpers return a copy
	// and structured decisions; the caller still receives the original response.
	safeReqHeaders, reqBody, redactions := RedactWithCompiled(r.Header, body, p.cfg.RedactionRules, p.compiledRules)
	safeRespHTTPHeaders, safeRespBody, responseRedactions := RedactWithCompiled(resp.Header, responseBody, p.cfg.RedactionRules, p.compiledRules)
	redactions = append(redactions, responseRedactions...)
	rec := Interaction{Key: key, Method: r.Method, URL: r.URL.RequestURI(), RequestHeaders: mapHeader(safeReqHeaders), RequestBody: reqBody,
		StatusCode: resp.StatusCode, ResponseHeaders: mapHeader(safeRespHTTPHeaders), ResponseBody: safeRespBody, CapturedAt: time.Now().UTC(), Redactions: redactions}
	if err := p.store.Append(rec); err != nil {
		http.Error(w, "capture store write failed", http.StatusInternalServerError)
		return
	}
	copyHeaders(w.Header(), mapHeader(resp.Header))
	w.WriteHeader(resp.StatusCode)
	_, _ = w.Write(responseBody)
}

func (p *Proxy) upstreamURL(r *http.Request) string {
	u := *p.cfg.Upstream
	basePath := strings.TrimSuffix(u.Path, "/")
	requestPath := r.URL.RequestURI()
	if !strings.HasPrefix(requestPath, "/") {
		requestPath = "/" + requestPath
	}
	u.Path = basePath + requestPath
	u.RawPath = ""
	return u.String()
}

// keyURL uses the request's target authority, never the local listener address
// or configured routing destination. Forward-proxy absolute targets retain
// their origin; reverse-proxy clients can set Host to a stable service name.
func (p *Proxy) keyURL(r *http.Request) string {
	if r.URL.IsAbs() {
		return r.URL.String()
	}
	scheme := "http"
	if r.TLS != nil || strings.EqualFold(r.Header.Get("X-Forwarded-Proto"), "https") {
		scheme = "https"
	}
	authority := r.Host
	if authority == "" {
		authority = r.URL.Host
	}
	return scheme + "://" + authority + r.URL.RequestURI()
}

func (p *Proxy) find(key string) (Interaction, bool) {
	// Store.Find selects the earliest matching append, keeping duplicate requests
	// stable across repeated replay attempts.
	return p.store.Find(key)
}

func (p *Proxy) Stats() ProxyStats {
	p.mu.Lock()
	defer p.mu.Unlock()
	misses := make(map[string]int64, len(p.miss))
	var total int64
	for k, v := range p.miss {
		misses[k] = v
		total += v
	}
	return ProxyStats{Mode: p.cfg.Mode, Requests: p.seen, Misses: total, MissKeys: misses}
}

type ProxyStats struct {
	Mode     string           `json:"mode"`
	Requests int64            `json:"requests"`
	Misses   int64            `json:"misses"`
	MissKeys map[string]int64 `json:"miss_keys"`
}

func readBounded(r io.Reader, max int64) ([]byte, error) {
	b, err := io.ReadAll(io.LimitReader(r, max+1))
	if err != nil {
		return nil, err
	}
	if int64(len(b)) > max {
		return nil, errors.New("body too large")
	}
	return b, nil
}
func mapHeader(h http.Header) map[string][]string {
	m := make(map[string][]string, len(h))
	for k, v := range h {
		m[k] = append([]string(nil), v...)
	}
	return m
}
func copyHeaders(dst http.Header, src map[string][]string) {
	for k, v := range src {
		for _, x := range v {
			dst.Add(k, x)
		}
	}
}
