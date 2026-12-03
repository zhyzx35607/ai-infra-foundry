package sampler

import (
	"encoding/json"
	"strings"
	"testing"
	"time"

	"otlp-tail-sampling-gateway/internal/otlp"
)

func TestDeadlineAssemblyLateSpansAndResourcePreservation(t *testing.T) {
	traceID := "0123456789abcdef0123456789abcdef"
	payload := []byte(`{"resourceSpans":[` +
		`{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"one"}}],"deployment":"a"},"scopeSpans":[{"scope":{"name":"lib-one","version":"1"},"schemaUrl":"scope-one","extraScope":1,"spans":[` +
		`{"traceId":"` + traceID + `","spanId":"0000000000000001","name":"child","startTimeUnixNano":"20","endTimeUnixNano":"50","status":{"code":"STATUS_CODE_UNSET"}},` +
		`{"traceId":"fedcba9876543210fedcba9876543210","spanId":"0000000000000001","startTimeUnixNano":"1","endTimeUnixNano":"2"}] }]},` +
		`{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"two"}}],"deployment":"b"},"schemaUrl":"resource-two","scopeSpans":[{"scope":{"name":"lib-two"},"spans":[` +
		`{"traceId":"` + traceID + `","spanId":"0000000000000002","startTimeUnixNano":"10","endTimeUnixNano":"40","status":{"code":"STATUS_CODE_ERROR","message":"failed"}}]}]}]}`)
	req, err := otlp.Parse(payload)
	if err != nil {
		t.Fatal(err)
	}
	start := time.Unix(100, 0)
	engine := New(Config{
		DecisionWait:      time.Second,
		MaxResidentTraces: 8,
		MaxResidentBytes:  1 << 20,
		DurationThreshold: time.Hour,
	})
	decisions, ingested := engine.Ingest(req, start)
	if len(decisions) != 0 || ingested.RejectedSpans != 0 {
		t.Fatalf("early result decisions=%d ingest=%+v", len(decisions), ingested)
	}
	if stats := engine.Stats(); stats.ResidentTraces != 2 || stats.ResidentBytes == 0 || stats.PeakResidentTraces != 2 {
		t.Fatalf("unexpected resident stats: %+v", stats)
	}
	decisions = engine.Advance(start.Add(time.Second))
	if len(decisions) != 2 {
		t.Fatalf("deadline produced %d decisions, want 2", len(decisions))
	}
	var sampled *Decision
	for i := range decisions {
		if decisions[i].TraceID == traceID {
			sampled = &decisions[i]
		}
	}
	if sampled == nil || !sampled.Sampled || sampled.Reason != "error" || sampled.Request.SpanCount() != 2 {
		t.Fatalf("error decision lost assembled spans: %+v", sampled)
	}
	if len(sampled.Request.ResourceSpans) != 2 {
		t.Fatalf("selected trace has %d resource groups, want 2", len(sampled.Request.ResourceSpans))
	}
	wire, err := json.Marshal(sampled.Request)
	if err != nil {
		t.Fatal(err)
	}
	if got := string(wire); !containsAll(got, `"deployment":"a"`, `"deployment":"b"`, `"extraScope":1`, `"schemaUrl":"resource-two"`) {
		t.Fatalf("reconstructed export lost resource/scope metadata: %s", got)
	}

	late, err := otlp.Parse([]byte(`{"resourceSpans":[{"scopeSpans":[{"spans":[{"traceId":"` + traceID + `","spanId":"0000000000000003","startTimeUnixNano":"1","endTimeUnixNano":"2"}]}]}]}`))
	if err != nil {
		t.Fatal(err)
	}
	_, result := engine.Ingest(late, start.Add(2*time.Second))
	if result.RejectedSpans != 1 || result.Message == "" || engine.Stats().LateSpanDrops != 1 {
		t.Fatalf("late span was not explicitly dropped: result=%+v stats=%+v", result, engine.Stats())
	}
	if stats := engine.Stats(); stats.ResidentTraces != 0 || stats.ResidentBytes != 0 {
		t.Fatalf("completed traces remain resident: %+v", stats)
	}
}

func TestTraceAndByteCapsWithDeterministicPolicy(t *testing.T) {
	first := `{"traceId":"00000000000000000000000000000001","spanId":"0000000000000001","startTimeUnixNano":"1","endTimeUnixNano":"2"}`
	second := `{"traceId":"00000000000000000000000000000002","spanId":"0000000000000002","startTimeUnixNano":"1","endTimeUnixNano":"2"}`
	makeRequest := func(t *testing.T, spans string) otlp.Request {
		t.Helper()
		req, err := otlp.Parse([]byte(`{"resourceSpans":[{"resource":{"attributes":[]},"scopeSpans":[{"scope":{"name":"test"},"spans":[` + spans + `]}]}]}`))
		if err != nil {
			t.Fatal(err)
		}
		return req
	}
	start := time.Unix(200, 0)
	byTrace := New(Config{DecisionWait: time.Second, MaxResidentTraces: 1, MaxResidentBytes: 1 << 20, ProbabilityPPM: 1_000_000})
	_, result := byTrace.Ingest(makeRequest(t, first+","+second), start)
	if result.RejectedSpans != 1 || byTrace.Stats().OverloadTraceDrops != 1 || byTrace.Stats().PeakResidentTraces != 1 {
		t.Fatalf("trace-cap shedding mismatch: result=%+v stats=%+v", result, byTrace.Stats())
	}
	decisions := byTrace.Advance(start.Add(time.Second))
	if len(decisions) != 1 || !decisions[0].Sampled || decisions[0].Reason != "probability" {
		t.Fatalf("probability=1 did not deterministically sample: %+v", decisions)
	}

	byBytes := New(Config{DecisionWait: time.Second, MaxResidentTraces: 8, MaxResidentBytes: 900})
	_, result = byBytes.Ingest(makeRequest(t, first+","+second), start)
	stats := byBytes.Stats()
	if result.RejectedSpans != 1 || stats.OverloadByteDrops != 1 || stats.ResidentBytes > 900 || stats.PeakResidentBytes > 900 {
		t.Fatalf("byte-cap shedding mismatch: result=%+v stats=%+v", result, stats)
	}
}

func containsAll(value string, fragments ...string) bool {
	for _, fragment := range fragments {
		if !strings.Contains(value, fragment) {
			return false
		}
	}
	return true
}
