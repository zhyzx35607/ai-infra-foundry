package replay

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"net/http"
	"sort"
	"strings"
	"time"
)

type Comparison struct {
	StatusExpected     int           `json:"status_expected"`
	StatusActual       int           `json:"status_actual"`
	StatusMatch        bool          `json:"status_match"`
	Latency            time.Duration `json:"latency_ns"`
	BodyMatch          bool          `json:"body_match"`
	ExpectedBodySHA256 string        `json:"expected_body_sha256,omitempty"`
	ActualBodySHA256   string        `json:"actual_body_sha256,omitempty"`
	HeaderDifferences  []string      `json:"header_differences,omitempty"`
	Match              bool          `json:"match"`
}

func Compare(expectedStatus int, expectedHeaders http.Header, expectedBody []byte, actualStatus int, actualHeaders http.Header, actualBody []byte, latency time.Duration, ignored []string) Comparison {
	ignore := map[string]bool{}
	for _, k := range ignored {
		ignore[strings.ToLower(k)] = true
	}
	var diffs []string
	keys := map[string]bool{}
	for k := range expectedHeaders {
		keys[strings.ToLower(k)] = true
	}
	for k := range actualHeaders {
		keys[strings.ToLower(k)] = true
	}
	for k := range keys {
		if ignore[k] {
			continue
		}
		if strings.Join(headerValues(expectedHeaders, k), "\x00") != strings.Join(headerValues(actualHeaders, k), "\x00") {
			diffs = append(diffs, k)
		}
	}
	sort.Strings(diffs)
	bh := bytes.Equal(expectedBody, actualBody)
	out := Comparison{StatusExpected: expectedStatus, StatusActual: actualStatus, StatusMatch: expectedStatus == actualStatus, Latency: latency, BodyMatch: bh, HeaderDifferences: diffs, Match: expectedStatus == actualStatus && bh && len(diffs) == 0}
	if !bh {
		out.ExpectedBodySHA256 = fmt.Sprintf("%x", sha256.Sum256(expectedBody))
		out.ActualBodySHA256 = fmt.Sprintf("%x", sha256.Sum256(actualBody))
	}
	return out
}

func headerValues(h http.Header, key string) []string {
	for k, v := range h {
		if strings.EqualFold(k, key) {
			return v
		}
	}
	return nil
}
