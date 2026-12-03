package otlp

import (
	"encoding/json"
	"strings"
	"testing"
)

const validRequest = `{"resourceSpans":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"checkout"}}]},"schemaUrl":"resource-schema","vendorResource":"kept","scopeSpans":[{"scope":{"name":"instrumented"},"schemaUrl":"scope-schema","vendorScope":7,"spans":[{"traceId":"0123456789abcdef0123456789ABCDEF","spanId":"0123456789ABCDEF","name":"GET /","startTimeUnixNano":"100","endTimeUnixNano":"250","attributes":[{"key":"error.type","value":{"stringValue":"timeout"}},{"key":"http.response.status_code","value":{"intValue":"503"}}],"status":{"code":"STATUS_CODE_ERROR"},"vendorSpan":{"x":true}}]}]}]}`

func TestParseAndRebuildPreservesGroupsAndUnknownFields(t *testing.T) {
	req, err := Parse([]byte(validRequest))
	if err != nil {
		t.Fatal(err)
	}
	if req.SpanCount() != 1 {
		t.Fatalf("SpanCount() = %d", req.SpanCount())
	}
	span := req.ResourceSpans[0].ScopeSpans[0].Spans[0]
	if span.StatusCode != 2 || span.ErrorType != "timeout" || span.HTTPStatusCode != 503 {
		t.Fatalf("policy fields not decoded: status=%d type=%q http=%d", span.StatusCode, span.ErrorType, span.HTTPStatusCode)
	}
	if CanonicalTraceID(span.TraceID) != "0123456789abcdef0123456789abcdef" {
		t.Fatalf("unexpected canonical trace ID: %s", CanonicalTraceID(span.TraceID))
	}
	if strings.Contains(string(span.group.resource.Raw), "scopeSpans") || strings.Contains(string(span.group.scope.Raw), `"spans"`) {
		t.Fatal("span group metadata retains sibling span arrays")
	}
	output, err := json.Marshal(RequestFromSpans([]Span{span}))
	if err != nil {
		t.Fatal(err)
	}
	for _, preserved := range []string{"vendorResource", "vendorScope", "vendorSpan", "resource-schema", "scope-schema"} {
		if !strings.Contains(string(output), preserved) {
			t.Errorf("reconstructed request lost %q: %s", preserved, output)
		}
	}
}

func TestStatusCodeAcceptsProtoJSONNamesAndNumbers(t *testing.T) {
	for _, test := range []struct {
		value string
		want  int32
	}{
		{`"STATUS_CODE_UNSET"`, 0},
		{`"STATUS_CODE_OK"`, 1},
		{`"STATUS_CODE_ERROR"`, 2},
		{`2`, 2},
	} {
		got, err := parseStatusCode(json.RawMessage(test.value))
		if err != nil || got != test.want {
			t.Fatalf("parseStatusCode(%s) = %d, %v; want %d", test.value, got, err, test.want)
		}
	}
}

func TestParseRejectsInvalidIdentifiersAndTimes(t *testing.T) {
	tests := []struct {
		name string
		edit func(string) string
	}{
		{"zero trace ID", func(s string) string {
			return strings.Replace(s, "0123456789abcdef0123456789ABCDEF", "00000000000000000000000000000000", 1)
		}},
		{"bad span ID", func(s string) string { return strings.Replace(s, "0123456789ABCDEF", "zz23456789ABCDEF", 1) }},
		{"reversed time", func(s string) string {
			return strings.Replace(s, `"endTimeUnixNano":"250"`, `"endTimeUnixNano":"99"`, 1)
		}},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			if _, err := Parse([]byte(tc.edit(validRequest))); err == nil {
				t.Fatal("expected validation error")
			}
		})
	}
}

func TestIdentifierValidation(t *testing.T) {
	if !ValidTraceID("0123456789abcdef0123456789abcdef") || !ValidSpanID("ABCDEF0123456789") {
		t.Fatal("valid hexadecimal identifiers rejected")
	}
	if ValidTraceID(strings.Repeat("0", 32)) || ValidSpanID("1234") {
		t.Fatal("invalid identifier accepted")
	}
}
