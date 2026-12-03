package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"
	"time"

	"deadlinebatch/scheduler"
)

const maxRequestBytes = 1 << 20

// Server exposes synchronous inference requests and scheduler counters over HTTP.
type Server struct {
	scheduler *scheduler.Scheduler
}

// New returns the HTTP handler for inference and operational endpoints.
func New(s *scheduler.Scheduler) http.Handler {
	server := &Server{scheduler: s}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /healthz", server.health)
	mux.HandleFunc("GET /stats", server.stats)
	mux.HandleFunc("POST /v1/infer", server.infer)
	return mux
}

type inferRequest struct {
	ID               string    `json:"id"`
	Tenant           string    `json:"tenant"`
	CompatibilityKey string    `json:"compatibility_key"`
	Deadline         time.Time `json:"deadline"`
	Input            []float64 `json:"input"`
}

func (s *Server) health(w http.ResponseWriter, _ *http.Request) {
	w.WriteHeader(http.StatusNoContent)
}

func (s *Server) stats(w http.ResponseWriter, _ *http.Request) {
	writeJSON(w, http.StatusOK, s.scheduler.Stats())
}

func (s *Server) infer(w http.ResponseWriter, r *http.Request) {
	r.Body = http.MaxBytesReader(w, r.Body, maxRequestBytes)
	decoder := json.NewDecoder(r.Body)
	decoder.DisallowUnknownFields()
	var body inferRequest
	if err := decoder.Decode(&body); err != nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "request body must be valid JSON")
		return
	}
	if err := decoder.Decode(new(any)); !errors.Is(err, io.EOF) {
		writeError(w, http.StatusBadRequest, "invalid_request", "request body must contain one JSON value")
		return
	}
	if strings.TrimSpace(body.ID) == "" || strings.TrimSpace(body.Tenant) == "" || strings.TrimSpace(body.CompatibilityKey) == "" || body.Deadline.IsZero() || body.Input == nil {
		writeError(w, http.StatusBadRequest, "invalid_request", "id, tenant, compatibility_key, deadline, and input are required")
		return
	}

	result, err := s.scheduler.Submit(r.Context(), scheduler.Request{
		ID: body.ID, Tenant: body.Tenant, CompatibilityKey: body.CompatibilityKey,
		Deadline: body.Deadline, Input: body.Input,
	})
	if err != nil {
		switch {
		case errors.Is(err, scheduler.ErrQueueFull):
			writeError(w, http.StatusTooManyRequests, "queue_full", err.Error())
		case errors.Is(err, context.DeadlineExceeded):
			writeError(w, http.StatusRequestTimeout, "deadline_exceeded", err.Error())
		case errors.Is(err, context.Canceled):
			writeError(w, 499, "cancelled", err.Error())
		case errors.Is(err, scheduler.ErrClosed):
			writeError(w, http.StatusServiceUnavailable, "scheduler_closed", err.Error())
		default:
			writeError(w, http.StatusInternalServerError, "inference_failed", err.Error())
		}
		return
	}
	writeJSON(w, http.StatusOK, result)
}

type errorResponse struct {
	Error   string `json:"error"`
	Message string `json:"message"`
}

func writeError(w http.ResponseWriter, status int, code, message string) {
	writeJSON(w, status, errorResponse{Error: code, Message: message})
}

func writeJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(value)
}
