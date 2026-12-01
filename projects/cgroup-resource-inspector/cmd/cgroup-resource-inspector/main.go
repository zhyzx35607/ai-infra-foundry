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
	flag.Parse()
	s, err := inspector.Discover(*root, *cgroup)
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
