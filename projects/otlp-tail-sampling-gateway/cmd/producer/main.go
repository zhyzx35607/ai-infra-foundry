// Command producer sends local OTLP/HTTP JSON scenarios to a running gateway.
package main

import (
	"bytes"
	"context"
	"flag"
	"fmt"
	"io"
	"log"
	"net/http"
	"strings"
	"time"

	"otlp-tail-sampling-gateway/cmd/internal/demo"
)

func main() {
	url := flag.String("url", "http://127.0.0.1:4318/v1/traces", "gateway OTLP/HTTP traces endpoint")
	traces := flag.Int("traces", 20, "number of two-span traces to send")
	decisionWait := flag.Duration("decision-wait", 5*time.Second, "gateway decision wait; trace 0 is completed after this timeout")
	clientTimeout := flag.Duration("client-timeout", 10*time.Second, "HTTP request timeout")
	flag.Parse()
	if *traces < 1 || *decisionWait <= 0 || *clientTimeout <= 0 {
		log.Fatal("--traces, --decision-wait, and --client-timeout must be positive")
	}
	if strings.TrimSpace(*url) == "" {
		log.Fatal("--url must not be empty")
	}
	client := &http.Client{Timeout: *clientTimeout}
	started := time.Now()
	requests := 0
	post := func(trace uint64, spans ...demo.Span) error {
		body, err := demo.Request(spans...)
		if err != nil {
			return err
		}
		ctx, cancel := context.WithTimeout(context.Background(), *clientTimeout)
		defer cancel()
		req, err := http.NewRequestWithContext(ctx, http.MethodPost, *url, bytes.NewReader(body))
		if err != nil {
			return err
		}
		req.Header.Set("Content-Type", "application/json")
		resp, err := client.Do(req)
		if err != nil {
			return err
		}
		defer resp.Body.Close()
		_, _ = io.Copy(io.Discard, resp.Body)
		requests++
		if resp.StatusCode/100 != 2 {
			return fmt.Errorf("trace %d rejected: %s", trace, resp.Status)
		}
		return nil
	}

	var delayedRoot demo.Span
	for i := 0; i < *traces; i++ {
		n := uint64(i)
		errorTrace := i%10 == 0
		// Arrival order is child then root while the timestamps place the root
		// first. This exercises assembly of out-of-order spans.
		child := demo.MakeSpan(n, 1, "child", 1_000_000_000, 4_000_000, errorTrace)
		child.ParentSpanID = demo.SpanID(0)
		if err := post(n, child); err != nil {
			log.Fatal(err)
		}
		root := demo.MakeSpan(n, 0, "root", 1_000_000_000, 9_000_000, false)
		if i == 0 {
			// Hold the root back until the partial trace times out, then deliver
			// it and another span as late arrivals.
			delayedRoot = root
			continue
		}
		if err := post(n, root); err != nil {
			log.Fatal(err)
		}
	}
	time.Sleep(*decisionWait + 50*time.Millisecond)
	if err := post(0, delayedRoot); err != nil {
		log.Fatal(err)
	}
	late := demo.MakeSpan(0, 2, "late-arrival", 1_000_000_000, 15_000_000, false)
	late.ParentSpanID = demo.SpanID(0)
	if err := post(0, late); err != nil {
		log.Fatal(err)
	}
	fmt.Printf("sent traces=%d requests=%d duration=%s timeout_scenario=true\n", *traces, requests, time.Since(started).Round(time.Millisecond))
}
