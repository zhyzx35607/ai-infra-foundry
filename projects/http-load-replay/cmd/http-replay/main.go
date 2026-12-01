package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	replay "http-load-replay"
)

func main() {
	tracePath := flag.String("trace", "", "bounded JSONL trace path")
	url := flag.String("url", "", "target base URL")
	fixture := flag.Bool("fixture", false, "serve the local fixture instead of replaying")
	listen := flag.String("listen", "127.0.0.1:8088", "fixture listen address")
	speed := flag.Float64("speed", 1, "replay speed multiplier")
	concurrency := flag.Int("concurrency", 1, "maximum simultaneous requests")
	format := flag.String("format", "json", "output format: json or text")
	flag.Parse()
	if *fixture {
		http.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "application/json")
			fmt.Fprintf(w, `{"id":%q}`, r.Header.Get("X-Replay-ID"))
		})
		log.Fatal(http.ListenAndServe(*listen, nil))
		return
	}
	if *tracePath == "" || *url == "" {
		log.Fatal("-trace and -url are required")
	}
	f, err := os.Open(*tracePath)
	if err != nil {
		log.Fatal(err)
	}
	defer f.Close()
	requests, err := replay.ReadTrace(f, replay.DefaultMaxTraceBytes, replay.DefaultMaxRequests, replay.DefaultMaxBodyBytes)
	if err != nil {
		log.Fatal(err)
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	summary, runErr := replay.Replay(ctx, requests, replay.Config{BaseURL: strings.TrimRight(*url, "/"), Speed: *speed, Concurrency: *concurrency})
	summary.Results = nil
	switch *format {
	case "json":
		err = json.NewEncoder(os.Stdout).Encode(summary)
	case "text":
		fmt.Printf("requests=%d completed=%d status=%d timeouts=%d transport_errors=%d throughput=%.2f req/s max_in_flight=%d p50=%s p95=%s p99=%s\n", summary.Requests, summary.Completed, summary.Status, summary.Timeouts, summary.TransportErrors, summary.Throughput, summary.MaxInFlight, summary.Latency.P50, summary.Latency.P95, summary.Latency.P99)
	case "csv":
		fmt.Println("requests,completed,status,timeouts,transport_errors,throughput,max_in_flight,p50_ns,p95_ns,p99_ns")
		fmt.Printf("%d,%d,%d,%d,%d,%.3f,%d,%d,%d,%d\n", summary.Requests, summary.Completed, summary.Status, summary.Timeouts, summary.TransportErrors, summary.Throughput, summary.MaxInFlight, summary.Latency.P50, summary.Latency.P95, summary.Latency.P99)
	default:
		log.Fatalf("unknown format %q", *format)
	}
	if err != nil {
		log.Fatal(err)
	}
	if runErr != nil {
		log.Fatal(runErr)
	}
	_ = time.Second
}
