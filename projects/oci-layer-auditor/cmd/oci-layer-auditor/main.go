package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"

	"oci-layer-auditor"
)

func main() {
	layout := flag.String("layout", "", "path to an OCI image layout")
	limits := auditor.DefaultLimits()
	flag.Int64Var(&limits.MaxManifestBytes, "max-manifest-bytes", limits.MaxManifestBytes, "maximum JSON descriptor/manifest bytes")
	flag.Int64Var(&limits.MaxBlobBytes, "max-blob-bytes", limits.MaxBlobBytes, "maximum stored blob bytes")
	flag.Int64Var(&limits.MaxLayerBytes, "max-layer-bytes", limits.MaxLayerBytes, "maximum expanded layer bytes")
	flag.IntVar(&limits.MaxEntries, "max-entries", limits.MaxEntries, "maximum archive entries per layer")
	flag.Int64Var(&limits.MaxFileBytes, "max-file-bytes", limits.MaxFileBytes, "maximum acceptable regular-file size")
	flag.Parse()
	if *layout == "" || flag.NArg() != 0 {
		fmt.Fprintln(os.Stderr, "usage: oci-layer-auditor --layout PATH [limits]")
		os.Exit(2)
	}
	report, err := auditor.Audit(*layout, limits)
	if err != nil {
		fmt.Fprintln(os.Stderr, "oci-layer-auditor:", err)
		os.Exit(1)
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(report); err != nil {
		fmt.Fprintln(os.Stderr, "oci-layer-auditor:", err)
		os.Exit(1)
	}
}
