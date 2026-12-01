// Package signing implements deterministic, replay-resistant HTTP request signing.
// The wire format uses the X-Request-Signature, X-Request-Key-Id,
// X-Request-Timestamp, and X-Request-Nonce headers.
package signing

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"sort"
	"strings"
	"sync"
	"time"
)

const (
	HeaderSignature = "X-Request-Signature"
	HeaderKeyID     = "X-Request-Key-Id"
	HeaderTimestamp = "X-Request-Timestamp"
	HeaderNonce     = "X-Request-Nonce"
)

var (
	ErrInvalidRequest = errors.New("invalid request")
	ErrUnknownKey     = errors.New("unknown key")
	ErrInvalidMAC     = errors.New("invalid signature")
	ErrTimestamp      = errors.New("timestamp outside allowed window")
	ErrReplay         = errors.New("nonce replay")
	ErrNonceStore     = errors.New("nonce store failure")
)

// Request contains the fields included in the canonical signing representation.
// Body is the exact byte sequence sent on the wire. HeaderNames are lowercased,
// sorted, and trimmed before canonicalization. Header values are whitespace-collapsed.
type Request struct {
	Method      string
	Authority   string
	Path        string
	Headers     http.Header
	HeaderNames []string
	Body        []byte
	Timestamp   time.Time
	Nonce       string
}

// CanonicalRequest returns the v1 canonical representation. Path must be the
// escaped request path with its raw query, as emitted on the HTTP request line.
func CanonicalRequest(r Request) ([]byte, error) {
	method := strings.ToUpper(strings.TrimSpace(r.Method))
	if method == "" || strings.ContainsAny(method, "\r\n") || r.Authority == "" || strings.ContainsAny(r.Authority, "\r\n") || r.Path == "" || strings.ContainsAny(r.Path, "\r\n") || r.Timestamp.IsZero() || !validToken(r.Nonce) {
		return nil, ErrInvalidRequest
	}
	parsed, err := url.ParseRequestURI(r.Path)
	if err != nil || !strings.HasPrefix(r.Path, "/") || parsed.IsAbs() || parsed.Fragment != "" {
		return nil, fmt.Errorf("%w: path must be origin-form escaped path and query", ErrInvalidRequest)
	}
	names := make([]string, 0, len(r.HeaderNames))
	seen := make(map[string]struct{}, len(r.HeaderNames))
	for _, name := range r.HeaderNames {
		name = strings.ToLower(strings.TrimSpace(name))
		if !validHeaderName(name) {
			return nil, fmt.Errorf("%w: invalid selected header name", ErrInvalidRequest)
		}
		if _, exists := seen[name]; exists {
			return nil, fmt.Errorf("%w: duplicate selected header", ErrInvalidRequest)
		}
		seen[name] = struct{}{}
		names = append(names, name)
	}
	sort.Strings(names)
	var out strings.Builder
	fmt.Fprintf(&out, "http-request-signature-v1\n%s\n%s\n%s\n", method, strings.ToLower(r.Authority), r.Path)
	for _, name := range names {
		values := r.Headers.Values(name)
		if len(values) == 0 {
			return nil, fmt.Errorf("%w: selected header %q is absent", ErrInvalidRequest, name)
		}
		collapsed := make([]string, len(values))
		for i, value := range values {
			collapsed[i] = strings.Join(strings.Fields(value), " ")
		}
		fmt.Fprintf(&out, "%s:%s\n", name, strings.Join(collapsed, ","))
	}
	digest := sha256.Sum256(r.Body)
	fmt.Fprintf(&out, "timestamp:%d\nnonce:%s\ncontent-sha256:%s\n", r.Timestamp.Unix(), r.Nonce, hex.EncodeToString(digest[:]))
	return []byte(out.String()), nil
}

// Keyring resolves a key identifier to its secret. Implementations can support
// rotation by retaining old IDs during their overlap period.
type Keyring interface{ Key(string) ([]byte, bool) }

// StaticKeyring is a concurrency-safe, copy-on-read keyring.
type StaticKeyring struct {
	mu   sync.RWMutex
	keys map[string][]byte
}

func NewKeyring(keys map[string][]byte) (*StaticKeyring, error) {
	k := &StaticKeyring{keys: make(map[string][]byte, len(keys))}
	for id, secret := range keys {
		if !validToken(id) || len(secret) < 16 {
			return nil, fmt.Errorf("%w: key IDs must be tokens and secrets at least 16 bytes", ErrInvalidRequest)
		}
		k.keys[id] = append([]byte(nil), secret...)
	}
	return k, nil
}

func (k *StaticKeyring) Key(id string) ([]byte, bool) {
	k.mu.RLock()
	defer k.mu.RUnlock()
	secret, ok := k.keys[id]
	return append([]byte(nil), secret...), ok
}

// Rotate adds or replaces a key without disrupting requests using other IDs.
func (k *StaticKeyring) Rotate(id string, secret []byte) error {
	if !validToken(id) || len(secret) < 16 {
		return fmt.Errorf("%w: key IDs must be tokens and secrets at least 16 bytes", ErrInvalidRequest)
	}
	k.mu.Lock()
	defer k.mu.Unlock()
	k.keys[id] = append([]byte(nil), secret...)
	return nil
}

// NonceStore atomically records a key/nonce pair until expiry. Implementations
// must return false when an unexpired pair already exists.
type NonceStore interface {
	Use(keyID, nonce string, expiresAt time.Time, now time.Time) (bool, error)
}

// MemoryNonceStore is safe for concurrent verification. Expired entries are
// pruned on each insertion.
type MemoryNonceStore struct {
	mu      sync.Mutex
	entries map[string]time.Time
}

func NewMemoryNonceStore() *MemoryNonceStore {
	return &MemoryNonceStore{entries: make(map[string]time.Time)}
}

func (s *MemoryNonceStore) Use(keyID, nonce string, expiresAt, now time.Time) (bool, error) {
	if keyID == "" || !validToken(nonce) || !expiresAt.After(now) {
		return false, ErrInvalidRequest
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	for key, expiry := range s.entries {
		if !expiry.After(now) {
			delete(s.entries, key)
		}
	}
	key := keyID + "\x00" + nonce
	if expiry, exists := s.entries[key]; exists && expiry.After(now) {
		return false, nil
	}
	s.entries[key] = expiresAt
	return true, nil
}

// Signer signs requests and verifies signatures against its keyring.
type Signer struct {
	KeyID   string
	Secret  []byte
	Keys    Keyring
	Nonces  NonceStore
	MaxSkew time.Duration
	Now     func() time.Time
}

func (s *Signer) now() time.Time {
	if s.Now != nil {
		return s.Now()
	}
	return time.Now()
}

// Sign sets the timestamp and authentication headers on req. Callers supply a
// cryptographically random nonce and the selected header names.
func (s *Signer) Sign(req *http.Request, body []byte, nonce string, headerNames []string) error {
	if req == nil || s.KeyID == "" || len(s.Secret) < 16 {
		return ErrInvalidRequest
	}
	authority := req.Host
	if authority == "" {
		authority = req.URL.Host
	}
	path := req.URL.EscapedPath()
	if path == "" {
		path = "/"
	}
	if req.URL.RawQuery != "" {
		path += "?" + req.URL.RawQuery
	}
	timestamp := s.now().UTC()
	canonical, err := CanonicalRequest(Request{Method: req.Method, Authority: authority, Path: path, Headers: req.Header, HeaderNames: headerNames, Body: body, Timestamp: timestamp, Nonce: nonce})
	if err != nil {
		return err
	}
	mac := hmac.New(sha256.New, s.Secret)
	_, _ = mac.Write(canonical)
	req.Header.Set(HeaderKeyID, s.KeyID)
	req.Header.Set(HeaderTimestamp, fmt.Sprintf("%d", timestamp.Unix()))
	req.Header.Set(HeaderNonce, nonce)
	req.Header.Set(HeaderSignature, base64.RawURLEncoding.EncodeToString(mac.Sum(nil)))
	return nil
}

// Verify authenticates req, enforces the timestamp window, then atomically
// consumes its nonce. It returns a stable failure reason suitable for logs.
func (s *Signer) Verify(req *http.Request, body []byte, headerNames []string) error {
	if req == nil || s.Keys == nil || s.Nonces == nil || s.MaxSkew <= 0 {
		return ErrInvalidRequest
	}
	id, timestampText, nonce, signature := req.Header.Get(HeaderKeyID), req.Header.Get(HeaderTimestamp), req.Header.Get(HeaderNonce), req.Header.Get(HeaderSignature)
	if id == "" || timestampText == "" || nonce == "" || signature == "" {
		return ErrInvalidRequest
	}
	secret, ok := s.Keys.Key(id)
	if !ok {
		return ErrUnknownKey
	}
	var unix int64
	if _, err := fmt.Sscan(timestampText, &unix); err != nil || fmt.Sprintf("%d", unix) != timestampText {
		return ErrTimestamp
	}
	timestamp := time.Unix(unix, 0).UTC()
	now := s.now()
	if timestamp.Before(now.Add(-s.MaxSkew)) || timestamp.After(now.Add(s.MaxSkew)) {
		return ErrTimestamp
	}
	authority := req.Host
	if authority == "" {
		authority = req.URL.Host
	}
	path := req.URL.EscapedPath()
	if path == "" {
		path = "/"
	}
	if req.URL.RawQuery != "" {
		path += "?" + req.URL.RawQuery
	}
	canonical, err := CanonicalRequest(Request{Method: req.Method, Authority: authority, Path: path, Headers: req.Header, HeaderNames: headerNames, Body: body, Timestamp: timestamp, Nonce: nonce})
	if err != nil {
		return err
	}
	provided, err := base64.RawURLEncoding.DecodeString(signature)
	if err != nil {
		return ErrInvalidMAC
	}
	mac := hmac.New(sha256.New, secret)
	_, _ = mac.Write(canonical)
	if !hmac.Equal(provided, mac.Sum(nil)) {
		return ErrInvalidMAC
	}
	used, err := s.Nonces.Use(id, nonce, timestamp.Add(s.MaxSkew), now)
	if err != nil {
		return fmt.Errorf("%w: %v", ErrNonceStore, err)
	}
	if !used {
		return ErrReplay
	}
	return nil
}

func validToken(value string) bool {
	if value == "" {
		return false
	}
	for _, c := range value {
		if !(c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z' || c >= '0' && c <= '9' || strings.ContainsRune("!#$%&'*+-.^_`|~", c)) {
			return false
		}
	}
	return true
}

func validHeaderName(value string) bool { return validToken(value) }
