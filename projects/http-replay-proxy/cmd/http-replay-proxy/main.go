package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net/http"
	"net/url"
	"os"
	"os/signal"
	"strings"
	"syscall"

	replay "http-replay-proxy"
)

type stringsFlag []string

func (s *stringsFlag) String() string     { return strings.Join(*s, ",") }
func (s *stringsFlag) Set(v string) error { *s = append(*s, v); return nil }

func main() {
	var mode, listen, upstream, storePath, inspect string
	var maxBody, maxRecord, maxStore int64
	var keyHeaders, redactHeaders, redactPatterns stringsFlag
	flag.StringVar(&mode, "mode", "capture", "capture or replay")
	flag.StringVar(&listen, "listen", "127.0.0.1:8080", "proxy listen address")
	flag.StringVar(&upstream, "upstream", "", "upstream base URL (required in capture mode)")
	flag.StringVar(&storePath, "store", "./http-replay.jsonl", "append-only interaction store")
	flag.Int64Var(&maxBody, "max-body-bytes", 8<<20, "maximum request and response body bytes")
	flag.Int64Var(&maxRecord, "max-record-bytes", 32<<20, "maximum serialized interaction size")
	flag.Int64Var(&maxStore, "max-store-bytes", 1<<30, "maximum store size in bytes")
	flag.Var(&keyHeaders, "key-header", "request header included in canonical key (repeatable)")
	flag.Var(&redactHeaders, "redact-header", "header removed from persisted traffic (repeatable)")
	flag.Var(&redactPatterns, "redact-pattern", "body regular expression replaced before persistence (repeatable)")
	flag.StringVar(&inspect, "inspect", "", "inspect store: coverage or integrity; cannot be combined with serving")
	flag.Parse()

	if maxBody <= 0 || maxRecord <= 0 {
		log.Fatal("-max-body-bytes and -max-record-bytes must be positive")
	}
	store, err := replay.OpenStoreWithLimits(storePath, maxRecord, maxStore)
	if err != nil {
		log.Fatal(err)
	}
	defer store.Close()
	if inspect != "" {
		switch inspect {
		case "coverage":
			printJSON(map[string]any{"store": store.Stats()})
		case "integrity":
			printJSON(store.Stats())
		default:
			log.Fatalf("unknown inspection %q (use coverage or integrity)", inspect)
		}
		return
	}
	var upstreamURL *url.URL
	if upstream != "" {
		upstreamURL, err = url.Parse(upstream)
		if err != nil {
			log.Fatal(err)
		}
	}
	rules := []replay.RedactionRule{{Header: "Authorization"}, {Header: "Cookie"}, {Header: "Set-Cookie"}}
	for _, h := range redactHeaders {
		rules = append(rules, replay.RedactionRule{Header: h})
	}
	for _, p := range redactPatterns {
		rules = append(rules, replay.RedactionRule{Pattern: p})
	}
	if _, err := replay.CompileRedactionRules(rules); err != nil {
		log.Fatalf("invalid redaction pattern: %v", err)
	}
	proxy, err := replay.NewProxy(replay.Config{Mode: mode, Upstream: upstreamURL, MaxBodyBytes: maxBody, IncludeHeaders: keyHeaders, RedactionRules: rules}, store)
	if err != nil {
		log.Fatal(err)
	}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /__replay/coverage", func(w http.ResponseWriter, _ *http.Request) {
		writeJSON(w, map[string]any{"proxy": proxy.Stats(), "store": store.Stats()})
	})
	mux.HandleFunc("GET /__replay/misses", func(w http.ResponseWriter, _ *http.Request) { writeJSON(w, proxy.Stats()) })
	mux.HandleFunc("GET /__replay/integrity", func(w http.ResponseWriter, _ *http.Request) { writeJSON(w, store.Stats()) })
	mux.Handle("/", proxy)
	server := &http.Server{Addr: listen, Handler: mux}
	stop := make(chan os.Signal, 1)
	signal.Notify(stop, syscall.SIGINT, syscall.SIGTERM)
	go func() { <-stop; _ = server.Close() }()
	log.Printf("%s proxy listening on %s", mode, listen)
	if err := server.ListenAndServe(); err != nil && err != http.ErrServerClosed {
		log.Fatal(err)
	}
}

func writeJSON(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(v)
}
func printJSON(v any) {
	if err := json.NewEncoder(os.Stdout).Encode(v); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
