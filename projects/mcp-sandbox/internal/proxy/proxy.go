package proxy

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"strings"
	"time"

	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/audit"
	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/policy"
	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/rpc"
)

type Backend struct {
	Name   string `json:"name" yaml:"name"`
	URL    string `json:"url" yaml:"url"`
	Prefix string `json:"prefix" yaml:"prefix"`
}
type Hub struct {
	Backends  []Backend `json:"backends" yaml:"backends"`
	Policy    *policy.Engine
	Audit     *audit.Logger
	Client    *http.Client
	Timeout   time.Duration
	MaxOutput int64
	Approval  func(context.Context, string, string) bool
}

func (h *Hub) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method == http.MethodGet {
		h.serveEvents(w, r)
		return
	}
	if r.Method != http.MethodPost {
		w.Header().Set("Allow", "GET, POST")
		http.Error(w, "GET or POST required", http.StatusMethodNotAllowed)
		return
	}
	raw, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 2<<20))
	if err != nil {
		http.Error(w, "request too large", 413)
		return
	}
	var req rpc.Request
	if err = json.Unmarshal(raw, &req); err != nil || req.Validate() != nil {
		write(w, rpc.Response{JSONRPC: "2.0", Error: &rpc.Error{Code: -32700, Message: "invalid JSON-RPC request"}})
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), h.timeout())
	defer cancel()
	started := time.Now()
	out, tool, allowed, reason, digest := h.dispatch(ctx, req)
	if h.Audit != nil {
		_ = h.Audit.Write(audit.Event{Method: req.Method, Tool: tool, Allowed: allowed, Reason: reason, Digest: digest, DurationMS: time.Since(started).Milliseconds()})
	}
	if !allowed {
		out, _ = json.Marshal(rpc.Response{JSONRPC: "2.0", ID: req.ID, Error: &rpc.Error{Code: -32001, Message: reason}})
	} else {
		out = h.scrub(out)
	}
	if acceptsEventStream(r) {
		writeSSE(w, out)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(200)
	_, _ = w.Write(out)
}

func acceptsEventStream(r *http.Request) bool {
	for _, value := range strings.Split(r.Header.Get("Accept"), ",") {
		mediaType := strings.TrimSpace(strings.SplitN(value, ";", 2)[0])
		if mediaType == "text/event-stream" {
			return true
		}
	}
	return false
}

func writeSSE(w http.ResponseWriter, data []byte) {
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache")
	w.Header().Set("X-Accel-Buffering", "no")
	w.WriteHeader(http.StatusOK)
	_, _ = fmt.Fprintf(w, "event: message\ndata: %s\n\n", data)
	if f, ok := w.(http.Flusher); ok {
		f.Flush()
	}
}

func (h *Hub) serveEvents(w http.ResponseWriter, r *http.Request) {
	if !acceptsEventStream(r) {
		http.Error(w, "Accept: text/event-stream required", http.StatusNotAcceptable)
		return
	}
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache")
	w.Header().Set("Connection", "keep-alive")
	w.Header().Set("X-Accel-Buffering", "no")
	flusher, ok := w.(http.Flusher)
	if !ok {
		http.Error(w, "streaming unsupported", http.StatusInternalServerError)
		return
	}
	w.WriteHeader(http.StatusOK)
	_, _ = io.WriteString(w, ": connected\n\n")
	flusher.Flush()
	<-r.Context().Done()
}
func (h *Hub) dispatch(ctx context.Context, req rpc.Request) ([]byte, string, bool, string, string) {
	tool := ""
	if req.Method == "tools/call" {
		var p struct {
			Name      string          `json:"name"`
			Arguments json.RawMessage `json:"arguments"`
		}
		_ = json.Unmarshal(req.Params, &p)
		tool = p.Name
		decision := h.Policy.Authorize(tool, p.Arguments)
		if !decision.Allowed {
			return nil, tool, false, decision.Reason, decision.Digest
		}
		if decision.RequiresApproval {
			if h.Approval == nil || !h.Approval(ctx, tool, decision.Digest) {
				return nil, tool, false, "human approval required: " + decision.Digest, decision.Digest
			}
		}
	}
	b, method := h.backend(req.Method, tool)
	if b == nil {
		return nil, tool, false, "no backend for method/tool", ""
	}
	if tool != "" {
		var p map[string]any
		_ = json.Unmarshal(req.Params, &p)
		p["name"] = method
		req.Params, _ = json.Marshal(p)
	}
	body, _ := json.Marshal(req)
	client := h.Client
	if client == nil {
		client = &http.Client{Timeout: h.timeout()}
	}
	resp, err := client.Post(b.URL, "application/json", bytes.NewReader(body))
	if err != nil {
		return nil, tool, false, "backend error: " + err.Error(), ""
	}
	defer resp.Body.Close()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return nil, tool, false, fmt.Sprintf("backend returned %d", resp.StatusCode), ""
	}
	limit := h.MaxOutput
	if limit <= 0 {
		limit = 4 << 20
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, limit+1))
	if err != nil {
		return nil, tool, false, "backend read failed", ""
	}
	if int64(len(data)) > limit {
		return nil, tool, false, "backend output limit exceeded", ""
	}
	return data, tool, true, "allowed", ""
}
func (h *Hub) backend(method, tool string) (*Backend, string) {
	if tool != "" {
		for i := range h.Backends {
			b := &h.Backends[i]
			prefix := b.Prefix
			if prefix == "" {
				prefix = b.Name + "."
			}
			if strings.HasPrefix(tool, prefix) {
				return b, strings.TrimPrefix(tool, prefix)
			}
		}
	}
	if method == "initialize" || method == "notifications/initialized" || method == "ping" || method == "tools/list" {
		if len(h.Backends) > 0 {
			return &h.Backends[0], method
		}
	}
	return nil, ""
}
func (h *Hub) timeout() time.Duration {
	if h.Timeout <= 0 {
		return 30 * time.Second
	}
	return h.Timeout
}
func (h *Hub) scrub(b []byte) []byte {
	if h.Policy == nil {
		return b
	}
	return h.Policy.Redact(b)
}
func write(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(200)
	_ = json.NewEncoder(w).Encode(v)
}
