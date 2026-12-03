package demo

import (
	"encoding/json"
	"fmt"
	"strconv"
)

// Span is the small OTLP/HTTP JSON subset used by the local producer. OTLP
// encodes 64-bit integer fields as decimal strings in its JSON mapping.
type Span struct {
	TraceID           string      `json:"traceId"`
	SpanID            string      `json:"spanId"`
	ParentSpanID      string      `json:"parentSpanId,omitempty"`
	Name              string      `json:"name"`
	Kind              int         `json:"kind,omitempty"`
	StartTimeUnixNano string      `json:"startTimeUnixNano"`
	EndTimeUnixNano   string      `json:"endTimeUnixNano"`
	Attributes        []Attribute `json:"attributes,omitempty"`
	Status            Status      `json:"status,omitempty"`
}

type Attribute struct {
	Key   string `json:"key"`
	Value any    `json:"value"`
}

type Status struct {
	Code    int    `json:"code,omitempty"`
	Message string `json:"message,omitempty"`
}

type request struct {
	ResourceSpans []resourceSpans `json:"resourceSpans"`
}

type resourceSpans struct {
	Resource   resource    `json:"resource"`
	ScopeSpans []scopeSpan `json:"scopeSpans"`
}

type resource struct {
	Attributes []Attribute `json:"attributes"`
}

type scopeSpan struct {
	Scope scope  `json:"scope"`
	Spans []Span `json:"spans"`
}

type scope struct {
	Name    string `json:"name"`
	Version string `json:"version,omitempty"`
}

// Request encodes spans as one resource/scope group, preserving those OTLP
// boundaries in every generated request.
func Request(spans ...Span) ([]byte, error) {
	return RequestWithService("local-producer", spans...)
}

func RequestWithService(service string, spans ...Span) ([]byte, error) {
	return json.Marshal(request{ResourceSpans: []resourceSpans{{
		Resource:   resource{Attributes: []Attribute{{Key: "service.name", Value: map[string]string{"stringValue": service}}}},
		ScopeSpans: []scopeSpan{{Scope: scope{Name: "otlp-tail-sampling-gateway.demo", Version: "1"}, Spans: spans}},
	}}})
}

func TraceID(n uint64) string { return fmt.Sprintf("%032x", n+1) }
func SpanID(n uint64) string  { return fmt.Sprintf("%016x", n+1) }

// MakeSpan builds a valid OTLP span with deterministic nanosecond times.
func MakeSpan(trace, span uint64, name string, start, duration uint64, errorSpan bool) Span {
	s := Span{TraceID: TraceID(trace), SpanID: SpanID(span), Name: name, Kind: 1,
		StartTimeUnixNano: strconv.FormatUint(start, 10), EndTimeUnixNano: strconv.FormatUint(start+duration, 10)}
	if errorSpan {
		s.Status = Status{Code: 2, Message: "demonstration error"}
	}
	return s
}
