// Package signing implements replay-resistant HMAC authentication for HTTP requests.
// Canonicalization is deliberately specified here so independent implementations
// can produce the same bytes to authenticate.
package signing

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"sort"
	"strings"
	"time"
)

const (
	HeaderKeyID     = "X-Signature-Key-Id"
	HeaderTimestamp = "X-Signature-Timestamp"
	HeaderNonce     = "X-Signature-Nonce"
	HeaderSignature = "X-Signature"
)

var (
	ErrInvalidRequest = errors.New("invalid request")
	ErrUnknownKey     = errors.New("unknown key")
	ErrBadSignature   = errors.New("bad signature")
	ErrTimestamp      = errors.New("timestamp outside allowed window")
	ErrReplay         = errors.New("replayed nonce")
)

type Failure struct {
	Reason string `json:"reason"`
	Err    error  `json:"-"`
}

func (f *Failure) Error() string          { return f.Reason }
func (f *Failure) Unwrap() error          { return f.Err }
func fail(reason string, err error) error { return &Failure{Reason: reason, Err: err} }

// CanonicalRequest specifies headers as lower-case names sorted bytewise. Each
// line is name:value with trimmed, whitespace-collapsed values. The wire format
// is: version, method, authority, escaped path plus raw query, header block,
// SHA-256 body hex, each separated by LF. A final LF is included.
type CanonicalRequest struct {
	Method        string
	Authority     string
	Path          string
	Headers       http.Header
	SignedHeaders []string
	Body          []byte
}

func Canonicalize(in CanonicalRequest) ([]byte, error) {
	method := strings.ToUpper(strings.TrimSpace(in.Method))
	if method == "" || strings.ContainsAny(method, "\r\n ") {
		return nil, fmt.Errorf("%w: invalid method", ErrInvalidRequest)
	}
	authority := strings.ToLower(strings.TrimSpace(in.Authority))
	if authority == "" || strings.ContainsAny(authority, "\r\n") {
		return nil, fmt.Errorf("%w: invalid authority", ErrInvalidRequest)
	}
	path := in.Path
	if path == "" {
		path = "/"
	}
	if !strings.HasPrefix(path, "/") || strings.ContainsAny(path, "\r\n") {
		return nil, fmt.Errorf("%w: path must be origin-form", ErrInvalidRequest)
	}
	names := make([]string, 0, len(in.SignedHeaders))
	seen := make(map[string]bool, len(in.SignedHeaders))
	for _, name := range in.SignedHeaders {
		name = strings.ToLower(strings.TrimSpace(name))
		if name == "" || !validHeaderName(name) || seen[name] {
			return nil, fmt.Errorf("%w: invalid or duplicate signed header", ErrInvalidRequest)
		}
		seen[name] = true
		names = append(names, name)
	}
	sort.Strings(names)
	var headers strings.Builder
	for _, name := range names {
		values := in.Headers.Values(name)
		if len(values) == 0 {
			return nil, fmt.Errorf("%w: missing signed header %q", ErrInvalidRequest, name)
		}
		clean := make([]string, len(values))
		for i, value := range values {
			if strings.ContainsAny(value, "\r\n") {
				return nil, fmt.Errorf("%w: invalid header value", ErrInvalidRequest)
			}
			clean[i] = strings.Join(strings.Fields(value), " ")
		}
		headers.WriteString(name)
		headers.WriteByte(':')
		headers.WriteString(strings.Join(clean, ","))
		headers.WriteByte('\n')
	}
	digest := sha256.Sum256(in.Body)
	canonical := "http-message-signature-v1\n" + method + "\n" + authority + "\n" + path + "\n" + headers.String() + hex.EncodeToString(digest[:]) + "\n"
	return []byte(canonical), nil
}

func validHeaderName(s string) bool {
	for _, r := range s {
		if !(r >= 'a' && r <= 'z' || r >= '0' && r <= '9' || strings.ContainsRune("!#$%&'*+-.^_`|~", r)) {
			return false
		}
	}
	return true
}

type Key struct {
	ID     string
	Secret []byte
}
type Keyring interface {
	Lookup(id string) ([]byte, bool)
}
type StaticKeyring map[string][]byte

func (k StaticKeyring) Lookup(id string) ([]byte, bool) { secret, ok := k[id]; return secret, ok }

type NonceStore interface {
	Use(keyID, nonce string, expires time.Time) (bool, error)
}
type Signer struct {
	Keys     Keyring
	Nonces   NonceStore
	MaxSkew  time.Duration
	NonceTTL time.Duration
	Clock    func() time.Time
}

type SignOptions struct {
	KeyID         string
	Nonce         string
	Timestamp     time.Time
	SignedHeaders []string
}

func (s *Signer) now() time.Time {
	if s.Clock != nil {
		return s.Clock()
	}
	return time.Now()
}
func (s *Signer) Sign(req *http.Request, body []byte, key Key, opts SignOptions) error {
	if req == nil || len(key.Secret) == 0 || key.ID == "" {
		return fail("invalid_request", ErrInvalidRequest)
	}
	if opts.Timestamp.IsZero() {
		opts.Timestamp = s.now()
	}
	if opts.Nonce == "" {
		return fail("invalid_request", fmt.Errorf("%w: nonce required", ErrInvalidRequest))
	}
	canonical, err := Canonicalize(CanonicalRequest{Method: req.Method, Authority: requestAuthority(req), Path: requestPath(req), Headers: req.Header, SignedHeaders: opts.SignedHeaders, Body: body})
	if err != nil {
		return fail("invalid_request", err)
	}
	mac := hmac.New(sha256.New, key.Secret)
	_, _ = mac.Write(canonical)
	req.Header.Set(HeaderKeyID, key.ID)
	req.Header.Set(HeaderTimestamp, fmt.Sprintf("%d", opts.Timestamp.Unix()))
	req.Header.Set(HeaderNonce, opts.Nonce)
	req.Header.Set(HeaderSignature, base64.RawURLEncoding.EncodeToString(mac.Sum(nil)))
	return nil
}

func (s *Signer) Verify(req *http.Request, body []byte, signedHeaders []string) error {
	if req == nil || s.Keys == nil {
		return fail("invalid_request", ErrInvalidRequest)
	}
	keyID, timestampText, nonce, signature := req.Header.Get(HeaderKeyID), req.Header.Get(HeaderTimestamp), req.Header.Get(HeaderNonce), req.Header.Get(HeaderSignature)
	if keyID == "" || timestampText == "" || nonce == "" || signature == "" {
		return fail("invalid_request", ErrInvalidRequest)
	}
	secret, ok := s.Keys.Lookup(keyID)
	if !ok {
		return fail("unknown_key", ErrUnknownKey)
	}
	seconds, err := parseTimestamp(timestampText)
	if err != nil {
		return fail("invalid_timestamp", ErrTimestamp)
	}
	at := time.Unix(seconds, 0)
	skew := s.MaxSkew
	if skew < 0 {
		skew = -skew
	}
	if s.now().Sub(at) > skew || at.Sub(s.now()) > skew {
		return fail("timestamp_out_of_window", ErrTimestamp)
	}
	canonical, err := Canonicalize(CanonicalRequest{Method: req.Method, Authority: requestAuthority(req), Path: requestPath(req), Headers: req.Header, SignedHeaders: signedHeaders, Body: body})
	if err != nil {
		return fail("invalid_request", err)
	}
	provided, err := base64.RawURLEncoding.DecodeString(signature)
	if err != nil {
		return fail("bad_signature", ErrBadSignature)
	}
	mac := hmac.New(sha256.New, secret)
	_, _ = mac.Write(canonical)
	if !hmac.Equal(provided, mac.Sum(nil)) {
		return fail("bad_signature", ErrBadSignature)
	}
	if s.Nonces != nil {
		ttl := s.NonceTTL
		if ttl <= 0 {
			ttl = 2 * skew
		}
		if ttl <= 0 {
			ttl = 5 * time.Minute
		}
		accepted, err := s.Nonces.Use(keyID, nonce, s.now().Add(ttl))
		if err != nil {
			return fail("nonce_store_error", err)
		}
		if !accepted {
			return fail("replay", ErrReplay)
		}
	}
	return nil
}

func parseTimestamp(s string) (int64, error) {
	var n int64
	if s == "" {
		return 0, ErrTimestamp
	}
	for _, c := range s {
		if c < '0' || c > '9' {
			return 0, ErrTimestamp
		}
		n = n*10 + int64(c-'0')
		if n < 0 {
			return 0, ErrTimestamp
		}
	}
	return n, nil
}
func requestAuthority(r *http.Request) string {
	if r.URL != nil && r.URL.Host != "" {
		return r.URL.Host
	}
	return r.Host
}
func requestPath(r *http.Request) string {
	if r.URL == nil {
		return "/"
	}
	p := r.URL.EscapedPath()
	if p == "" {
		p = "/"
	}
	if r.URL.RawQuery != "" {
		p += "?" + r.URL.RawQuery
	}
	return p
}

// ReadBody reads a request body with a limit and restores it for downstream handlers.
func ReadBody(r *http.Request, limit int64) ([]byte, error) {
	if r == nil || r.Body == nil {
		return nil, nil
	}
	data, err := io.ReadAll(io.LimitReader(r.Body, limit+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > limit {
		return nil, fmt.Errorf("%w: body exceeds limit", ErrInvalidRequest)
	}
	r.Body = io.NopCloser(strings.NewReader(string(data)))
	return data, nil
}
