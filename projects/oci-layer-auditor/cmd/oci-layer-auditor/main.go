package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"strings"

	"oci-layer-auditor"
)

func main() {
	layout := flag.String("layout", "", "path to an OCI image layout")
	osName := flag.String("os", "", "requested image OS (requires architecture)")
	architecture := flag.String("architecture", "", "requested image architecture")
	variant := flag.String("variant", "", "requested image variant")
	sensitive := flag.String("sensitive-path", "", "sensitive path prefix, repeatable as comma-separated values")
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
	if (*osName == "") != (*architecture == "") {
		fmt.Fprintln(os.Stderr, "--os and --architecture must be supplied together")
		os.Exit(2)
	}
	var rules []string
	for _, rule := range strings.Split(*sensitive, ",") {
		if strings.TrimSpace(rule) != "" {
			rules = append(rules, strings.TrimSpace(rule))
		}
	}
	report, err := auditor.AuditWithOptions(*layout, limits, auditor.AuditOptions{Platform: auditor.Platform{OS: *osName, Architecture: *architecture, Variant: *variant}, SensitivePaths: rules})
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
