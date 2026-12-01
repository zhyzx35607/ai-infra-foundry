// Package httpsig verifies a deliberately bounded HTTP Message Signatures profile.
// The profile uses RFC 9421-style derived components and HMAC-SHA-256.
package httpsig

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strings"
	"sync"
	"time"
)

const MaxCoveredComponents = 16

type Params struct {
	KeyID      string
	Algorithm  string
	Created    time.Time
	Expires    time.Time
	Nonce      string
	Components []string
}

type KeyRecord struct {
	ID                  string
	Secret              []byte
	NotBefore, NotAfter time.Time
}
type KeyResolver interface {
	Resolve(keyID string) (KeyRecord, bool)
}
type ReplayCache interface {
	Use(keyID, nonce string, expires time.Time) (bool, error)
}
type MemoryReplayCache struct {
	mu   sync.Mutex
	seen map[string]time.Time
}

func NewMemoryReplayCache() *MemoryReplayCache {
	return &MemoryReplayCache{seen: make(map[string]time.Time)}
}
func (c *MemoryReplayCache) Use(keyID, nonce string, expires time.Time) (bool, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.seen == nil {
		c.seen = make(map[string]time.Time)
	}
	now := time.Now()
	for k, until := range c.seen {
		if !until.After(now) {
			delete(c.seen, k)
		}
	}
	k := keyID + "\x00" + nonce
	if _, ok := c.seen[k]; ok {
		return false, nil
	}
	c.seen[k] = expires
	return true, nil
}

type ErrorCode string

const (
	ErrMalformed    ErrorCode = "malformed"
	ErrUnsupported  ErrorCode = "unsupported"
	ErrUnknownKey   ErrorCode = "unknown_key"
	ErrClockSkew    ErrorCode = "clock_skew"
	ErrExpired      ErrorCode = "expired"
	ErrReplay       ErrorCode = "replay"
	ErrBodyTooLarge ErrorCode = "body_too_large"
	ErrDigest       ErrorCode = "digest_mismatch"
	ErrSignature    ErrorCode = "signature_mismatch"
	ErrIO           ErrorCode = "body_read_error"
)

type VerifyError struct {
	Code   ErrorCode
	Detail string
}

func (e *VerifyError) Error() string           { return string(e.Code) + ": " + e.Detail }
func fail(code ErrorCode, detail string) error { return &VerifyError{Code: code, Detail: detail} }

type Verifier struct {
	Keys         KeyResolver
	Replay       ReplayCache
	Now          func() time.Time
	MaxBodyBytes int64
	MaxClockSkew time.Duration
}

// Verify consumes the body once, with a strict byte ceiling, and checks Content-Digest.
// It authenticates method, authority, path, content-digest, and content-type when requested.
func (v *Verifier) Verify(r *http.Request, p Params, signature []byte) error {
	if r == nil || v.Keys == nil || v.Replay == nil {
		return fail(ErrMalformed, "request, key resolver, and replay cache are required")
	}
	if p.Algorithm != "hmac-sha256" {
		return fail(ErrUnsupported, "only hmac-sha256 is supported")
	}
	if len(p.Components) == 0 || len(p.Components) > MaxCoveredComponents {
		return fail(ErrMalformed, "covered component count is outside profile bounds")
	}
	if p.KeyID == "" || p.Nonce == "" || len(p.Nonce) > 256 {
		return fail(ErrMalformed, "key id and bounded nonce are required")
	}
	now := time.Now()
	if v.Now != nil {
		now = v.Now()
	}
	skew := v.MaxClockSkew
	if skew <= 0 {
		skew = 5 * time.Minute
	}
	if p.Created.After(now.Add(skew)) {
		return fail(ErrClockSkew, "signature created too far in the future")
	}
	if p.Expires.IsZero() || !p.Expires.After(now) {
		return fail(ErrExpired, "signature has expired")
	}
	if p.Created.After(p.Expires) {
		return fail(ErrMalformed, "created is after expires")
	}
	key, ok := v.Keys.Resolve(p.KeyID)
	if !ok {
		return fail(ErrUnknownKey, "key id not found")
	}
	if key.ID != p.KeyID || len(key.Secret) < 16 {
		return fail(ErrMalformed, "key record is inconsistent or secret is shorter than 128 bits")
	}
	if !key.NotBefore.IsZero() && now.Before(key.NotBefore) || !key.NotAfter.IsZero() && !now.Before(key.NotAfter) {
		return fail(ErrUnknownKey, "key is outside its validity period")
	}
	if r.Body == nil {
		r.Body = http.NoBody
	}
	limit := v.MaxBodyBytes
	if limit <= 0 {
		limit = 1 << 20
	}
	bodyDigest, err := digestBounded(r.Body, limit)
	if err != nil {
		return err
	}
	if err := validateDigest(r.Header.Get("Content-Digest"), bodyDigest); err != nil {
		return err
	}
	base, err := CanonicalBase(r, p, bodyDigest)
	if err != nil {
		return err
	}
	mac := hmac.New(sha256.New, key.Secret)
	_, _ = mac.Write([]byte(base))
	if !hmac.Equal(mac.Sum(nil), signature) {
		return fail(ErrSignature, "signature does not match canonical base")
	}
	used, err := v.Replay.Use(p.KeyID, p.Nonce, p.Expires)
	if err != nil {
		return fail(ErrMalformed, "replay cache failed: "+err.Error())
	}
	if !used {
		return fail(ErrReplay, "nonce already accepted")
	}
	return nil
}

func digestBounded(r io.Reader, limit int64) ([]byte, error) {
	h := sha256.New()
	n, err := io.Copy(h, io.LimitReader(r, limit+1))
	if err != nil {
		return nil, fail(ErrIO, err.Error())
	}
	if n > limit {
		return nil, fail(ErrBodyTooLarge, "request body exceeds configured limit")
	}
	return h.Sum(nil), nil
}
func validateDigest(header string, actual []byte) error {
	const prefix = "sha-256=:"
	if !strings.HasPrefix(header, prefix) || !strings.HasSuffix(header, ":") {
		return fail(ErrMalformed, "Content-Digest must use sha-256 structured field")
	}
	want, err := base64.StdEncoding.DecodeString(strings.TrimSuffix(strings.TrimPrefix(header, prefix), ":"))
	if err != nil || len(want) != sha256.Size {
		return fail(ErrMalformed, "invalid sha-256 Content-Digest")
	}
	if !hmac.Equal(want, actual) {
		return fail(ErrDigest, "body digest differs from Content-Digest")
	}
	return nil
}

// CanonicalBase creates a deterministic newline-delimited signature base. Component
// names are lowercase HTTP field names or the supported derived identifiers.
func CanonicalBase(r *http.Request, p Params, digest []byte) (string, error) {
	seen := make(map[string]bool, len(p.Components))
	lines := make([]string, 0, len(p.Components)+1)
	for _, raw := range p.Components {
		name := strings.ToLower(raw)
		if name != raw || name == "" || seen[name] {
			return "", fail(ErrMalformed, "component names must be unique lowercase tokens")
		}
		seen[name] = true
		var value string
		switch name {
		case "@method":
			value = strings.ToUpper(r.Method)
		case "@authority":
			value = r.Host
			if value == "" {
				value = r.URL.Host
			}
		case "@path":
			value = r.URL.EscapedPath()
			if value == "" {
				value = "/"
			}
			if r.URL.RawQuery != "" {
				value += "?" + r.URL.RawQuery
			}
		case "content-digest":
			value = "sha-256=:" + base64.StdEncoding.EncodeToString(digest) + ":"
		case "content-type":
			value = r.Header.Get("Content-Type")
		default:
			if strings.HasPrefix(name, "@") || !validHeaderName(name) {
				return "", fail(ErrUnsupported, "component is outside the supported profile: "+name)
			}
			value = strings.Join(r.Header.Values(http.CanonicalHeaderKey(name)), ", ")
			if value == "" {
				return "", fail(ErrMalformed, "covered header is missing: "+name)
			}
		}
		lines = append(lines, fmt.Sprintf("\"%s\": %s", name, strings.TrimSpace(value)))
	}
	lines = append(lines, fmt.Sprintf("\"@signature-params\": (%s);alg=%s;keyid=%s;created=%d;expires=%d;nonce=%s", quoteComponents(p.Components), p.Algorithm, quote(p.KeyID), p.Created.Unix(), p.Expires.Unix(), quote(p.Nonce)))
	return strings.Join(lines, "\n"), nil
}
func quoteComponents(c []string) string {
	q := make([]string, len(c))
	for i, s := range c {
		q[i] = quote(s)
	}
	return strings.Join(q, " ")
}
func quote(s string) string {
	return `"` + strings.ReplaceAll(strings.ReplaceAll(s, `\`, `\\`), `"`, `\"`) + `"`
}
func validHeaderName(s string) bool {
	for _, c := range s {
		if !(c >= 'a' && c <= 'z' || c >= '0' && c <= '9' || strings.ContainsRune("!#$%&'*+-.^_`|~", c)) {
			return false
		}
	}
	return true
}

// Sign is intended for fixtures and local integrations using the same profile.
func Sign(r *http.Request, p Params, body []byte, secret []byte) ([]byte, error) {
	d := sha256.Sum256(body)
	base, err := CanonicalBase(r, p, d[:])
	if err != nil {
		return nil, err
	}
	h := hmac.New(sha256.New, secret)
	_, _ = h.Write([]byte(base))
	return h.Sum(nil), nil
}
func DigestHeader(body []byte) string {
	d := sha256.Sum256(body)
	return "sha-256=:" + base64.StdEncoding.EncodeToString(d[:]) + ":"
}

// ParseSignature accepts standard base64 or hexadecimal bytes for a compact CLI.
func ParseSignature(s string) ([]byte, error) {
	if b, e := base64.StdEncoding.DecodeString(s); e == nil {
		return b, nil
	}
	if b, e := hex.DecodeString(s); e == nil {
		return b, nil
	}
	return nil, errors.New("signature must be base64 or hex")
}
