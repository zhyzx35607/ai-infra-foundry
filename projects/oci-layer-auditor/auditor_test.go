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
	for _, want := range []string{"overwritten_payload:same", "layer_size_attribution:kept", "layer_size_attribution:same", "path_removed:gone", "path_removed:dir/old"} {
		if !seen[want] {
			t.Errorf("missing finding %s", want)
		}
	}
	if seen["layer_size_attribution:gone"] || seen["layer_size_attribution:dir/old"] {
		t.Fatal("whiteout failed to remove final paths")
	}
	for _, finding := range first.Findings {
		if finding.Kind == "path_removed" && finding.Path == "gone" && (finding.Layer != 1 || finding.Previous != 0) {
			t.Fatalf("incorrect removal provenance: %+v", finding)
		}
	}
	events := map[string]PathEvent{}
	for _, event := range first.Provenance {
		events[event.Action+":"+event.Path] = event
	}
	if events["introduced:same"].Layer != 0 || events["replaced:same"].Layer != 1 || events["deleted:gone"].Previous != 0 || events["deleted:dir/old"].Previous != 0 {
		t.Fatalf("incorrect path provenance: %+v", first.Provenance)
	}
}

func TestAuditRejectsTruncatedOrCorruptLayer(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	var idx fullIndex
	if err := readJSON(filepath.Join(root, "index.json"), 1<<20, &idx); err != nil {
		t.Fatal(err)
	}
	var man manifest
	b, err := readBlob(root, idx.Manifests[0].descriptor, 1<<20)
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
	if err := os.WriteFile(filepath.Join(root, "index.json"), mustJSON(t, fullIndex{SchemaVersion: 2, Manifests: []indexedDescriptor{{descriptor: md}}}), 0600); err != nil {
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

func TestAuditSensitiveRuleAndLimits(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	report, err := AuditWithOptions(root, DefaultLimits(), AuditOptions{SensitivePaths: []string{"dir"}})
	if err != nil {
		t.Fatal(err)
	}
	found := false
	for _, finding := range report.Findings {
		if finding.Kind == "sensitive_path" && finding.Path == "dir/old" {
			found = true
		}
	}
	if !found {
		t.Fatal("configured sensitive path was not reported")
	}
	limits := DefaultLimits()
	limits.MaxEntries = 1
	if _, err := Audit(root, limits); err == nil || !strings.Contains(err.Error(), "entry limit") {
		t.Fatalf("expected entry limit error, got %v", err)
	}
	limits = DefaultLimits()
	limits.MaxLayerBytes = 10
	if _, err := Audit(root, limits); err == nil || !strings.Contains(err.Error(), "expanded layer") {
		t.Fatalf("expected expanded layer limit error, got %v", err)
	}
}

func TestAuditPlatformSelection(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	var idx fullIndex
	if err := readJSON(filepath.Join(root, "index.json"), 1<<20, &idx); err != nil {
		t.Fatal(err)
	}
	idx.Manifests[0].Platform = &Platform{OS: "linux", Architecture: "amd64"}
	idx.Manifests = append(idx.Manifests, indexedDescriptor{descriptor: idx.Manifests[0].descriptor, Platform: &Platform{OS: "linux", Architecture: "arm64"}})
	if err := os.WriteFile(filepath.Join(root, "index.json"), mustJSON(t, idx), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := AuditWithOptions(root, DefaultLimits(), AuditOptions{Platform: Platform{OS: "linux", Architecture: "arm64"}}); err != nil {
		t.Fatal(err)
	}
	if _, err := AuditWithOptions(root, DefaultLimits(), AuditOptions{Platform: Platform{OS: "windows", Architecture: "amd64"}}); err == nil {
		t.Fatal("expected missing platform error")
	}
}

func TestAuditReportsUnsafePathAndRejectsDigestMismatch(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	var idx fullIndex
	if err := readJSON(filepath.Join(root, "index.json"), 1<<20, &idx); err != nil {
		t.Fatal(err)
	}
	var man manifest
	manifestBytes, err := readBlob(root, idx.Manifests[0].descriptor, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(manifestBytes, &man); err != nil {
		t.Fatal(err)
	}
	// Rebuild the first layer with a traversal member, preserving a valid descriptor.
	layer := tarBytes(t, []tarItem{{"../../outside", []byte("x"), tar.TypeReg}})
	var compressed bytes.Buffer
	gz := gzip.NewWriter(&compressed)
	if _, err = gz.Write(layer); err != nil {
		t.Fatal(err)
	}
	if err = gz.Close(); err != nil {
		t.Fatal(err)
	}
	man.Layers[0] = putBlob(t, root, compressed.Bytes())
	man.Layers[0].MediaType = OCIGzipLayer
	newManifest := putBlob(t, root, mustJSON(t, man))
	newManifest.MediaType = OCIManifest
	idx.Manifests[0].descriptor = newManifest
	if err = os.WriteFile(filepath.Join(root, "index.json"), mustJSON(t, idx), 0600); err != nil {
		t.Fatal(err)
	}
	report, err := Audit(root, DefaultLimits())
	if err != nil {
		t.Fatal(err)
	}
	if len(report.Diagnostics) != 1 || report.Diagnostics[0].Code != "unsafe_path" {
		t.Fatalf("unexpected diagnostics: %+v", report.Diagnostics)
	}
	blobPath, err := digestPath(root, man.Layers[0].Digest)
	if err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(blobPath, []byte("tampered"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err = Audit(root, DefaultLimits()); err == nil || !strings.Contains(err.Error(), "size mismatch") {
		t.Fatalf("expected digest blob integrity failure, got %v", err)
	}
}

func TestAuditRejectsOversizedMemberStream(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	limits := DefaultLimits()
	limits.MaxLayerBytes = 16
	if _, err := Audit(root, limits); err == nil || !strings.Contains(err.Error(), "expanded layer") {
		t.Fatalf("expected expanded layer limit failure, got %v", err)
	}
}

func TestOpaqueWhiteoutAppliesRegardlessOfTarOrder(t *testing.T) {
	root := t.TempDir()
	writeFixture(t, root)
	var idx fullIndex
	if err := readJSON(filepath.Join(root, "index.json"), 1<<20, &idx); err != nil {
		t.Fatal(err)
	}
	var man manifest
	b, err := readBlob(root, idx.Manifests[0].descriptor, 1<<20)
	if err != nil {
		t.Fatal(err)
	}
	if err = json.Unmarshal(b, &man); err != nil {
		t.Fatal(err)
	}
	var compressed bytes.Buffer
	gz := gzip.NewWriter(&compressed)
	if _, err = gz.Write(tarBytes(t, []tarItem{{"dir/new", []byte("new"), tar.TypeReg}, {"dir/.wh..wh..opq", nil, tar.TypeReg}})); err != nil {
		t.Fatal(err)
	}
	if err = gz.Close(); err != nil {
		t.Fatal(err)
	}
	d := putBlob(t, root, compressed.Bytes())
	d.MediaType = OCIGzipLayer
	man.Layers[1] = d
	md := putBlob(t, root, mustJSON(t, man))
	md.MediaType = OCIManifest
	idx.Manifests[0].descriptor = md
	if err = os.WriteFile(filepath.Join(root, "index.json"), mustJSON(t, idx), 0600); err != nil {
		t.Fatal(err)
	}
	report, err := Audit(root, DefaultLimits())
	if err != nil {
		t.Fatal(err)
	}
	removedOld, retainedNew := false, false
	for _, finding := range report.Findings {
		if finding.Kind == "path_removed" && finding.Path == "dir/old" {
			removedOld = true
		}
		if finding.Kind == "layer_size_attribution" && finding.Path == "dir/new" {
			retainedNew = true
		}
	}
	if !removedOld || !retainedNew {
		t.Fatalf("opaque directory result incorrect: %+v", report.Findings)
	}
}
