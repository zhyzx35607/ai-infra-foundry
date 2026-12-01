package proxy

import (
	"bufio"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/policy"
)

func TestLoopbackRoutingPolicyAndRedaction(t *testing.T) {
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var v map[string]any
		_ = json.NewDecoder(r.Body).Decode(&v)
		p := v["params"].(map[string]any)
		if p["name"] != "echo" {
			t.Errorf("backend got name %v", p["name"])
		}
		w.Header().Set("Content-Type", "application/json")
		io.WriteString(w, `{"jsonrpc":"2.0","id":1,"result":{"text":"token=secret"}}`)
	}))
	defer backend.Close()
	p, e := policy.New(policy.Config{Rules: []policy.Rule{{Tool: "one.echo", Allow: true, Arguments: map[string][]string{"$.text": {"ok"}}}}, Redact: []string{`secret`}})
	if e != nil {
		t.Fatal(e)
	}
	hub := &Hub{Backends: []Backend{{Name: "one", URL: backend.URL}}, Policy: p}
	srv := httptest.NewServer(hub)
	defer srv.Close()
	call := func(args string) string {
		res, e := http.Post(srv.URL, "application/json", strings.NewReader(`{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"one.echo","arguments":`+args+`}}`))
		if e != nil {
			t.Fatal(e)
		}
		defer res.Body.Close()
		b, _ := io.ReadAll(res.Body)
		return string(b)
	}
	if got := call(`{"text":"ok"}`); !strings.Contains(got, "[REDACTED]") {
		t.Fatalf("expected scrubbed response: %s", got)
	}
	if got := call(`{"text":"no"}`); !strings.Contains(got, "argument denied") {
		t.Fatalf("expected policy denial: %s", got)
	}
}

func TestHTTPAndSSETransports(t *testing.T) {
	backend := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		io.WriteString(w, `{"jsonrpc":"2.0","id":7,"result":{"ok":true}}`)
	}))
	defer backend.Close()
	hub := &Hub{Backends: []Backend{{Name: "tools", URL: backend.URL}}}
	server := httptest.NewServer(hub)
	defer server.Close()

	request, err := http.NewRequest(http.MethodPost, server.URL, strings.NewReader(`{"jsonrpc":"2.0","id":7,"method":"ping"}`))
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Accept", "text/event-stream")
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	body, err := io.ReadAll(response.Body)
	response.Body.Close()
	if err != nil {
		t.Fatal(err)
	}
	if response.StatusCode != http.StatusOK || response.Header.Get("Content-Type") != "text/event-stream" || !strings.Contains(string(body), "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7") {
		t.Fatalf("unexpected SSE POST response: status=%d content-type=%q body=%q", response.StatusCode, response.Header.Get("Content-Type"), body)
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	request, err = http.NewRequestWithContext(ctx, http.MethodGet, server.URL, nil)
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Accept", "text/event-stream")
	response, err = http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	if response.StatusCode != http.StatusOK || response.Header.Get("Content-Type") != "text/event-stream" {
		t.Fatalf("unexpected event stream response: status=%d content-type=%q", response.StatusCode, response.Header.Get("Content-Type"))
	}
	line, err := bufio.NewReader(response.Body).ReadString('\n')
	response.Body.Close()
	if err != nil || !strings.HasPrefix(line, ": connected") {
		t.Fatalf("event stream did not start: line=%q err=%v", line, err)
	}
}
