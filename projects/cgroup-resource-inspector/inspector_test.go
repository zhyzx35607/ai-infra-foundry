package inspector

import (
	"os"
	"path/filepath"
	"testing"
	"time"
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

func TestSampleReportsThrottlingDelta(t *testing.T) {
	root := t.TempDir()
	base := filepath.Join(root, "sys/fs/cgroup/team/service")
	if err := os.MkdirAll(base, 0700); err != nil {
		t.Fatal(err)
	}
	for name, value := range map[string]string{"cpu.max": "max 100000", "cpu.stat": "throttled_usec 70\n"} {
		if err := os.WriteFile(filepath.Join(base, name), []byte(value), 0600); err != nil {
			t.Fatal(err)
		}
	}
	const cgroup = "0::/team/service"
	go func() {
		time.Sleep(15 * time.Millisecond)
		_ = os.WriteFile(filepath.Join(base, "cpu.stat"), []byte("throttled_usec 95\n"), 0600)
	}()
	s, err := Sample(root, cgroup, 30*time.Millisecond)
	if err != nil {
		t.Fatal(err)
	}
	got := s.Scopes[len(s.Scopes)-1].CPU.ThrottlingDeltaUsec
	if got == nil || *got != 25 {
		t.Fatalf("throttling delta = %v, want 25", got)
	}
}
