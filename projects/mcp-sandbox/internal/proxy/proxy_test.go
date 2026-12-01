package proxy

import (
	"encoding/json"
	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/policy"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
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
