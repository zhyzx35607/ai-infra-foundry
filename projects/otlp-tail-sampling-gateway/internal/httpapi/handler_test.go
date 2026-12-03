package httpapi

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"otlp-tail-sampling-gateway/internal/otlp"
)

const body = `{"resourceSpans":[{"scopeSpans":[{"spans":[{"traceId":"0123456789abcdef0123456789abcdef","spanId":"0123456789abcdef","startTimeUnixNano":"1","endTimeUnixNano":"2"}]}]}]}`

func TestHandlerAcceptsJSONAndReturnsPartialSuccess(t *testing.T) {
	called := false
	handler := Handler{MaxBodyBytes: 1024, Ingest: func(_ context.Context, req otlp.Request) (IngestResult, error) {
		called = req.SpanCount() == 1
		return IngestResult{RejectedSpans: 1, Message: "late span"}, nil
	}}
	request := httptest.NewRequest(http.MethodPost, "/v1/traces", strings.NewReader(body))
	request.Header.Set("Content-Type", "application/json; charset=utf-8")
	recorder := httptest.NewRecorder()
	handler.ServeHTTP(recorder, request)
	if !called || recorder.Code != http.StatusOK || !strings.Contains(recorder.Body.String(), `"rejectedSpans":1`) {
		t.Fatalf("called=%t status=%d body=%s", called, recorder.Code, recorder.Body.String())
	}
}

func TestHandlerRejectsEncodingAndOversizedBodies(t *testing.T) {
	called := false
	handler := Handler{MaxBodyBytes: 8, Ingest: func(context.Context, otlp.Request) (IngestResult, error) {
		called = true
		return IngestResult{}, nil
	}}
	for _, tc := range []struct {
		name     string
		body     io.Reader
		encoding string
		want     int
	}{
		{"compressed", strings.NewReader(body), "gzip", http.StatusUnsupportedMediaType},
		{"too large", strings.NewReader(body), "", http.StatusRequestEntityTooLarge},
	} {
		t.Run(tc.name, func(t *testing.T) {
			called = false
			request := httptest.NewRequest(http.MethodPost, "/v1/traces", tc.body)
			request.Header.Set("Content-Type", "application/json")
			if tc.encoding != "" {
				request.Header.Set("Content-Encoding", tc.encoding)
			}
			recorder := httptest.NewRecorder()
			handler.ServeHTTP(recorder, request)
			if recorder.Code != tc.want || called {
				t.Fatalf("status=%d called=%t body=%s", recorder.Code, called, recorder.Body.String())
			}
		})
	}
}

func TestHandlerRejectsProtobufMediaType(t *testing.T) {
	handler := Handler{Ingest: func(context.Context, otlp.Request) (IngestResult, error) { return IngestResult{}, nil }}
	request := httptest.NewRequest(http.MethodPost, "/v1/traces", strings.NewReader("{}"))
	request.Header.Set("Content-Type", "application/x-protobuf")
	recorder := httptest.NewRecorder()
	handler.ServeHTTP(recorder, request)
	if recorder.Code != http.StatusUnsupportedMediaType {
		t.Fatalf("status=%d", recorder.Code)
	}
}
