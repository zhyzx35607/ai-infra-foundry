// Package httpapi provides the OTLP/HTTP JSON ingestion endpoint.
package httpapi

import (
	"context"
	"encoding/json"
	"io"
	"mime"
	"net/http"
	"strings"

	"otlp-tail-sampling-gateway/internal/otlp"
)

// IngestResult reports spans explicitly rejected by the gateway after parsing,
// for example late spans or capacity shedding. OTLP permits these to be
// acknowledged as partial success so producers can observe the loss.
type IngestResult struct {
	RejectedSpans int
	Message       string
}

// IngestFunc accepts a validated request. Returning an error means the gateway
// could not accept the request and produces a retryable 503 response.
type IngestFunc func(context.Context, otlp.Request) (IngestResult, error)

// Handler implements POST /v1/traces for application/json with identity
// content encoding. It intentionally rejects protobuf and compressed bodies.
type Handler struct {
	MaxBodyBytes int64
	Ingest       IngestFunc
}

func (h Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		w.Header().Set("Allow", http.MethodPost)
		writeError(w, http.StatusMethodNotAllowed, "only POST is supported")
		return
	}
	if !supportedContentType(r.Header.Get("Content-Type")) {
		writeError(w, http.StatusUnsupportedMediaType, "Content-Type must be application/json")
		return
	}
	encoding := strings.TrimSpace(strings.ToLower(r.Header.Get("Content-Encoding")))
	if encoding != "" && encoding != "identity" {
		writeError(w, http.StatusUnsupportedMediaType, "Content-Encoding must be identity")
		return
	}
	if h.Ingest == nil {
		writeError(w, http.StatusServiceUnavailable, "gateway is not accepting traces")
		return
	}
	maxBody := h.MaxBodyBytes
	if maxBody <= 0 {
		maxBody = 4 << 20
	}
	reader := http.MaxBytesReader(w, r.Body, maxBody)
	body, err := io.ReadAll(reader)
	if err != nil {
		if _, tooLarge := err.(*http.MaxBytesError); tooLarge {
			writeError(w, http.StatusRequestEntityTooLarge, "request body exceeds configured limit")
			return
		}
		writeError(w, http.StatusBadRequest, "could not read request body")
		return
	}
	req, err := otlp.Parse(body)
	if err != nil {
		writeError(w, http.StatusBadRequest, err.Error())
		return
	}
	result, err := h.Ingest(r.Context(), req)
	if err != nil {
		writeError(w, http.StatusServiceUnavailable, "gateway could not accept traces")
		return
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(http.StatusOK)
	if result.RejectedSpans > 0 {
		message := result.Message
		if message == "" {
			message = "some spans were dropped by the gateway"
		}
		_ = json.NewEncoder(w).Encode(struct {
			PartialSuccess struct {
				RejectedSpans int    `json:"rejectedSpans"`
				ErrorMessage  string `json:"errorMessage"`
			} `json:"partialSuccess"`
		}{PartialSuccess: struct {
			RejectedSpans int    `json:"rejectedSpans"`
			ErrorMessage  string `json:"errorMessage"`
		}{result.RejectedSpans, message}})
		return
	}
	_, _ = io.WriteString(w, "{}\n")
}

func supportedContentType(value string) bool {
	mediaType, params, err := mime.ParseMediaType(value)
	if err != nil || !strings.EqualFold(mediaType, "application/json") {
		return false
	}
	for key, val := range params {
		if !strings.EqualFold(key, "charset") || !strings.EqualFold(val, "utf-8") {
			return false
		}
	}
	return true
}

func writeError(w http.ResponseWriter, status int, message string) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(struct {
		Code    int    `json:"code"`
		Message string `json:"message"`
	}{status, message})
}
