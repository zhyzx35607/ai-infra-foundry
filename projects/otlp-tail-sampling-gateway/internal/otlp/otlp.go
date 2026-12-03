// Package otlp implements the gateway's deliberately small OTLP/HTTP JSON
// trace subset. Span and grouping metadata retain their original JSON so that
// selected traces can be forwarded without discarding attributes or fields
// added by a newer OTLP producer.
package otlp

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"
	"strings"
)

// Request is the OTLP ExportTraceServiceRequest envelope. Only the JSON
// encoding of resourceSpans is accepted by this gateway.
type Request struct {
	ResourceSpans []ResourceSpans `json:"resourceSpans"`
}

// ResourceSpans retains the resource, schema URL, and any unknown metadata.
type ResourceSpans struct {
	Resource   json.RawMessage `json:"resource,omitempty"`
	SchemaURL  string          `json:"schemaUrl,omitempty"`
	ScopeSpans []ScopeSpans    `json:"scopeSpans"`
	Raw        json.RawMessage `json:"-"`
}

// ScopeSpans retains instrumentation scope metadata and unknown fields.
type ScopeSpans struct {
	Scope     json.RawMessage `json:"scope,omitempty"`
	SchemaURL string          `json:"schemaUrl,omitempty"`
	Spans     []Span          `json:"spans"`
	Raw       json.RawMessage `json:"-"`
}

// Span contains the fields needed for validation and deterministic sampling.
// Raw is the full encoded span, including fields outside this subset.
type Span struct {
	TraceID            string          `json:"traceId"`
	SpanID             string          `json:"spanId"`
	ParentSpanID       string          `json:"parentSpanId,omitempty"`
	Name               string          `json:"name,omitempty"`
	StartTimeUnixNano  uint64          `json:"startTimeUnixNano,string"`
	EndTimeUnixNano    uint64          `json:"endTimeUnixNano,string"`
	StatusCode         int32           `json:"-"`
	ErrorType          string          `json:"-"`
	HTTPStatusCode     int64           `json:"-"`
	Resource           json.RawMessage `json:"-"`
	ResourceSchemaURL  string          `json:"-"`
	Scope              json.RawMessage `json:"-"`
	ScopeSchemaURL     string          `json:"-"`
	GroupMetadataBytes int             `json:"-"`
	Raw                json.RawMessage `json:"-"`
	group              *spanGroup
}

type spanGroup struct {
	resource *ResourceSpans
	scope    *ScopeSpans
}

type spanWire struct {
	TraceID           string          `json:"traceId"`
	SpanID            string          `json:"spanId"`
	ParentSpanID      string          `json:"parentSpanId"`
	Name              string          `json:"name"`
	StartTimeUnixNano json.RawMessage `json:"startTimeUnixNano"`
	EndTimeUnixNano   json.RawMessage `json:"endTimeUnixNano"`
	Attributes        []attribute     `json:"attributes"`
	Status            struct {
		Code json.RawMessage `json:"code"`
	} `json:"status"`
}

type attribute struct {
	Key   string          `json:"key"`
	Value json.RawMessage `json:"value"`
}

// Parse validates an OTLP JSON request, including all trace and span IDs.
// ProtoJSON uint64 fields may be decimal strings; decimal JSON numbers are
// also accepted for interoperability with common OTLP emitters. Status codes
// accept the canonical OTLP enum names and numeric values.
func Parse(data []byte) (Request, error) {
	var req Request
	// Unknown OTLP fields are intentionally allowed at every level and retained
	// in Raw to remain forward-compatible with newer exporters.
	if err := json.Unmarshal(data, &req); err != nil {
		return Request{}, fmt.Errorf("decode OTLP JSON: %w", err)
	}
	for ri := range req.ResourceSpans {
		sourceResource := &req.ResourceSpans[ri]
		// A sampled span must not retain its siblings through a group pointer.
		// Group descriptors hold only resource metadata, never nested spans.
		resource := &ResourceSpans{
			Resource:  sourceResource.Resource,
			SchemaURL: sourceResource.SchemaURL,
			Raw:       withoutField(sourceResource.Raw, "scopeSpans"),
		}
		for si := range sourceResource.ScopeSpans {
			sourceScope := &sourceResource.ScopeSpans[si]
			scope := &ScopeSpans{
				Scope:     sourceScope.Scope,
				SchemaURL: sourceScope.SchemaURL,
				Raw:       withoutField(sourceScope.Raw, "spans"),
			}
			for pi := range sourceScope.Spans {
				span := &sourceScope.Spans[pi]
				if err := validateSpan(span); err != nil {
					return Request{}, fmt.Errorf("resourceSpans[%d].scopeSpans[%d].spans[%d]: %w", ri, si, pi, err)
				}
				span.group = &spanGroup{resource: resource, scope: scope}
				span.Resource = resource.Resource
				span.ResourceSchemaURL = resource.SchemaURL
				span.Scope = scope.Scope
				span.ScopeSchemaURL = scope.SchemaURL
				span.GroupMetadataBytes = len(resource.Raw) + len(scope.Raw) + len(resource.Resource) + len(scope.Scope)
			}
		}
	}
	return req, nil
}

func validateSpan(span *Span) error {
	if !ValidTraceID(span.TraceID) {
		return fmt.Errorf("traceId must be 32 hexadecimal characters and non-zero")
	}
	if !ValidSpanID(span.SpanID) {
		return fmt.Errorf("spanId must be 16 hexadecimal characters and non-zero")
	}
	if span.ParentSpanID != "" && !ValidSpanID(span.ParentSpanID) {
		return fmt.Errorf("parentSpanId must be empty or 16 hexadecimal characters and non-zero")
	}
	var err error
	if span.StartTimeUnixNano, err = parseUint(span.Raw, "startTimeUnixNano"); err != nil {
		return fmt.Errorf("invalid startTimeUnixNano: %w", err)
	}
	if span.EndTimeUnixNano, err = parseUint(span.Raw, "endTimeUnixNano"); err != nil {
		return fmt.Errorf("invalid endTimeUnixNano: %w", err)
	}
	if span.EndTimeUnixNano < span.StartTimeUnixNano {
		return errors.New("endTimeUnixNano precedes startTimeUnixNano")
	}
	return nil
}

func parseUint(raw json.RawMessage, field string) (uint64, error) {
	var value json.RawMessage
	var object map[string]json.RawMessage
	if err := json.Unmarshal(raw, &object); err != nil {
		return 0, err
	}
	value = object[field]
	if len(value) == 0 || bytes.Equal(value, []byte("null")) {
		return 0, errors.New("field is required")
	}
	var text string
	if value[0] == '"' {
		if err := json.Unmarshal(value, &text); err != nil {
			return 0, err
		}
	} else {
		text = string(value)
	}
	if text == "" || strings.TrimSpace(text) != text || strings.HasPrefix(text, "+") || strings.HasPrefix(text, "-") {
		return 0, errors.New("expected unsigned decimal integer")
	}
	return strconv.ParseUint(text, 10, 64)
}

// ValidTraceID accepts either hex casing but rejects the all-zero ID.
func ValidTraceID(value string) bool { return validID(value, 32) }

// ValidSpanID accepts either hex casing but rejects the all-zero ID.
func ValidSpanID(value string) bool { return validID(value, 16) }

func validID(value string, size int) bool {
	if len(value) != size {
		return false
	}
	allZero := true
	for _, c := range value {
		switch {
		case c >= '0' && c <= '9':
			allZero = allZero && c == '0'
		case c >= 'a' && c <= 'f':
			allZero = false
		case c >= 'A' && c <= 'F':
			allZero = false
		default:
			return false
		}
	}
	return !allZero
}

// CanonicalTraceID normalizes a validated trace ID for grouping.
func CanonicalTraceID(value string) string { return strings.ToLower(value) }

// SpanCount returns the number of spans represented in the request.
func (r Request) SpanCount() int {
	count := 0
	for _, resource := range r.ResourceSpans {
		for _, scope := range resource.ScopeSpans {
			count += len(scope.Spans)
		}
	}
	return count
}

// RequestFromSpans rebuilds resource/scope groups for selected spans while
// preserving each source group's metadata and all unknown wire fields.
func RequestFromSpans(spans []Span) Request {
	var req Request
	resourceIndexes := make(map[*ResourceSpans]int)
	type scopeRef struct {
		resource *ResourceSpans
		scope    *ScopeSpans
	}
	scopeIndexes := make(map[scopeRef]int)
	for _, span := range spans {
		if span.group == nil || span.group.resource == nil || span.group.scope == nil {
			continue
		}
		ref := span.group
		ri, ok := resourceIndexes[ref.resource]
		if !ok {
			ri = len(req.ResourceSpans)
			resourceIndexes[ref.resource] = ri
			req.ResourceSpans = append(req.ResourceSpans, ResourceSpans{Resource: cloneRaw(ref.resource.Resource), SchemaURL: ref.resource.SchemaURL, Raw: cloneRaw(ref.resource.Raw)})
		}
		key := scopeRef{resource: ref.resource, scope: ref.scope}
		if _, ok := scopeIndexes[key]; !ok {
			scopeIndexes[key] = len(req.ResourceSpans[ri].ScopeSpans)
			req.ResourceSpans[ri].ScopeSpans = append(req.ResourceSpans[ri].ScopeSpans, ScopeSpans{Scope: cloneRaw(ref.scope.Scope), SchemaURL: ref.scope.SchemaURL, Raw: cloneRaw(ref.scope.Raw)})
		}
		si := scopeIndexes[key]
		clone := span
		clone.Raw = cloneRaw(span.Raw)
		req.ResourceSpans[ri].ScopeSpans[si].Spans = append(req.ResourceSpans[ri].ScopeSpans[si].Spans, clone)
	}
	return req
}

func cloneRaw(value json.RawMessage) json.RawMessage {
	return append(json.RawMessage(nil), value...)
}

func withoutField(raw json.RawMessage, key string) json.RawMessage {
	if len(raw) == 0 {
		return nil
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(raw, &fields); err != nil {
		return nil
	}
	delete(fields, key)
	result, err := json.Marshal(fields)
	if err != nil {
		return nil
	}
	return result
}

func (r *ResourceSpans) UnmarshalJSON(data []byte) error {
	type wire struct {
		Resource   json.RawMessage `json:"resource"`
		SchemaURL  string          `json:"schemaUrl"`
		ScopeSpans []ScopeSpans    `json:"scopeSpans"`
	}
	var decoded wire
	if err := json.Unmarshal(data, &decoded); err != nil {
		return err
	}
	r.Resource, r.SchemaURL, r.ScopeSpans, r.Raw = decoded.Resource, decoded.SchemaURL, decoded.ScopeSpans, cloneRaw(data)
	return nil
}

func (r ResourceSpans) MarshalJSON() ([]byte, error) {
	return replaceField(r.Raw, "scopeSpans", r.ScopeSpans, struct {
		Resource   json.RawMessage `json:"resource,omitempty"`
		SchemaURL  string          `json:"schemaUrl,omitempty"`
		ScopeSpans []ScopeSpans    `json:"scopeSpans"`
	}{r.Resource, r.SchemaURL, r.ScopeSpans})
}

func (s *ScopeSpans) UnmarshalJSON(data []byte) error {
	type wire struct {
		Scope     json.RawMessage `json:"scope"`
		SchemaURL string          `json:"schemaUrl"`
		Spans     []Span          `json:"spans"`
	}
	var decoded wire
	if err := json.Unmarshal(data, &decoded); err != nil {
		return err
	}
	s.Scope, s.SchemaURL, s.Spans, s.Raw = decoded.Scope, decoded.SchemaURL, decoded.Spans, cloneRaw(data)
	return nil
}

func (s ScopeSpans) MarshalJSON() ([]byte, error) {
	return replaceField(s.Raw, "spans", s.Spans, struct {
		Scope     json.RawMessage `json:"scope,omitempty"`
		SchemaURL string          `json:"schemaUrl,omitempty"`
		Spans     []Span          `json:"spans"`
	}{s.Scope, s.SchemaURL, s.Spans})
}

func (s *Span) UnmarshalJSON(data []byte) error {
	var decoded spanWire
	if err := json.Unmarshal(data, &decoded); err != nil {
		return err
	}
	start, err := parseUint(data, "startTimeUnixNano")
	if err != nil {
		return fmt.Errorf("invalid startTimeUnixNano: %w", err)
	}
	end, err := parseUint(data, "endTimeUnixNano")
	if err != nil {
		return fmt.Errorf("invalid endTimeUnixNano: %w", err)
	}
	s.TraceID = decoded.TraceID
	s.SpanID = decoded.SpanID
	s.ParentSpanID = decoded.ParentSpanID
	s.Name = decoded.Name
	s.StartTimeUnixNano = start
	s.EndTimeUnixNano = end
	status, err := parseStatusCode(decoded.Status.Code)
	if err != nil {
		return fmt.Errorf("invalid status.code: %w", err)
	}
	s.StatusCode = status
	s.Raw = cloneRaw(data)
	for _, attr := range decoded.Attributes {
		switch attr.Key {
		case "error.type":
			s.ErrorType = stringAttribute(attr.Value)
		case "http.response.status_code":
			s.HTTPStatusCode, _ = integerAttribute(attr.Value)
		}
	}
	return nil
}

func parseStatusCode(raw json.RawMessage) (int32, error) {
	if len(raw) == 0 || bytes.Equal(raw, []byte("null")) {
		return 0, nil
	}
	text := string(raw)
	if raw[0] == '"' {
		if err := json.Unmarshal(raw, &text); err != nil {
			return 0, err
		}
		switch text {
		case "STATUS_CODE_UNSET":
			return 0, nil
		case "STATUS_CODE_OK":
			return 1, nil
		case "STATUS_CODE_ERROR":
			return 2, nil
		}
	}
	value, err := strconv.ParseInt(text, 10, 32)
	if err != nil {
		return 0, errors.New("expected STATUS_CODE_UNSET, STATUS_CODE_OK, STATUS_CODE_ERROR, or an int32 enum value")
	}
	return int32(value), nil
}

func (s Span) MarshalJSON() ([]byte, error) {
	if len(s.Raw) != 0 {
		return cloneRaw(s.Raw), nil
	}
	type wire struct {
		TraceID           string `json:"traceId"`
		SpanID            string `json:"spanId"`
		ParentSpanID      string `json:"parentSpanId,omitempty"`
		Name              string `json:"name,omitempty"`
		StartTimeUnixNano uint64 `json:"startTimeUnixNano,string"`
		EndTimeUnixNano   uint64 `json:"endTimeUnixNano,string"`
	}
	return json.Marshal(wire{s.TraceID, s.SpanID, s.ParentSpanID, s.Name, s.StartTimeUnixNano, s.EndTimeUnixNano})
}

func replaceField(raw json.RawMessage, key string, value any, fallback any) ([]byte, error) {
	if len(raw) == 0 {
		return json.Marshal(fallback)
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(raw, &fields); err != nil {
		return nil, err
	}
	encoded, err := json.Marshal(value)
	if err != nil {
		return nil, err
	}
	fields[key] = encoded
	return json.Marshal(fields)
}

func stringAttribute(raw json.RawMessage) string {
	var value struct {
		StringValue string `json:"stringValue"`
	}
	_ = json.Unmarshal(raw, &value)
	return value.StringValue
}

func integerAttribute(raw json.RawMessage) (int64, error) {
	var value struct {
		IntValue json.RawMessage `json:"intValue"`
	}
	if err := json.Unmarshal(raw, &value); err != nil {
		return 0, err
	}
	text := strings.Trim(string(value.IntValue), `"`)
	return strconv.ParseInt(text, 10, 64)
}
