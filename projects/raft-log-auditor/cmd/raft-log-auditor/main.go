package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"

	"github.com/zhyzx35607/ai-infra-foundry/projects/raft-log-auditor"
)

func main() {
	var maxLog, maxSnapshot int64
	var maxLine, maxRecords int
	flag.Int64Var(&maxLog, "max-log-bytes", 64<<20, "maximum bytes per log file")
	flag.Int64Var(&maxSnapshot, "max-snapshot-bytes", 1<<20, "maximum bytes per snapshot file")
	flag.IntVar(&maxLine, "max-line-bytes", 1<<20, "maximum JSONL record size")
	flag.IntVar(&maxRecords, "max-records", 1_000_000, "maximum records per node")
	flag.Usage = func() {
		fmt.Fprintf(flag.CommandLine.Output(), "Usage: raft-log-auditor [limits] NODE_DIR...\nAudits snapshot.json and log.jsonl in each node directory.\n\n")
		flag.PrintDefaults()
	}
	flag.Parse()
	if flag.NArg() == 0 || maxLog <= 0 || maxSnapshot <= 0 || maxLine <= 0 || maxRecords <= 0 {
		flag.Usage()
		os.Exit(2)
	}
	nodes, err := auditor.LoadDirectories(flag.Args(), auditor.Limits{MaxLogBytes: maxLog, MaxSnapshotBytes: maxSnapshot, MaxLineBytes: maxLine, MaxRecords: maxRecords})
	if err != nil {
		out := map[string]any{"error": err.Error()}
		_ = json.NewEncoder(os.Stdout).Encode(out)
		os.Exit(2)
	}
	report := auditor.Audit(nodes)
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if err := enc.Encode(report); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	if !report.OK {
		os.Exit(1)
	}
}
