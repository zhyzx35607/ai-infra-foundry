package main

import (
	"context"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"strconv"
	"strings"
	"syscall"
	"time"

	sampler "otel-tail-sampler"
)

func main() {
	addr := flag.String("listen", ":4318", "OTLP/HTTP listen address")
	dest := flag.String("upstream", os.Getenv("OTEL_EXPORTER_OTLP_ENDPOINT"), "upstream OTLP/HTTP traces URL")
	maxTraces := flag.Int("max-traces", 10000, "maximum buffered traces")
	maxBytes := flag.Int("max-bytes", 64<<20, "maximum buffered span bytes")
	maxTrace := flag.Int("max-trace-bytes", 1<<20, "maximum bytes per trace")
	timeout := flag.Duration("trace-timeout", 5*time.Second, "idle trace timeout")
	latency := flag.Duration("latency", 0, "keep traces whose longest span duration meets threshold")
	errorsKeep := flag.Bool("keep-errors", true, "keep traces with ERROR spans")
	statuses := flag.String("keep-status", "", "comma separated span status codes to keep")
	attrs := flag.String("keep-attribute", "", "attribute predicate in key=value form")
	rootAttrs := flag.String("keep-root-attribute", "", "root span attribute predicate in key=value form")
	sampleRate := flag.Float64("sample-rate", 0, "deterministic trace-level probability from 0 to 1")
	seed := flag.Uint64("seed", 1, "seed for deterministic probability sampling")
	overflow := flag.String("overflow", "oldest", "overflow policy: oldest or drop-newest")
	validate := flag.Bool("validate", false, "validate configuration and exit")
	flag.Parse()
	cfg := sampler.Config{Shards: 16, MaxTraces: *maxTraces, MaxBytes: *maxBytes, MaxTraceBytes: *maxTrace, TraceTimeout: *timeout, LatencyThreshold: *latency, KeepErrors: *errorsKeep, Overflow: *overflow, Attributes: map[string]string{}, RootAttributes: map[string]string{}, SampleRate: *sampleRate, Seed: *seed}
	for _, part := range strings.Split(*statuses, ",") {
		if part == "" {
			continue
		}
		n, e := strconv.ParseUint(part, 10, 64)
		if e != nil {
			log.Fatalf("invalid --keep-status %q", part)
		}
		cfg.KeepStatusCodes = append(cfg.KeepStatusCodes, n)
	}
	if *attrs != "" {
		p := strings.SplitN(*attrs, "=", 2)
		if len(p) != 2 {
			log.Fatal("--keep-attribute must be key=value")
		}
		cfg.Attributes[p[0]] = p[1]
	}
	if *rootAttrs != "" {
		p := strings.SplitN(*rootAttrs, "=", 2)
		if len(p) != 2 {
			log.Fatal("--keep-root-attribute must be key=value")
		}
		cfg.RootAttributes[p[0]] = p[1]
	}
	var output func([]byte) error
	if *dest != "" {
		output = func(body []byte) error {
			ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
			defer cancel()
			req, e := http.NewRequestWithContext(ctx, http.MethodPost, strings.TrimRight(*dest, "/")+"/v1/traces", strings.NewReader(string(body)))
			if e != nil {
				return e
			}
			req.Header.Set("Content-Type", "application/x-protobuf")
			resp, e := http.DefaultClient.Do(req)
			if e != nil {
				return e
			}
			defer resp.Body.Close()
			if resp.StatusCode/100 != 2 {
				return fmt.Errorf("upstream returned %s", resp.Status)
			}
			return nil
		}
	}
	s, err := sampler.New(cfg, output)
	if err != nil {
		log.Fatal(err)
	}
	if *validate {
		fmt.Println("configuration valid")
		_ = s.Shutdown(context.Background())
		return
	}
	mux := http.NewServeMux()
	mux.Handle("/v1/traces", s.Handler(nil))
	mux.Handle("/metrics", s.MetricsHandler())
	server := &http.Server{Addr: *addr, Handler: mux, ReadHeaderTimeout: 5 * time.Second}
	go func() {
		log.Printf("OTLP tail sampler listening on %s", *addr)
		if e := server.ListenAndServe(); e != nil && e != http.ErrServerClosed {
			log.Fatal(e)
		}
	}()
	ch := make(chan os.Signal, 1)
	signal.Notify(ch, syscall.SIGINT, syscall.SIGTERM)
	<-ch
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	_ = server.Shutdown(ctx)
	if e := s.Shutdown(ctx); e != nil {
		log.Printf("sampler shutdown: %v", e)
	}
}
