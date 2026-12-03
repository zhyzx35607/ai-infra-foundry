// Command gatewaycheck exercises the real sampler and exporter against a
// deterministic, independently computed policy oracle.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/http/httptest"
	"sort"
	"sync"
	"time"

	"otlp-tail-sampling-gateway/cmd/internal/demo"
	"otlp-tail-sampling-gateway/internal/exporter"
	"otlp-tail-sampling-gateway/internal/otlp"
	"otlp-tail-sampling-gateway/internal/sampler"
)

const (
	probabilityPPM = 200_000
	durationLimit  = uint64(50_000_000)
)

type result struct {
	TraceIDs []string `json:"traceIds"`
	SpanIDs  []string `json:"spanIds"`
}

func main() {
	seed := flag.Uint64("seed", 731, "deterministic trace ID seed")
	traces := flag.Int("traces", 5000, "number of candidate traces")
	maxResident := flag.Int("max-resident-traces", 128, "sampler resident trace cap")
	maxBytes := flag.Int64("max-resident-bytes", 64<<20, "sampler resident byte cap")
	flag.Parse()
	if *traces < 1 || *maxResident < 1 || *maxBytes < 1 {
		log.Fatal("traces, max-resident-traces, and max-resident-bytes must be positive")
	}
	if *maxResident > *traces {
		*maxResident = *traces
	}

	accepted := min(*traces, *maxResident)
	base := time.Unix(1_700_000_000, 0)
	engine := sampler.New(sampler.Config{
		DecisionWait:      10 * time.Second,
		MaxResidentTraces: *maxResident,
		MaxResidentBytes:  *maxBytes,
		ProbabilityPPM:    probabilityPPM,
		DurationThreshold: time.Duration(durationLimit),
		LateSpanTTL:       time.Minute,
		MaxLateTraces:     *maxResident * 2,
	})

	rejectedBeforeDecision := 0
	for i := 0; i < *traces; i++ {
		traceNumber := *seed + uint64(i)
		id := demo.TraceID(traceNumber)
		isError := i%11 == 0
		rootDuration := uint64(10_000_000)
		if i%7 == 0 {
			rootDuration = durationLimit
		}
		child := demo.MakeSpan(traceNumber, 1, "child", 1_000_000_000, 3_000_000, false)
		child.ParentSpanID = demo.SpanID(0)
		child.Attributes = []demo.Attribute{{Key: "demo.role", Value: map[string]string{"stringValue": "child"}}}
		root := demo.MakeSpan(traceNumber, 0, "root", 1_000_000_000, rootDuration, isError)
		root.Name = "root"
		root.Attributes = []demo.Attribute{{Key: "demo.role", Value: map[string]string{"stringValue": "root"}}}
		childRequest := parse(demo.RequestWithService("service-child", child))
		rootRequest := parse(demo.RequestWithService("service-root", root))
		// The child arrives first even though its parent/root starts earlier.
		// Separate resources make export grouping preservation observable.
		decisions, rejected := engine.Ingest(childRequest, base)
		rejectedBeforeDecision += rejected.RejectedSpans
		if len(decisions) != 0 {
			log.Fatalf("trace %s decided before its deadline", id)
		}
		decisions, rejected = engine.Ingest(rootRequest, base.Add(time.Second))
		rejectedBeforeDecision += rejected.RejectedSpans
		if len(decisions) != 0 {
			log.Fatalf("trace %s decided before its deadline", id)
		}
	}
	preDeadline := engine.Stats()
	if preDeadline.PeakResidentTraces > *maxResident || preDeadline.ResidentTraces > *maxResident {
		log.Fatalf("trace residency exceeded cap: current=%d peak=%d cap=%d", preDeadline.ResidentTraces, preDeadline.PeakResidentTraces, *maxResident)
	}
	if preDeadline.ResidentTraces != accepted {
		log.Fatalf("expected %d resident traces before deadline, got %d", accepted, preDeadline.ResidentTraces)
	}
	if rejectedBeforeDecision != 2*(*traces-accepted) {
		log.Fatalf("expected %d overload-rejected spans, got %d", 2*(*traces-accepted), rejectedBeforeDecision)
	}

	decisions := engine.Advance(base.Add(11 * time.Second))
	if len(decisions) != accepted {
		log.Fatalf("expected %d deadline decisions, got %d", accepted, len(decisions))
	}
	if _, ingest := engine.Ingest(parse(demo.Request(demo.MakeSpan(*seed, 2, "late", 1_000_000_000, 1, false))), base.Add(12*time.Second)); ingest.RejectedSpans != 1 {
		log.Fatalf("late span was not rejected: %+v", ingest)
	}

	oracle := make(map[string]string, accepted)
	for i := 0; i < accepted; i++ {
		traceNumber := *seed + uint64(i)
		traceID := demo.TraceID(traceNumber)
		switch {
		case i%11 == 0:
			oracle[traceID] = "error"
		case i%7 == 0:
			oracle[traceID] = "duration"
		case probabilityBucket(traceID) < uint64(probabilityPPM):
			oracle[traceID] = "probability"
		default:
			oracle[traceID] = "none"
		}
	}

	decisionByID := make(map[string]sampler.Decision, len(decisions))
	for _, decision := range decisions {
		if _, duplicate := decisionByID[decision.TraceID]; duplicate {
			log.Fatalf("duplicate decision for trace %s", decision.TraceID)
		}
		decisionByID[decision.TraceID] = decision
		expectedReason := oracle[decision.TraceID]
		if expectedReason == "" || decision.Reason != expectedReason || decision.Sampled != (expectedReason != "none") {
			log.Fatalf("oracle mismatch trace=%s got sampled=%t reason=%s expected=%s", decision.TraceID, decision.Sampled, decision.Reason, expectedReason)
		}
		if decision.Request.SpanCount() != 2 {
			log.Fatalf("trace %s export contains %d spans, expected 2", decision.TraceID, decision.Request.SpanCount())
		}
		if decision.Sampled && len(decision.Request.ResourceSpans) != 2 {
			log.Fatalf("trace %s lost its two resource groups", decision.TraceID)
		}
	}
	if len(decisionByID) != len(oracle) {
		log.Fatalf("oracle saw %d traces, sampler decided %d", len(oracle), len(decisionByID))
	}

	var upstreamMu sync.Mutex
	exported := make(map[string][]otlp.Span)
	serviceGroups := make(map[string]int)
	collector := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.Header.Get("Content-Type") != "application/json" {
			http.Error(w, "invalid upstream request", http.StatusBadRequest)
			return
		}
		body, err := io.ReadAll(r.Body)
		if err != nil || len(body) == 0 {
			http.Error(w, "missing body", http.StatusBadRequest)
			return
		}
		request, err := otlp.Parse(body)
		if err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		upstreamMu.Lock()
		defer upstreamMu.Unlock()
		for _, resource := range request.ResourceSpans {
			var info struct {
				Attributes []struct {
					Key   string `json:"key"`
					Value struct {
						StringValue string `json:"stringValue"`
					} `json:"value"`
				} `json:"attributes"`
			}
			_ = json.Unmarshal(resource.Resource, &info)
			for _, attribute := range info.Attributes {
				if attribute.Key == "service.name" {
					serviceGroups[attribute.Value.StringValue]++
				}
			}
			for _, scope := range resource.ScopeSpans {
				for _, span := range scope.Spans {
					exported[span.TraceID] = append(exported[span.TraceID], span)
				}
			}
		}
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"partialSuccess":{}}`))
	}))
	defer collector.Close()
	forwarder, err := exporter.New(exporter.Config{
		Endpoint: collector.URL, QueueCapacity: accepted + 1, QueueBytes: *maxBytes * 4,
		MaxBatchRequests: 64, MaxBatchTraces: accepted + 1, MaxBatchSpans: accepted*2 + 1,
		MaxBatchBytes: *maxBytes * 2, Timeout: 2 * time.Second, Retries: 0,
	})
	if err != nil {
		log.Fatal(err)
	}
	for _, decision := range decisions {
		if decision.Sampled && !forwarder.Submit(decision.Request) {
			log.Fatalf("exporter rejected selected trace %s", decision.TraceID)
		}
	}
	closeCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	if err := forwarder.Close(closeCtx); err != nil {
		cancel()
		log.Fatal(err)
	}
	cancel()

	expectedExported := 0
	expectedSpans := 0
	for traceID, reason := range oracle {
		if reason == "none" {
			if _, exists := exported[traceID]; exists {
				log.Fatalf("unsampled trace %s was exported", traceID)
			}
			continue
		}
		expectedExported++
		expectedSpans += 2
		if len(exported[traceID]) != 2 {
			log.Fatalf("sampled trace %s exported %d spans", traceID, len(exported[traceID]))
		}
		seen := make(map[string]otlp.Span, len(exported[traceID]))
		for _, span := range exported[traceID] {
			seen[span.SpanID] = span
		}
		root, rootOK := seen[demo.SpanID(0)]
		child, childOK := seen[demo.SpanID(1)]
		if !rootOK || !childOK || root.Name != "root" || child.Name != "child" || child.ParentSpanID != root.SpanID {
			log.Fatalf("trace %s exported unexpected spans: root=%+v child=%+v", traceID, root, child)
		}
		if stringAttribute(root.Raw, "demo.role") != "root" || stringAttribute(child.Raw, "demo.role") != "child" {
			log.Fatalf("trace %s lost span attributes", traceID)
		}
	}
	if len(exported) != expectedExported {
		log.Fatalf("upstream received %d trace IDs, expected %d", len(exported), expectedExported)
	}
	if serviceGroups["service-child"] != expectedExported || serviceGroups["service-root"] != expectedExported {
		log.Fatalf("resource grouping lost: child groups=%d root groups=%d expected each=%d", serviceGroups["service-child"], serviceGroups["service-root"], expectedExported)
	}
	forwardStats := forwarder.Stats()
	if forwardStats.FailedRequests != 0 || forwardStats.DroppedOverload != 0 || forwardStats.ExportedSpans != uint64(expectedSpans) {
		log.Fatalf("unexpected exporter outcome: %+v", forwardStats)
	}

	final := engine.Stats()
	if final.ResidentTraces != 0 || final.ResidentBytes != 0 || final.PeakResidentTraces > *maxResident || final.PeakResidentBytes > *maxBytes {
		log.Fatalf("resident bound/final drain failure: %+v", final)
	}
	if final.LateSpanDrops == 0 || final.OverloadTraceDrops != uint64(2*(*traces-accepted)) {
		log.Fatalf("late/overload behavior mismatch: late=%d overload=%d expected overload=%d", final.LateSpanDrops, final.OverloadTraceDrops, 2*(*traces-accepted))
	}

	ids := make([]string, 0, len(exported))
	spanIDs := make([]string, 0, expectedSpans)
	for id, spans := range exported {
		ids = append(ids, id)
		for _, span := range spans {
			spanIDs = append(spanIDs, span.SpanID)
		}
	}
	sort.Strings(ids)
	sort.Strings(spanIDs)
	out := result{TraceIDs: ids, SpanIDs: spanIDs}
	encoded, _ := json.Marshal(out)
	digest := sha256.Sum256(encoded)
	fmt.Printf("gatewaycheck ok seed=%d candidates=%d decided=%d sampled=%d exported_spans=%d peak_resident_traces=%d peak_resident_bytes=%d dropped_overload=%d late_drops=%d export_ids_sha256=%x\n", *seed, *traces, accepted, expectedExported, expectedSpans, final.PeakResidentTraces, final.PeakResidentBytes, final.OverloadTraceDrops, final.LateSpanDrops, digest)
}

func parse(body []byte, err error) otlp.Request {
	if err != nil {
		log.Fatal(err)
	}
	request, err := otlp.Parse(body)
	if err != nil {
		log.Fatal(err)
	}
	return request
}

// probabilityBucket is intentionally local to this command; it does not call
// a sampler policy helper, so the expected decision remains an independent
// check of the engine's deterministic FNV-1a rule.
func probabilityBucket(traceID string) uint64 {
	const offset64 = uint64(14695981039346656037)
	const prime64 = uint64(1099511628211)
	hash := offset64
	for i := 0; i < len(traceID); i++ {
		hash ^= uint64(traceID[i])
		hash *= prime64
	}
	return hash % 1_000_000
}

func stringAttribute(raw json.RawMessage, key string) string {
	var span struct {
		Attributes []struct {
			Key   string `json:"key"`
			Value struct {
				StringValue string `json:"stringValue"`
			} `json:"value"`
		} `json:"attributes"`
	}
	if err := json.Unmarshal(raw, &span); err != nil {
		return ""
	}
	for _, attribute := range span.Attributes {
		if attribute.Key == key {
			return attribute.Value.StringValue
		}
	}
	return ""
}
