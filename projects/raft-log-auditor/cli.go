package auditor

import (
	"fmt"
	"os"
	"path/filepath"
	"sort"
)

// LoadNode loads snapshot.json (optional) and log.jsonl (required) from a node directory.
func LoadNode(id, dir string, limits Limits) (Node, error) {
	n := Node{ID: id, LogSource: filepath.Join(dir, "log.jsonl")}
	f, err := os.Open(n.LogSource)
	if err != nil {
		return n, fmt.Errorf("open %s: %w", n.LogSource, err)
	}
	n.Records, err = ParseLog(f, n.LogSource, limits)
	closeErr := f.Close()
	if err != nil {
		return n, err
	}
	if closeErr != nil {
		return n, closeErr
	}
	sp := filepath.Join(dir, "snapshot.json")
	f, err = os.Open(sp)
	if err == nil {
		n.SnapshotSource = sp
		n.Snapshot, err = ParseSnapshot(f, sp, limits)
		closeErr = f.Close()
		if err != nil {
			return n, err
		}
		if closeErr != nil {
			return n, closeErr
		}
	} else if !os.IsNotExist(err) {
		return n, err
	}
	return n, nil
}

// LoadDirectories loads node directories using each directory's basename as its ID.
func LoadDirectories(dirs []string, limits Limits) ([]Node, error) {
	sorted := append([]string(nil), dirs...)
	sort.Strings(sorted)
	nodes := make([]Node, 0, len(sorted))
	seen := map[string]bool{}
	for _, dir := range sorted {
		id := filepath.Base(filepath.Clean(dir))
		if seen[id] {
			return nil, fmt.Errorf("duplicate node directory name %q", id)
		}
		seen[id] = true
		n, err := LoadNode(id, dir, limits)
		if err != nil {
			return nil, err
		}
		nodes = append(nodes, n)
	}
	return nodes, nil
}
