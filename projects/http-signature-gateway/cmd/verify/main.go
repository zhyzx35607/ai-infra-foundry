package main

import (
	"encoding/json"
	"io"
	"net/http"
	"os"
	"strings"
	"time"

	httpsig "github.com/zhyzx35607/ai-infra-foundry/projects/http-signature-gateway"
)

type fixture struct {
	Scenario  string         `json:"scenario"`
	Method    string         `json:"method"`
	URL       string         `json:"url"`
	Host      string         `json:"host"`
	Body      string         `json:"body"`
	Signature string         `json:"signature"`
	Params    httpsig.Params `json:"params"`
}
type keyMap map[string]httpsig.KeyRecord

func (k keyMap) Resolve(id string) (httpsig.KeyRecord, bool) { v, ok := k[id]; return v, ok }
func main() {
	started := time.Now()
	output := map[string]any{}
	if len(os.Args) != 2 {
		output["outcome"] = "malformed"
		output["detail"] = "usage: verify fixture.json"
		emit(output)
		os.Exit(2)
	}
	f, err := os.Open(os.Args[1])
	if err != nil {
		output["outcome"] = "malformed"
		output["detail"] = err.Error()
		emit(output)
		os.Exit(2)
	}
	defer f.Close()
	var in fixture
	if err = json.NewDecoder(f).Decode(&in); err != nil {
		output["outcome"] = "malformed"
		output["detail"] = err.Error()
		emit(output)
		os.Exit(2)
	}
	r, err := http.NewRequest(in.Method, in.URL, strings.NewReader(in.Body))
	if err != nil {
		output["outcome"] = "malformed"
		output["detail"] = err.Error()
		emit(output)
		os.Exit(2)
	}
	r.Host = in.Host
	r.Header.Set("Content-Digest", httpsig.DigestHeader([]byte(in.Body)))
	r.Header.Set("Content-Type", "application/json")
	sig, err := httpsig.ParseSignature(in.Signature)
	if err != nil {
		output["outcome"] = "malformed"
		output["detail"] = err.Error()
		emit(output)
		os.Exit(2)
	}
	secret := []byte("fixture-secret-key-material-32b")
	v := httpsig.Verifier{Keys: keyMap{"fixture-key": {ID: "fixture-key", Secret: secret}}, Replay: httpsig.NewMemoryReplayCache(), Now: time.Now, MaxBodyBytes: 64, MaxClockSkew: time.Minute}
	if in.Scenario == "tampered" {
		r.Header.Set("Content-Type", "text/plain")
	}
	if in.Scenario == "over-limit" {
		r.Body = io.NopCloser(strings.NewReader(strings.Repeat("x", 65)))
		r.Header.Set("Content-Digest", httpsig.DigestHeader([]byte(strings.Repeat("x", 65))))
	}
	if in.Scenario == "expired" {
		in.Params.Expires = v.Now().Add(-time.Second)
	}
	err = v.Verify(r, in.Params, sig)
	if err == nil && in.Scenario == "replayed" {
		r.Body = io.NopCloser(strings.NewReader(in.Body))
		err = v.Verify(r, in.Params, sig)
	}
	if err != nil {
		if ve, ok := err.(*httpsig.VerifyError); ok {
			output["outcome"] = ve.Code
			output["detail"] = ve.Detail
		} else {
			output["outcome"] = "internal_error"
			output["detail"] = err.Error()
		}
	} else {
		output["outcome"] = "valid"
	}
	output["elapsed_us"] = time.Since(started).Microseconds()
	emit(output)
}
func emit(v any) { e := json.NewEncoder(os.Stdout); e.SetIndent("", "  "); _ = e.Encode(v) }
