package replay

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"net"
	"net/http"
	"net/url"
	"sort"
	"strings"
)

// CanonicalKey returns a stable SHA-256 key for an HTTP request. Query parameters
// are sorted, default ports are removed, and only explicitly selected headers
// participate in the key (header names are case-insensitive).
func CanonicalKey(method, rawURL string, headers http.Header, body []byte, includeHeaders []string) (string, error) {
	u, err := url.Parse(rawURL)
	if err != nil || u.Scheme == "" || u.Host == "" {
		return "", errors.New("request URL must be absolute")
	}
	u.Scheme = strings.ToLower(u.Scheme)
	u.Host = canonicalHost(u)
	u.Fragment = ""
	query := u.Query()
	for key := range query {
		values := query[key]
		sort.Strings(values)
		query[key] = values
	}
	u.RawQuery = query.Encode()
	path := u.EscapedPath()
	if path == "" {
		path = "/"
	}
	var b strings.Builder
	b.WriteString(strings.ToUpper(method))
	b.WriteByte('\n')
	b.WriteString(u.Scheme)
	b.WriteString("://")
	b.WriteString(u.Host)
	b.WriteString(path)
	if u.RawQuery != "" {
		b.WriteByte('?')
		b.WriteString(u.RawQuery)
	}
	b.WriteByte('\n')
	names := make([]string, 0, len(includeHeaders))
	seen := make(map[string]bool)
	for _, name := range includeHeaders {
		name = http.CanonicalHeaderKey(strings.TrimSpace(name))
		if name != "" && !seen[name] {
			seen[name] = true
			names = append(names, name)
		}
	}
	sort.Strings(names)
	for _, name := range names {
		values := headerValuesFold(headers, name)
		for i := range values {
			values[i] = strings.TrimSpace(values[i])
		}
		sort.Strings(values)
		b.WriteString(strings.ToLower(name))
		b.WriteByte(':')
		b.WriteString(strings.Join(values, ","))
		b.WriteByte('\n')
	}
	h := sha256.Sum256(body)
	b.WriteString(hex.EncodeToString(h[:]))
	key := sha256.Sum256([]byte(b.String()))
	return hex.EncodeToString(key[:]), nil
}

func headerValuesFold(headers http.Header, name string) []string {
	var values []string
	for key, entries := range headers {
		if strings.EqualFold(key, name) {
			values = append(values, entries...)
		}
	}
	return values
}

func canonicalHost(u *url.URL) string {
	host := strings.ToLower(u.Hostname())
	port := u.Port()
	if (u.Scheme == "http" && port == "80") || (u.Scheme == "https" && port == "443") {
		port = ""
	}
	if port != "" {
		return net.JoinHostPort(host, port)
	}
	if strings.Contains(host, ":") { // IPv6 literal
		return "[" + host + "]"
	}
	return host
}
