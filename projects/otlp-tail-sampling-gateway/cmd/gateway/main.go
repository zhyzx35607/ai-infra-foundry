// Command gateway is a bounded OTLP/HTTP JSON tail-sampling receiver.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"sync"
	"syscall"
	"time"

	"otlp-tail-sampling-gateway/internal/exporter"
	"otlp-tail-sampling-gateway/internal/httpapi"
	"otlp-tail-sampling-gateway/internal/otlp"
	"otlp-tail-sampling-gateway/internal/sampler"
)

func main() {
	listen := flag.String("listen", ":4318", "HTTP listen address")
	upstream := flag.String("upstream", "http://127.0.0.1:4319/v1/traces", "upstream OTLP/HTTP JSON traces URL")
	maxBody := flag.Int64("max-body-bytes", 4<<20, "maximum accepted request body bytes")
	decisionWait := flag.Duration("decision-wait", 5*time.Second, "time to assemble a trace from its first accepted span")
	maxResidentTraces := flag.Int("max-resident-traces", 10000, "maximum concurrently assembled traces")
	maxResidentBytes := flag.Int64("max-resident-bytes", 64<<20, "maximum accounted trace assembly bytes")
	lateTTL := flag.Duration("late-span-ttl", 2*time.Minute, "how long a bounded tombstone rejects spans after decision")
	maxLateTraces := flag.Int("max-late-traces", 20000, "maximum recently closed trace IDs retained")
	durationThreshold := flag.Duration("duration-threshold", 5*time.Second, "sample traces at or above this duration; zero disables")
	probabilityPPM := flag.Uint("probability-ppm", 10000, "deterministic trace-ID probability in parts per million")
	queueCapacity := flag.Int("export-queue-capacity", 1024, "maximum queued upstream request items")
	queueBytes := flag.Int64("export-queue-bytes", 32<<20, "maximum queued serialized request bytes")
	batchRequests := flag.Int("export-batch-requests", 64, "maximum OTLP requests merged into an upstream batch")
	batchTraces := flag.Int("export-batch-traces", 1024, "maximum traces per upstream batch")
	batchSpans := flag.Int("export-batch-spans", 10000, "maximum spans per upstream batch")
	batchBytes := flag.Int64("export-batch-bytes", 4<<20, "maximum serialized bytes per upstream batch")
	upstreamTimeout := flag.Duration("upstream-timeout", 5*time.Second, "timeout for each upstream attempt")
	retries := flag.Int("upstream-retries", 2, "retry limit for transient upstream failures")
	backoff := flag.Duration("upstream-backoff", 50*time.Millisecond, "base delay between upstream retries")
	readTimeout := flag.Duration("read-timeout", 15*time.Second, "maximum time to read the full incoming request")
	flag.Parse()
	if *maxBody <= 0 || *maxResidentTraces <= 0 || *maxResidentBytes <= 0 || *probabilityPPM > 1_000_000 || *readTimeout <= 0 {
		log.Fatal("body and resident limits and read-timeout must be positive; probability-ppm must be in [0,1000000]")
	}
	if *retries < 0 {
		log.Fatal("upstream-retries cannot be negative")
	}

	engine := sampler.New(sampler.Config{
		DecisionWait:      *decisionWait,
		MaxResidentTraces: *maxResidentTraces,
		MaxResidentBytes:  *maxResidentBytes,
		ProbabilityPPM:    uint32(*probabilityPPM),
		DurationThreshold: *durationThreshold,
		LateSpanTTL:       *lateTTL,
		MaxLateTraces:     *maxLateTraces,
	})
	forwarder, err := exporter.New(exporter.Config{
		Endpoint:         *upstream,
		QueueCapacity:    *queueCapacity,
		QueueBytes:       *queueBytes,
		MaxBatchRequests: *batchRequests,
		MaxBatchTraces:   *batchTraces,
		MaxBatchSpans:    *batchSpans,
		MaxBatchBytes:    *batchBytes,
		Timeout:          *upstreamTimeout,
		Retries:          *retries,
		Backoff:          *backoff,
	})
	if err != nil {
		log.Fatalf("configure exporter: %v", err)
	}

	forward := func(decisions []sampler.Decision) {
		for _, decision := range decisions {
			if decision.Sampled && !forwarder.Submit(decision.Request) {
				log.Printf("export queue dropped sampled trace %s (reason=%s)", decision.TraceID, decision.Reason)
			}
		}
	}
	tracesHandler := httpapi.Handler{
		MaxBodyBytes: *maxBody,
		Ingest: func(_ context.Context, request otlp.Request) (httpapi.IngestResult, error) {
			decisions, result := engine.Ingest(request, time.Now())
			forward(decisions)
			return httpapi.IngestResult{RejectedSpans: result.RejectedSpans, Message: result.Message}, nil
		},
	}
	mux := http.NewServeMux()
	mux.Handle("/v1/traces", tracesHandler)
	mux.HandleFunc("/healthz", func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		_, _ = fmt.Fprintln(w, "ok")
	})
	mux.HandleFunc("/metrics", func(w http.ResponseWriter, _ *http.Request) {
		writeMetrics(w, engine.Stats(), forwarder.Stats())
	})
	var activeHandlers sync.WaitGroup
	trackedHandler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		activeHandlers.Add(1)
		defer activeHandlers.Done()
		mux.ServeHTTP(w, r)
	})
	server := &http.Server{
		Addr:              *listen,
		Handler:           trackedHandler,
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       *readTimeout,
		IdleTimeout:       60 * time.Second,
		MaxHeaderBytes:    1 << 20,
	}

	stopSweep := make(chan struct{})
	sweepDone := make(chan struct{})
	go func() {
		defer close(sweepDone)
		ticker := time.NewTicker(25 * time.Millisecond)
		defer ticker.Stop()
		for {
			select {
			case now := <-ticker.C:
				forward(engine.Advance(now))
			case <-stopSweep:
				return
			}
		}
	}()

	serveErr := make(chan error, 1)
	go func() {
		log.Printf("OTLP JSON tail-sampling gateway listening on %s; upstream=%s", *listen, *upstream)
		serveErr <- server.ListenAndServe()
	}()
	signalCtx, stopSignals := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stopSignals()
	select {
	case <-signalCtx.Done():
		log.Printf("shutdown signal received")
	case err := <-serveErr:
		if !errors.Is(err, http.ErrServerClosed) {
			log.Printf("HTTP server stopped: %v", err)
		}
	}

	shutdownCtx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	if err := server.Shutdown(shutdownCtx); err != nil {
		log.Printf("HTTP shutdown: %v", err)
		_ = server.Close()
	}
	// Shutdown normally waits for active requests. After its deadline, Close
	// cancels their connections; wait for their bounded handlers to exit before
	// making the final sampling pass and closing export admission.
	activeHandlers.Wait()
	close(stopSweep)
	<-sweepDone
	// A shutdown flush makes the final bounded in-memory traces eligible for a
	// policy decision. It does not make queued or in-flight exports durable.
	forward(engine.Advance(time.Now().Add(*decisionWait)))
	if err := forwarder.Close(shutdownCtx); err != nil {
		log.Printf("upstream drain incomplete: %v", err)
	}
	cancel()
	log.Printf("shutdown complete; sampler=%+v exporter=%+v", engine.Stats(), forwarder.Stats())
}

func writeMetrics(w http.ResponseWriter, sample sampler.Stats, export exporter.Stats) {
	w.Header().Set("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
	_, _ = fmt.Fprintf(w, "# TYPE gateway_resident_traces gauge\ngateway_resident_traces %d\n", sample.ResidentTraces)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_peak_resident_traces gauge\ngateway_peak_resident_traces %d\n", sample.PeakResidentTraces)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_resident_bytes gauge\ngateway_resident_bytes %d\n", sample.ResidentBytes)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_peak_resident_bytes gauge\ngateway_peak_resident_bytes %d\n", sample.PeakResidentBytes)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_sampled_traces_total counter\ngateway_sampled_traces_total %d\n", sample.SampledTraces)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_unsampled_traces_total counter\ngateway_unsampled_traces_total %d\n", sample.UnsampledTraces)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_late_span_drops_total counter\ngateway_late_span_drops_total %d\n", sample.LateSpanDrops)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_overload_trace_drops_total counter\ngateway_overload_trace_drops_total %d\n", sample.OverloadTraceDrops)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_overload_byte_drops_total counter\ngateway_overload_byte_drops_total %d\n", sample.OverloadByteDrops)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_duplicate_span_drops_total counter\ngateway_duplicate_span_drops_total %d\n", sample.DuplicateSpanDrops)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_rejected_spans_total counter\ngateway_rejected_spans_total %d\n", sample.RejectedSpans)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_error_sampled_traces_total counter\ngateway_error_sampled_traces_total %d\n", sample.ErrorSampled)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_duration_sampled_traces_total counter\ngateway_duration_sampled_traces_total %d\n", sample.DurationSampled)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_probability_sampled_traces_total counter\ngateway_probability_sampled_traces_total %d\n", sample.ProbabilitySampled)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_dropped_shutdown_total counter\ngateway_export_dropped_shutdown_total %d\n", export.DroppedShutdown)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_dropped_overload_total counter\ngateway_export_dropped_overload_total %d\n", export.DroppedOverload)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_dropped_oversize_total counter\ngateway_export_dropped_oversize_total %d\n", export.DroppedOversize)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_dropped_invalid_total counter\ngateway_export_dropped_invalid_total %d\n", export.DroppedInvalid)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_failed_requests_total counter\ngateway_export_failed_requests_total %d\n", export.FailedRequests)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_retry_attempts_total counter\ngateway_export_retry_attempts_total %d\n", export.RetryAttempts)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_exported_spans_total counter\ngateway_exported_spans_total %d\n", export.ExportedSpans)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_upstream_rejected_spans_total counter\ngateway_export_upstream_rejected_spans_total %d\n", export.UpstreamRejectedSpans)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_queue_requests gauge\ngateway_export_queue_requests %d\n", export.QueuedRequests)
	_, _ = fmt.Fprintf(w, "# TYPE gateway_export_queue_bytes gauge\ngateway_export_queue_bytes %d\n", export.QueuedBytes)
}
