package main

import (
	"bufio"
	"encoding/json"
	"flag"
	"fmt"
	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/audit"
	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/policy"
	"github.com/zhyzx35607/ai-infra-foundry/projects/mcp-sandbox/internal/proxy"
	"gopkg.in/yaml.v3"
	"io"
	"net/http"
	"os"
	"time"
)

type Config struct {
	Backends  []proxy.Backend `json:"backends" yaml:"backends"`
	Policy    policy.Config   `json:"policy" yaml:"policy"`
	Timeout   string          `json:"timeout" yaml:"timeout"`
	MaxOutput int64           `json:"max_output_bytes" yaml:"max_output_bytes"`
	Listen    string          `json:"listen" yaml:"listen"`
}

func main() {
	if len(os.Args) < 2 {
		usage()
		os.Exit(2)
	}
	switch os.Args[1] {
	case "validate-policy":
		validate(os.Args[2:])
	case "serve":
		serve(os.Args[2:])
	case "audit-replay":
		replay(os.Args[2:])
	default:
		usage()
		os.Exit(2)
	}
}
func usage() {
	fmt.Fprintln(os.Stderr, "usage: mcp-sandbox {serve|validate-policy|audit-replay} [flags]")
}
func load(file string) (Config, error) {
	var c Config
	b, e := os.ReadFile(file)
	if e != nil {
		return c, e
	}
	if e = json.Unmarshal(b, &c); e == nil {
		return c, nil
	}
	if e = yaml.Unmarshal(b, &c); e != nil {
		return c, e
	}
	return c, nil
}
func validate(args []string) {
	f := flag.NewFlagSet("validate-policy", flag.ExitOnError)
	file := f.String("config", "mcp-sandbox.yaml", "configuration file")
	_ = f.Parse(args)
	c, e := load(*file)
	if e != nil {
		fatal(e)
	}
	if _, e = policy.New(c.Policy); e != nil {
		fatal(e)
	}
	for _, b := range c.Backends {
		if b.Name == "" || b.URL == "" {
			fatal(fmt.Errorf("backend name and url are required"))
		}
	}
	fmt.Println("policy and configuration valid")
}
func serve(args []string) {
	f := flag.NewFlagSet("serve", flag.ExitOnError)
	file := f.String("config", "mcp-sandbox.yaml", "configuration file")
	_ = f.Parse(args)
	c, e := load(*file)
	if e != nil {
		fatal(e)
	}
	p, e := policy.New(c.Policy)
	if e != nil {
		fatal(e)
	}
	timeout := 30 * time.Second
	if c.Timeout != "" {
		timeout, e = time.ParseDuration(c.Timeout)
		if e != nil {
			fatal(e)
		}
	}
	listen := c.Listen
	if listen == "" {
		listen = "127.0.0.1:8080"
	}
	h := &proxy.Hub{Backends: c.Backends, Policy: p, Audit: audit.New(os.Stderr), Timeout: timeout, MaxOutput: c.MaxOutput}
	fmt.Fprintf(os.Stderr, "mcp-sandbox listening on %s\n", listen)
	fatal(http.ListenAndServe(listen, h))
}
func replay(args []string) {
	f := flag.NewFlagSet("audit-replay", flag.ExitOnError)
	file := f.String("file", "-", "JSONL audit file")
	_ = f.Parse(args)
	var r io.Reader = os.Stdin
	if *file != "-" {
		x, e := os.Open(*file)
		if e != nil {
			fatal(e)
		}
		defer x.Close()
		r = x
	}
	s := bufio.NewScanner(r)
	s.Buffer(make([]byte, 4096), 4<<20)
	var total, denied int
	for s.Scan() {
		var e audit.Event
		if err := json.Unmarshal(s.Bytes(), &e); err != nil {
			fatal(fmt.Errorf("line %d: %w", total+1, err))
		}
		total++
		if !e.Allowed {
			denied++
		}
	}
	if e := s.Err(); e != nil {
		fatal(e)
	}
	fmt.Printf("events=%d denied=%d\n", total, denied)
}
func fatal(e error) {
	if e != nil {
		fmt.Fprintln(os.Stderr, e)
		os.Exit(1)
	}
}
