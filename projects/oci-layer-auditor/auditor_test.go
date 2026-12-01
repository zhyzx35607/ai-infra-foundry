package auditor

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestAuditWhiteoutsAndDeterministicFindings(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	first, err := Audit(root, DefaultLimits())
	if err != nil {
		t.Fatal(err)
	}
	second, err := Audit(root, DefaultLimits())
	if err != nil {
		t.Fatal(err)
	}
	a, _ := json.Marshal(first)
	b, _ := json.Marshal(second)
	if !bytes.Equal(a, b) {
		t.Fatal("reports differ across identical runs")
	}
	seen := map[string]bool{}
	for _, f := range first.Findings {
		seen[f.Kind+":"+f.Path] = true
	}
	for _, want := range []string{"overwritten_payload:same", "layer_size_attribution:kept", "layer_size_attribution:same"} {
		if !seen[want] {
			t.Errorf("missing finding %s", want)
		}
	}
	if seen["layer_size_attribution:gone"] || seen["layer_size_attribution:dir/old"] {
		t.Fatal("whiteout failed to remove final paths")
	}
}

func TestAuditRejectsTruncatedOrCorruptLayer(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	var idx index
	if err := readJSON(filepath.Join(root, "index.json"), 1<<20, &idx); err != nil {
		t.Fatal(err)
	}
	var man manifest
	b, err := readBlob(root, idx.Manifests[0], 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(b, &man); err != nil {
		t.Fatal(err)
	}
	layerPath, _ := digestPath(root, man.Layers[0].Digest)
	if err = os.WriteFile(layerPath, []byte("truncated"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err = Audit(root, DefaultLimits()); err == nil || !strings.Contains(err.Error(), "size mismatch") {
		t.Fatalf("expected bounded size mismatch, got %v", err)
	}
}

func writeFixture(t *testing.T, root string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Join(root, "blobs", "sha256"), 0700); err != nil {
		t.Fatal(err)
	}
	putJSON := func(v any) descriptor {
		b, e := json.Marshal(v)
		if e != nil {
			t.Fatal(e)
		}
		return putBlob(t, root, b)
	}
	if err := os.WriteFile(filepath.Join(root, "oci-layout"), mustJSON(t, layout{ImageLayoutVersion: "1.0.0"}), 0600); err != nil {
		t.Fatal(err)
	}
	layers := [][]byte{
		tarBytes(t, []tarItem{{"same", []byte("old"), tar.TypeReg}, {"gone", []byte("gone"), tar.TypeReg}, {"dir/old", []byte("old"), tar.TypeReg}}),
		tarBytes(t, []tarItem{{"same", []byte("new"), tar.TypeReg}, {".wh.gone", nil, tar.TypeReg}, {"dir/.wh..wh..opq", nil, tar.TypeReg}, {"kept", []byte("ok"), tar.TypeReg}}),
	}
	ds := make([]descriptor, 0, 2)
	for _, raw := range layers {
		var z bytes.Buffer
		gz := gzip.NewWriter(&z)
		if _, e := gz.Write(raw); e != nil {
			t.Fatal(e)
		}
		if e := gz.Close(); e != nil {
			t.Fatal(e)
		}
		d := putBlob(t, root, z.Bytes())
		d.MediaType = OCIGzipLayer
		ds = append(ds, d)
	}
	cfg := putJSON(map[string]any{"architecture": "amd64"})
	md := putJSON(manifest{SchemaVersion: 2, MediaType: OCIManifest, Config: cfg, Layers: ds})
	md.MediaType = OCIManifest
	if err := os.WriteFile(filepath.Join(root, "index.json"), mustJSON(t, index{SchemaVersion: 2, MediaType: "application/vnd.oci.image.index.v1+json", Manifests: []descriptor{md}}), 0600); err != nil {
		t.Fatal(err)
	}
}

type tarItem struct {
	name string
	data []byte
	kind byte
}

func tarBytes(t *testing.T, items []tarItem) []byte {
	t.Helper()
	var b bytes.Buffer
	tw := tar.NewWriter(&b)
	for _, it := range items {
		h := &tar.Header{Name: it.name, Mode: 0644, Size: int64(len(it.data)), Typeflag: it.kind}
		if err := tw.WriteHeader(h); err != nil {
			t.Fatal(err)
		}
		if _, err := tw.Write(it.data); err != nil {
			t.Fatal(err)
		}
	}
	if err := tw.Close(); err != nil {
		t.Fatal(err)
	}
	return b.Bytes()
}
func putBlob(t *testing.T, root string, b []byte) descriptor {
	t.Helper()
	h := sha256.Sum256(b)
	hexsum := hex.EncodeToString(h[:])
	if err := os.WriteFile(filepath.Join(root, "blobs", "sha256", hexsum), b, 0600); err != nil {
		t.Fatal(err)
	}
	return descriptor{Digest: "sha256:" + hexsum, Size: int64(len(b))}
}
func mustJSON(t *testing.T, v any) []byte {
	t.Helper()
	b, e := json.Marshal(v)
	if e != nil {
		t.Fatal(e)
	}
	return b
}
