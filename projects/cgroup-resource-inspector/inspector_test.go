package inspector

import (
	"os"
	"path/filepath"
	"testing"
)

func TestFixtureInheritanceAndFieldIsolation(t *testing.T) {
	root := filepath.Join("fixtures", "tree")
	s, err := Discover(root, "")
	if err != nil {
		t.Fatal(err)
	}
	if s.Version != 1 || len(s.Scopes) != 3 {
		t.Fatalf("unexpected snapshot shape: %+v", s)
	}
	leaf := s.Scopes[len(s.Scopes)-1]
	if leaf.CPU.EffectiveCores == nil || *leaf.CPU.EffectiveCores != 2 {
		t.Fatalf("effective CPU: %+v", leaf.CPU)
	}
	if leaf.Memory.Max == nil || *leaf.Memory.Max != 500000000 {
		t.Fatalf("effective memory: %+v", leaf.Memory)
	}
	path := filepath.Join(root, "sys/fs/cgroup/team/service/memory.events")
	if err := os.WriteFile(path, []byte("oom not-a-number\n"), 0600); err != nil {
		t.Fatal(err)
	}
	s, err = Discover(root, "")
	if err != nil {
		t.Fatal(err)
	}
	if s.Scopes[2].Memory.Events != nil {
		t.Fatalf("malformed optional file should be isolated: %+v", s.Scopes[2].Memory.Events)
	}
}
