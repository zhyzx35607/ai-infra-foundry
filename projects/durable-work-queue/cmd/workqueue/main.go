package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"durable-work-queue/queue"
)

const (
	maxRequestBytes = 1 << 20
	maxOutstanding  = 128
)

type api struct {
	queue *queue.Queue
	gate  chan struct{}
}

type enqueueRequest struct {
	Key     string          `json:"key"`
	Payload json.RawMessage `json:"payload"`
}

type leaseRequest struct {
	Worker       string `json:"worker"`
	VisibilityMS int64  `json:"visibility_ms"`
}

type ackRequest struct {
	ID         string `json:"id"`
	Worker     string `json:"worker"`
	Generation uint64 `json:"generation"`
}

func main() {
	listenAddress := flag.String("listen", "127.0.0.1:8080", "loopback address to listen on")
	dataPath := flag.String("data", "queue.journal", "append-only journal path")
	flag.Parse()

	if err := requireLoopback(*listenAddress); err != nil {
		log.Fatal(err)
	}

	q, err := queue.Open(*dataPath)
	if err != nil {
		log.Fatalf("open queue: %v", err)
	}
	listener, err := net.Listen("tcp", *listenAddress)
	if err != nil {
		_ = q.Close()
		log.Fatalf("listen: %v", err)
	}

	server := &http.Server{
		Handler:           newAPI(q),
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       15 * time.Second,
		WriteTimeout:      30 * time.Second,
		IdleTimeout:       60 * time.Second,
		MaxHeaderBytes:    16 << 10,
	}
	signalContext, stopSignals := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stopSignals()
	serveErr := make(chan error, 1)
	go func() { serveErr <- server.Serve(listener) }()
	log.Printf("work queue listening on %s", listener.Addr())

	select {
	case <-signalContext.Done():
	case err := <-serveErr:
		if !errors.Is(err, http.ErrServerClosed) {
			log.Printf("HTTP server stopped: %v", err)
		}
	}

	shutdownContext, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	if err := server.Shutdown(shutdownContext); err != nil {
		log.Printf("graceful HTTP shutdown: %v", err)
		_ = server.Close()
	}
	if err := q.Close(); err != nil {
		log.Printf("close queue: %v", err)
		os.Exit(1)
	}
}

func requireLoopback(address string) error {
	host, _, err := net.SplitHostPort(address)
	if err != nil {
		return fmt.Errorf("invalid listen address %q: %w", address, err)
	}
	ip := net.ParseIP(host)
	if ip == nil || !ip.IsLoopback() {
		return fmt.Errorf("listen address must use a loopback IP address")
	}
	return nil
}

func newAPI(q *queue.Queue) http.Handler {
	service := &api{queue: q, gate: make(chan struct{}, maxOutstanding)}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /healthz", service.health)
	mux.HandleFunc("POST /v1/enqueue", service.enqueue)
	mux.HandleFunc("POST /v1/lease", service.lease)
	mux.HandleFunc("POST /v1/ack", service.ack)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		select {
		case service.gate <- struct{}{}:
			defer func() { <-service.gate }()
			mux.ServeHTTP(w, r)
		default:
			w.Header().Set("Retry-After", "1")
			writeError(w, http.StatusServiceUnavailable, "too many outstanding requests")
		}
	})
}

func (a *api) health(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, struct {
		Status string `json:"status"`
	}{Status: "ok"})
}

func (a *api) enqueue(w http.ResponseWriter, r *http.Request) {
	var request enqueueRequest
	if err := decodeRequest(w, r, &request); err != nil {
		writeDecodeError(w, err)
		return
	}
	if strings.TrimSpace(request.Key) == "" || len(request.Payload) == 0 || !json.Valid(request.Payload) {
		writeError(w, http.StatusBadRequest, "key and valid JSON payload are required")
		return
	}
	item, deduplicated, err := a.queue.Enqueue(request.Key, request.Payload)
	if err != nil {
		if errors.Is(err, queue.ErrInvalidRequest) {
			writeError(w, http.StatusBadRequest, "invalid enqueue request")
			return
		}
		writeError(w, http.StatusInternalServerError, "enqueue failed")
		return
	}
	status := http.StatusCreated
	if deduplicated {
		status = http.StatusOK
	}
	writeJSON(w, status, struct {
		Item         queue.Item `json:"item"`
		Deduplicated bool       `json:"deduplicated"`
	}{Item: item, Deduplicated: deduplicated})
}

func (a *api) lease(w http.ResponseWriter, r *http.Request) {
	var request leaseRequest
	if err := decodeRequest(w, r, &request); err != nil {
		writeDecodeError(w, err)
		return
	}
	if strings.TrimSpace(request.Worker) == "" || request.VisibilityMS < 1 || request.VisibilityMS > int64((24*time.Hour)/time.Millisecond) {
		writeError(w, http.StatusBadRequest, "worker and visibility_ms between 1 and 86400000 are required")
		return
	}
	item, err := a.queue.Lease(request.Worker, time.Duration(request.VisibilityMS)*time.Millisecond)
	if err != nil {
		if errors.Is(err, queue.ErrInvalidRequest) {
			writeError(w, http.StatusBadRequest, "invalid lease request")
			return
		}
		writeError(w, http.StatusInternalServerError, "lease failed")
		return
	}
	if item == nil {
		w.WriteHeader(http.StatusNoContent)
		return
	}
	writeJSON(w, http.StatusOK, item)
}

func (a *api) ack(w http.ResponseWriter, r *http.Request) {
	var request ackRequest
	if err := decodeRequest(w, r, &request); err != nil {
		writeDecodeError(w, err)
		return
	}
	if strings.TrimSpace(request.ID) == "" || strings.TrimSpace(request.Worker) == "" || request.Generation == 0 {
		writeError(w, http.StatusBadRequest, "id, worker, and nonzero generation are required")
		return
	}
	if err := a.queue.Ack(request.ID, request.Worker, request.Generation); err != nil {
		if errors.Is(err, queue.ErrStaleLease) {
			writeError(w, http.StatusConflict, "lease is no longer current")
			return
		}
		writeError(w, http.StatusInternalServerError, "acknowledgement failed")
		return
	}
	w.WriteHeader(http.StatusNoContent)
}

func decodeRequest(w http.ResponseWriter, r *http.Request, destination any) error {
	r.Body = http.MaxBytesReader(w, r.Body, maxRequestBytes)
	decoder := json.NewDecoder(r.Body)
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(destination); err != nil {
		return err
	}
	var trailing any
	if err := decoder.Decode(&trailing); !errors.Is(err, io.EOF) {
		if err == nil {
			return errors.New("request must contain one JSON value")
		}
		return err
	}
	return nil
}

func writeDecodeError(w http.ResponseWriter, err error) {
	var tooLarge *http.MaxBytesError
	if errors.As(err, &tooLarge) {
		writeError(w, http.StatusRequestEntityTooLarge, "request body exceeds 1 MiB")
		return
	}
	writeError(w, http.StatusBadRequest, "invalid JSON request")
}

func writeJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}

func writeError(w http.ResponseWriter, status int, message string) {
	writeJSON(w, status, struct {
		Error string `json:"error"`
	}{Error: message})
}
