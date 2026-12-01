// Command swim runs a deterministic SWIM fault simulation and inspects its
// machine-readable report.
package main

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	swarm "github.com/zhyzx35607/ai-infra-foundry/projects/swarm-membership"
)

func main() {
	if err := run(os.Args[1:], os.Stdout, os.Stderr); err != nil {
		fmt.Fprintln(os.Stderr, "swim:", err)
		os.Exit(2)
	}
}

func run(args []string, out, errOut io.Writer) error {
	if len(args) == 0 {
		return errors.New("usage: swim {simulate|inspect|node|daemon} [flags]")
	}
	switch args[0] {
	case "simulate":
		return simulate(args[1:], out, errOut)
	case "inspect":
		return inspect(args[1:], out, errOut)
	case "node":
		return node(args[1:], out, errOut)
	case "daemon":
		return node(args[1:], out, errOut)
	default:
		return fmt.Errorf("unknown command %q (want simulate, inspect, node, or daemon)", args[0])
	}
}

// node runs one UDP member. Start one process per cluster member and provide
// each known bootstrap address with -peer id=host:port.
func node(args []string, out, errOut io.Writer) error {
	f := flag.NewFlagSet("node", flag.ContinueOnError)
	f.SetOutput(errOut)
	id := f.String("id", "", "unique member ID")
	addr := f.String("listen", "127.0.0.1:7946", "UDP listen address")
	httpAddr := f.String("http-listen", "127.0.0.1:7947", "HTTP address for GET /state and GET /stats")
	var peers stringList
	f.Var(&peers, "peer", "bootstrap peer as id=host:port (repeatable)")
	interval := f.Duration("report-interval", time.Second, "membership status reporting interval")
	probe := f.Duration("probe-interval", time.Second, "direct probe interval")
	timeout := f.Duration("probe-timeout", 500*time.Millisecond, "probe timeout")
	suspicion := f.Duration("suspicion-timeout", 5*time.Second, "time before suspected peers are declared dead")
	if err := f.Parse(args); err != nil {
		return err
	}
	if f.NArg() != 0 || *id == "" || *interval <= 0 {
		return errors.New("node requires -id, a positive -report-interval, and no positional arguments")
	}
	n, err := swarm.Listen(*id, *addr, swarm.Config{ProbeInterval: *probe, ProbeTimeout: *timeout, SuspicionTimeout: *suspicion})
	if err != nil {
		return err
	}
	defer n.Close()
	api := &http.Server{Addr: *httpAddr, Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		enc := json.NewEncoder(w)
		switch r.URL.Path {
		case "/state":
			_ = enc.Encode(struct {
				Self    swarm.Member   `json:"self"`
				Members []swarm.Member `json:"members"`
			}{n.Table.Self(), n.Table.Snapshot()})
		case "/stats":
			_ = enc.Encode(n.Table.Stats())
		default:
			http.NotFound(w, r)
		}
	})}
	if *httpAddr != "" {
		listener, err := net.Listen("tcp", *httpAddr)
		if err != nil {
			return fmt.Errorf("HTTP listen %s: %w", *httpAddr, err)
		}
		go func() { _ = api.Serve(listener) }()
		defer func() { _ = api.Close() }()
	}
	for _, value := range peers {
		peerID, peerAddr, ok := strings.Cut(value, "=")
		if !ok || peerID == "" || peerAddr == "" {
			return fmt.Errorf("invalid peer %q, expected id=host:port", value)
		}
		if err := n.Join(swarm.Member{ID: peerID, Address: peerAddr, Incarnation: 1, State: swarm.Alive}); err != nil {
			return fmt.Errorf("join %s: %w", peerID, err)
		}
	}
	enc := json.NewEncoder(out)
	enc.SetEscapeHTML(false)
	printStatus := func() error {
		return enc.Encode(struct {
			Self    swarm.Member   `json:"self"`
			Members []swarm.Member `json:"members"`
			Stats   swarm.Stats    `json:"stats"`
		}{n.Table.Self(), n.Table.Snapshot(), n.Table.Stats()})
	}
	if err := printStatus(); err != nil {
		return err
	}
	ticker := time.NewTicker(*interval)
	defer ticker.Stop()
	signals := make(chan os.Signal, 1)
	signal.Notify(signals, os.Interrupt, syscall.SIGTERM)
	defer signal.Stop(signals)
	for {
		select {
		case <-signals:
			return printStatus()
		case <-ticker.C:
			if err := printStatus(); err != nil {
				return err
			}
		}
	}
}

type stringList []string

func (s *stringList) String() string { return strings.Join(*s, ",") }
func (s *stringList) Set(value string) error {
	*s = append(*s, value)
	return nil
}

func simulate(args []string, out, errOut io.Writer) error {
	f := flag.NewFlagSet("simulate", flag.ContinueOnError)
	f.SetOutput(errOut)
	nodes := f.Int("nodes", 8, "number of simulated members")
	seed := f.Int64("seed", 1, "deterministic random seed")
	loss := f.Float64("loss", 0.05, "packet loss probability [0,1]")
	delay := f.Float64("delay", 0.05, "packet delay probability [0,1]")
	reorder := f.Float64("reorder", 0.02, "packet reordering probability [0,1]")
	rounds := f.Int("rounds", 100, "maximum protocol rounds")
	fanout := f.Int("fanout", 3, "maximum gossip recipients per round")
	probePeriod := f.Int("probe-period", 1, "rounds between probes")
	if err := f.Parse(args); err != nil {
		return err
	}
	if f.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %v", f.Args())
	}
	result, err := swarm.RunSimulation(swarm.SimulationConfig{
		Nodes: *nodes, Seed: *seed, Loss: *loss, Delay: *delay,
		Reorder: *reorder, Rounds: *rounds, Fanout: *fanout,
		ProbePeriod: *probePeriod,
	})
	if err != nil {
		return err
	}
	enc := json.NewEncoder(out)
	enc.SetIndent("", "  ")
	return enc.Encode(result)
}

func inspect(args []string, out, errOut io.Writer) error {
	f := flag.NewFlagSet("inspect", flag.ContinueOnError)
	f.SetOutput(errOut)
	file := f.String("report", "-", "simulation report JSON file, or - for stdin")
	baseURL := f.String("url", "", "daemon base URL; fetches live membership and counters")
	if err := f.Parse(args); err != nil {
		return err
	}
	if f.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %v", f.Args())
	}
	if *baseURL != "" {
		var state struct {
			Self    swarm.Member   `json:"self"`
			Members []swarm.Member `json:"members"`
		}
		var stats swarm.Stats
		if err := getJSON(strings.TrimRight(*baseURL, "/")+"/state", &state); err != nil {
			return err
		}
		if err := getJSON(strings.TrimRight(*baseURL, "/")+"/stats", &stats); err != nil {
			return err
		}
		enc := json.NewEncoder(out)
		enc.SetIndent("", "  ")
		return enc.Encode(struct {
			Self    swarm.Member   `json:"self"`
			Members []swarm.Member `json:"members"`
			Stats   swarm.Stats    `json:"stats"`
		}{state.Self, state.Members, stats})
	}
	var input io.Reader = os.Stdin
	if *file != "-" {
		f, err := os.Open(*file)
		if err != nil {
			return err
		}
		defer f.Close()
		input = f
	}
	var result swarm.SimulationResult
	dec := json.NewDecoder(input)
	if err := dec.Decode(&result); err != nil {
		return fmt.Errorf("decode report: %w", err)
	}
	var extra any
	if err := dec.Decode(&extra); err != io.EOF {
		if err == nil {
			return errors.New("report contains more than one JSON value")
		}
		return fmt.Errorf("read report: %w", err)
	}
	enc := json.NewEncoder(out)
	enc.SetIndent("", "  ")
	return enc.Encode(result)
}

func getJSON(url string, target any) error {
	resp, err := http.Get(url)
	if err != nil {
		return fmt.Errorf("GET %s: %w", url, err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("GET %s returned %s", url, resp.Status)
	}
	if err := json.NewDecoder(resp.Body).Decode(target); err != nil {
		return fmt.Errorf("decode %s: %w", url, err)
	}
	return nil
}
