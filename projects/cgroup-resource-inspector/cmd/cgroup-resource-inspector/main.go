package main

import (
	inspector "cgroup-resource-inspector"
	"encoding/json"
	"flag"
	"fmt"
	"os"
)

func main() {
	root := flag.String("root", "/", "filesystem root containing proc and sys")
	cgroup := flag.String("cgroup", "", "proc cgroup contents, for fixtures or explicit selection")
	interval := flag.Duration("sample", 0, "sample twice and report CPU throttling delta (for example 1s)")
	flag.Parse()
	var s inspector.Snapshot
	var err error
	if *interval > 0 {
		s, err = inspector.Sample(*root, *cgroup, *interval)
	} else {
		s, err = inspector.Discover(*root, *cgroup)
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(s); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
