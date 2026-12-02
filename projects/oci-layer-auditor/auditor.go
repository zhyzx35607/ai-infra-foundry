// Package auditor inspects OCI image layouts without extracting layer contents.
package auditor

import (
	"archive/tar"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"
)

const (
	OCIImageLayout = "application/vnd.oci.image.layout.v1+json"
	OCIIndex       = "application/vnd.oci.image.index.v1+json"
	OCIManifest    = "application/vnd.oci.image.manifest.v1+json"
	OCILayer       = "application/vnd.oci.image.layer.v1.tar"
	OCIGzipLayer   = "application/vnd.oci.image.layer.v1.tar+gzip"
)

// Limits bounds manifest/blob sizes, layer stream expansion, and archive entries.
type Limits struct {
	MaxManifestBytes int64 `json:"max_manifest_bytes"`
	MaxBlobBytes     int64 `json:"max_blob_bytes"`
	MaxLayerBytes    int64 `json:"max_layer_bytes"`
	MaxEntries       int   `json:"max_entries"`
	MaxFileBytes     int64 `json:"max_file_bytes"`
}

func DefaultLimits() Limits { return Limits{4 << 20, 16 << 30, 32 << 30, 1_000_000, 1 << 30} }

type Finding struct {
	Kind       string `json:"kind"`
	Path       string `json:"path"`
	Layer      int    `json:"layer"`
	Size       int64  `json:"size,omitempty"`
	Previous   int    `json:"previous_layer,omitempty"`
	Provenance string `json:"provenance,omitempty"`
	Message    string `json:"message"`
}

// PathEvent records a layer that introduced, replaced, or removed a path.
type PathEvent struct {
	Path     string `json:"path"`
	Action   string `json:"action"`
	Layer    int    `json:"layer"`
	Previous int    `json:"previous_layer,omitempty"`
	Digest   string `json:"digest,omitempty"`
}

type LayerReport struct {
	Index     int    `json:"index"`
	Digest    string `json:"digest"`
	MediaType string `json:"media_type"`
	Size      int64  `json:"size"`
}

type Report struct {
	ManifestDigest string        `json:"manifest_digest"`
	Diagnostics    []Diagnostic  `json:"diagnostics"`
	Layers         []LayerReport `json:"layers"`
	Findings       []Finding     `json:"findings"`
	Provenance     []PathEvent   `json:"provenance"`
}
type Diagnostic struct {
	Code    string `json:"code"`
	Message string `json:"message"`
	Layer   int    `json:"layer,omitempty"`
	Path    string `json:"path,omitempty"`
}
type Platform struct {
	OS           string `json:"os"`
	Architecture string `json:"architecture"`
	Variant      string `json:"variant,omitempty"`
}
type AuditOptions struct {
	Platform       Platform
	SensitivePaths []string
}

type descriptor struct {
	MediaType string `json:"mediaType"`
	Digest    string `json:"digest"`
	Size      int64  `json:"size"`
}
type indexedDescriptor struct {
	descriptor
	Platform *Platform `json:"platform,omitempty"`
}
type fullIndex struct {
	SchemaVersion int                 `json:"schemaVersion"`
	Manifests     []indexedDescriptor `json:"manifests"`
}
type manifest struct {
	SchemaVersion int          `json:"schemaVersion"`
	MediaType     string       `json:"mediaType"`
	Config        descriptor   `json:"config"`
	Layers        []descriptor `json:"layers"`
}
type layout struct {
	ImageLayoutVersion string `json:"imageLayoutVersion"`
}
type fileState struct {
	size   int64
	layer  int
	digest string
}

// Audit reads the first image manifest in layout/index.json and applies its layers.
func Audit(layoutDir string, limits Limits) (Report, error) {
	return AuditWithOptions(layoutDir, limits, AuditOptions{})
}

// AuditWithOptions optionally selects a platform from an OCI image index and
// applies configured path prefixes as sensitive-path rules.
func AuditWithOptions(layoutDir string, limits Limits, options AuditOptions) (Report, error) {
	if limits.MaxManifestBytes <= 0 || limits.MaxBlobBytes <= 0 || limits.MaxLayerBytes <= 0 || limits.MaxEntries <= 0 || limits.MaxFileBytes < 0 {
		return Report{}, errors.New("all limits must be positive (max_file_bytes may be zero)")
	}
	var ly layout
	if err := readJSON(filepath.Join(layoutDir, "oci-layout"), limits.MaxManifestBytes, &ly); err != nil {
		return Report{}, fmt.Errorf("oci-layout: %w", err)
	}
	if ly.ImageLayoutVersion != "1.0.0" {
		return Report{}, fmt.Errorf("unsupported imageLayoutVersion %q", ly.ImageLayoutVersion)
	}
	var idx fullIndex
	if err := readJSON(filepath.Join(layoutDir, "index.json"), limits.MaxManifestBytes, &idx); err != nil {
		return Report{}, fmt.Errorf("index.json: %w", err)
	}
	if idx.SchemaVersion != 2 || len(idx.Manifests) == 0 {
		return Report{}, errors.New("index.json: schemaVersion 2 and at least one manifest are required")
	}
	if (options.Platform.OS == "") != (options.Platform.Architecture == "") {
		return Report{}, errors.New("platform selection requires both OS and architecture")
	}
	selected := -1
	for i, candidate := range idx.Manifests {
		if candidate.MediaType != "" && candidate.MediaType != OCIManifest {
			continue
		}
		if options.Platform.OS == "" && options.Platform.Architecture == "" {
			selected = i
			break
		}
		p := candidate.Platform
		if p != nil && p.OS == options.Platform.OS && p.Architecture == options.Platform.Architecture && (options.Platform.Variant == "" || p.Variant == options.Platform.Variant) {
			selected = i
			break
		}
	}
	if selected < 0 {
		return Report{}, errors.New("index.json: no manifest matches requested platform")
	}
	md := idx.Manifests[selected].descriptor
	if md.MediaType != "" && md.MediaType != OCIManifest {
		return Report{}, fmt.Errorf("index.json: unsupported manifest media type %q", md.MediaType)
	}
	mb, err := readBlob(layoutDir, md, limits.MaxManifestBytes)
	if err != nil {
		return Report{}, fmt.Errorf("manifest: %w", err)
	}
	var man manifest
	if err = json.Unmarshal(mb, &man); err != nil {
		return Report{}, fmt.Errorf("manifest JSON: %w", err)
	}
	if man.SchemaVersion != 2 || (man.MediaType != "" && man.MediaType != OCIManifest) {
		return Report{}, errors.New("manifest: schemaVersion must be 2")
	}
	if _, err = readBlob(layoutDir, man.Config, limits.MaxBlobBytes); err != nil {
		return Report{}, fmt.Errorf("config: %w", err)
	}
	report := Report{ManifestDigest: md.Digest, Layers: make([]LayerReport, 0, len(man.Layers)), Findings: []Finding{}, Diagnostics: []Diagnostic{}, Provenance: []PathEvent{}}
	state := map[string]fileState{}
	for li, d := range man.Layers {
		if d.MediaType != OCILayer && d.MediaType != OCIGzipLayer {
			return Report{}, fmt.Errorf("layer %d: unsupported media type %q", li, d.MediaType)
		}
		if d.Size < 0 {
			return Report{}, fmt.Errorf("layer %d: negative declared size", li)
		}
		if d.Size > limits.MaxBlobBytes {
			return Report{}, fmt.Errorf("layer %d: stored blob exceeds limit", li)
		}
		f, err := openBlob(layoutDir, d)
		if err != nil {
			return Report{}, fmt.Errorf("layer %d: %w", li, err)
		}
		lr := LayerReport{Index: li, Digest: d.Digest, MediaType: d.MediaType, Size: d.Size}
		var stream io.Reader = f
		var gz *gzip.Reader
		if d.MediaType == OCIGzipLayer {
			gz, err = gzip.NewReader(f)
			if err != nil {
				f.Close()
				return Report{}, fmt.Errorf("layer %d: invalid gzip: %w", li, err)
			}
			stream = gz
		}
		counting := &boundedHashReader{r: stream, h: sha256.New(), limit: limits.MaxLayerBytes}
		tr := tar.NewReader(counting)
		type removal struct{ layer, previous int }
		removed := make(map[string]removal)
		opaqueDirs := make(map[string]bool)
		whiteouts := make(map[string]bool)
		layerFiles := make(map[string]fileState)
		originalState := make(map[string]fileState, len(state))
		for p, entry := range state {
			originalState[p] = entry
		}
		for entries := 0; ; entries++ {
			h, e := tr.Next()
			if e == io.EOF {
				break
			}
			if e != nil {
				if gz != nil {
					gz.Close()
				}
				f.Close()
				return Report{}, fmt.Errorf("layer %d tar: %w", li, e)
			}
			if entries >= limits.MaxEntries {
				if gz != nil {
					gz.Close()
				}
				f.Close()
				return Report{}, fmt.Errorf("layer %d: entry limit exceeded", li)
			}
			name, bad := safePath(h.Name)
			if bad {
				report.Findings = append(report.Findings, Finding{Kind: "suspicious_path", Path: h.Name, Layer: li, Message: "archive path is absolute or escapes the image root"})
				report.Diagnostics = append(report.Diagnostics, Diagnostic{Code: "unsafe_path", Layer: li, Path: h.Name, Message: "archive member path is absolute, contains NUL, or escapes the image root"})
				if _, er := io.CopyN(io.Discard, tr, h.Size); er != nil {
					return Report{}, fmt.Errorf("layer %d suspicious entry %q: %w", li, h.Name, er)
				}
				continue
			}
			if h.Size < 0 {
				return Report{}, fmt.Errorf("layer %d entry %q: negative size", li, h.Name)
			}
			if h.Mode < 0 || h.Mode&^07777 != 0 || h.Mode&06000 != 0 {
				report.Findings = append(report.Findings, Finding{Kind: "suspicious_metadata", Path: name, Layer: li, Message: "entry has set-id bits or permission bits outside the conventional mode range"})
			}
			for _, rule := range options.SensitivePaths {
				rule = strings.Trim(strings.TrimSpace(rule), "/")
				if rule != "" && (name == rule || strings.HasPrefix(name, rule+"/")) {
					report.Findings = append(report.Findings, Finding{Kind: "sensitive_path", Path: name, Layer: li, Message: "path matches configured sensitive-path rule"})
					break
				}
			}
			base := path.Base(name)
			dir := path.Dir(name)
			if strings.HasPrefix(base, ".wh.") {
				if h.Size != 0 || (h.Typeflag != tar.TypeReg && h.Typeflag != tar.TypeRegA && h.Typeflag != tar.TypeLink) {
					return Report{}, fmt.Errorf("layer %d: invalid whiteout entry %q", li, h.Name)
				}
				if base == ".wh..wh..opq" {
					opaqueDirs[dir] = true
				} else {
					target := path.Join(dir, strings.TrimPrefix(base, ".wh."))
					if target == "." {
						target = strings.TrimPrefix(base, ".wh.")
					}
					if _, unsafe := safePath(target); unsafe || path.Base(target) == "." || strings.HasPrefix(path.Base(target), ".wh.") {
						return Report{}, fmt.Errorf("layer %d: invalid whiteout target in %q", li, h.Name)
					}
					whiteouts[target] = true
				}
				continue
			}
			if h.Typeflag != tar.TypeReg && h.Typeflag != tar.TypeRegA {
				if h.Size > 0 {
					if _, er := io.CopyN(io.Discard, tr, h.Size); er != nil {
						return Report{}, fmt.Errorf("layer %d entry %q: %w", li, name, er)
					}
				}
				continue
			}
			if h.Size > counting.limit-counting.n {
				return Report{}, fmt.Errorf("layer %d: expanded layer exceeds limit", li)
			}
			if h.Size > limits.MaxFileBytes {
				report.Findings = append(report.Findings, Finding{Kind: "oversized_file", Path: name, Layer: li, Size: h.Size, Message: "file exceeds configured per-file limit"})
			}
			_, exists := state[name]
			if _, repeated := layerFiles[name]; repeated {
				exists = true
			}
			contentHash, er := hashTarFile(tr, h.Size, counting)
			if er != nil {
				if gz != nil {
					gz.Close()
				}
				f.Close()
				return Report{}, fmt.Errorf("layer %d file %q: %w", li, name, er)
			}
			if !exists {
				for _, previous := range state {
					if previous.digest == contentHash {
						report.Findings = append(report.Findings, Finding{Kind: "duplicate_payload", Path: name, Layer: li, Size: h.Size, Previous: previous.layer, Provenance: previous.digest, Message: "identical file payload appears at another path"})
						break
					}
				}
			}
			layerFiles[name] = fileState{size: h.Size, layer: li, digest: contentHash}
		}
		// Whiteouts apply to the lower filesystem regardless of their tar order.
		for p, old := range state {
			remove := whiteouts[p]
			if !remove {
				for dir := range opaqueDirs {
					if p != dir && (dir == "." || strings.HasPrefix(p, dir+"/")) {
						remove = true
						break
					}
				}
			}
			if remove {
				removed[p] = removal{layer: li, previous: old.layer}
				delete(state, p)
			}
		}
		for p, current := range layerFiles {
			if _, deleted := removed[p]; deleted {
				delete(removed, p)
			}
			old, exists := originalState[p]
			if exists {
				report.Findings = append(report.Findings, Finding{Kind: "overwritten_payload", Path: p, Layer: li, Size: current.size, Previous: old.layer, Provenance: old.digest, Message: "file payload replaces an earlier layer payload"})
				report.Provenance = append(report.Provenance, PathEvent{Path: p, Action: "replaced", Layer: li, Previous: old.layer, Digest: current.digest})
			} else {
				report.Provenance = append(report.Provenance, PathEvent{Path: p, Action: "introduced", Layer: li, Digest: current.digest})
			}
			state[p] = current
		}
		// Drain the stream so compressed and uncompressed truncation and size limits are observed.
		if _, err = io.Copy(io.Discard, counting); err != nil {
			if gz != nil {
				gz.Close()
			}
			f.Close()
			return Report{}, fmt.Errorf("layer %d stream: %w", li, err)
		}
		if gz != nil {
			if err = gz.Close(); err != nil {
				f.Close()
				return Report{}, fmt.Errorf("layer %d gzip: %w", li, err)
			}
		}
		for p, removal := range removed {
			report.Findings = append(report.Findings, Finding{Kind: "path_removed", Path: p, Layer: removal.layer, Previous: removal.previous, Message: "whiteout removed a path from the effective filesystem"})
			report.Provenance = append(report.Provenance, PathEvent{Path: p, Action: "deleted", Layer: removal.layer, Previous: removal.previous})
		}
		if err = f.Close(); err != nil {
			return Report{}, err
		}
		if counting.n > limits.MaxLayerBytes {
			return Report{}, fmt.Errorf("layer %d: expanded layer exceeds limit", li)
		}
		if err = verifyBlobDigest(layoutDir, d); err != nil {
			return Report{}, fmt.Errorf("layer %d: %w", li, err)
		}
		report.Layers = append(report.Layers, lr)
	}
	sort.Slice(report.Diagnostics, func(i, j int) bool {
		a, b := report.Diagnostics[i], report.Diagnostics[j]
		if a.Layer != b.Layer {
			return a.Layer < b.Layer
		}
		if a.Path != b.Path {
			return a.Path < b.Path
		}
		return a.Code < b.Code
	})
	for p, s := range state {
		report.Findings = append(report.Findings, Finding{Kind: "layer_size_attribution", Path: p, Layer: s.layer, Size: s.size, Provenance: s.digest, Message: "final file bytes are attributed to the layer that supplied the payload"})
	}
	sort.Slice(report.Findings, func(i, j int) bool {
		a, b := report.Findings[i], report.Findings[j]
		if a.Layer != b.Layer {
			return a.Layer < b.Layer
		}
		if a.Path != b.Path {
			return a.Path < b.Path
		}
		return a.Kind < b.Kind
	})
	sort.Slice(report.Provenance, func(i, j int) bool {
		a, b := report.Provenance[i], report.Provenance[j]
		if a.Layer != b.Layer {
			return a.Layer < b.Layer
		}
		if a.Path != b.Path {
			return a.Path < b.Path
		}
		return a.Action < b.Action
	})
	return report, nil
}

func readJSON(p string, max int64, v any) error {
	f, e := os.Open(p)
	if e != nil {
		return e
	}
	defer f.Close()
	b, e := io.ReadAll(io.LimitReader(f, max+1))
	if e != nil {
		return e
	}
	if int64(len(b)) > max {
		return fmt.Errorf("JSON exceeds %d byte limit", max)
	}
	if e = json.Unmarshal(b, v); e != nil {
		return e
	}
	return nil
}
func digestPath(root, d string) (string, error) {
	if !strings.HasPrefix(d, "sha256:") {
		return "", fmt.Errorf("unsupported digest %q", d)
	}
	hexsum := strings.TrimPrefix(d, "sha256:")
	if len(hexsum) != 64 {
		return "", fmt.Errorf("invalid digest %q", d)
	}
	if _, e := hex.DecodeString(hexsum); e != nil {
		return "", fmt.Errorf("invalid digest %q", d)
	}
	return filepath.Join(root, "blobs", "sha256", hexsum), nil
}
func openBlob(root string, d descriptor) (*os.File, error) {
	p, e := digestPath(root, d.Digest)
	if e != nil {
		return nil, e
	}
	f, e := os.Open(p)
	if e != nil {
		return nil, e
	}
	st, e := f.Stat()
	if e != nil {
		f.Close()
		return nil, e
	}
	if !st.Mode().IsRegular() {
		f.Close()
		return nil, errors.New("blob is not a regular file")
	}
	if d.Size < 0 || st.Size() != d.Size {
		f.Close()
		return nil, fmt.Errorf("blob size mismatch: descriptor %d, actual %d", d.Size, st.Size())
	}
	return f, nil
}
func readBlob(root string, d descriptor, max int64) ([]byte, error) {
	if d.Size > max {
		return nil, fmt.Errorf("blob exceeds %d byte limit", max)
	}
	f, e := openBlob(root, d)
	if e != nil {
		return nil, e
	}
	defer f.Close()
	b, e := io.ReadAll(io.LimitReader(f, max+1))
	if e != nil {
		return nil, e
	}
	if int64(len(b)) > max {
		return nil, fmt.Errorf("blob exceeds %d byte limit", max)
	}
	if e = verifyBytes(d.Digest, b); e != nil {
		return nil, e
	}
	return b, nil
}
func verifyBlobDigest(root string, d descriptor) error {
	f, e := openBlob(root, d)
	if e != nil {
		return e
	}
	defer f.Close()
	h := sha256.New()
	if _, e = io.Copy(h, f); e != nil {
		return e
	}
	if "sha256:"+hex.EncodeToString(h.Sum(nil)) != d.Digest {
		return fmt.Errorf("blob digest mismatch for %s", d.Digest)
	}
	return nil
}
func verifyBytes(d string, b []byte) error {
	h := sha256.Sum256(b)
	if "sha256:"+hex.EncodeToString(h[:]) != d {
		return fmt.Errorf("blob digest mismatch for %s", d)
	}
	return nil
}
func safePath(s string) (string, bool) {
	if s == "" || strings.HasPrefix(s, "/") || strings.ContainsRune(s, 0) {
		return "", true
	}
	clean := path.Clean(s)
	if clean == ".." || strings.HasPrefix(clean, "../") {
		return "", true
	}
	return strings.TrimPrefix(clean, "./"), false
}

type boundedHashReader struct {
	r        io.Reader
	h        io.Writer
	n, limit int64
}

func (b *boundedHashReader) Read(p []byte) (int, error) {
	if b.n >= b.limit {
		var probe [1]byte
		n, err := b.r.Read(probe[:])
		if n > 0 {
			return 0, errors.New("expanded layer exceeds configured limit")
		}
		return 0, err
	}
	if int64(len(p)) > b.limit-b.n {
		p = p[:b.limit-b.n]
	}
	n, e := b.r.Read(p)
	b.n += int64(n)
	if n > 0 {
		_, _ = b.h.Write(p[:n])
	}
	return n, e
}
func hashTarFile(r io.Reader, size int64, _ *boundedHashReader) (string, error) {
	h := sha256.New()
	n, e := io.CopyN(h, r, size)
	if e != nil {
		return "", e
	}
	if n != size {
		return "", io.ErrUnexpectedEOF
	}
	return "sha256:" + hex.EncodeToString(h.Sum(nil)), nil
}
func headerDigest(h *tar.Header) string { return fmt.Sprintf("%d:%d:%s", h.Size, h.Mode, h.Name) }
