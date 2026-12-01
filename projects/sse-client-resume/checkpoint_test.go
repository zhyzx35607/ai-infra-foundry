package sseclient

import (
	"context"
	"os"
	"path/filepath"
	"testing"
)

func TestFileCheckpointCommitAndReload(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state", "cursor.json")
	if err := os.Mkdir(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	store, err := NewFileCheckpointStore(path)
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	if got, err := store.Load(ctx); err != nil || got.ID != "" {
		t.Fatalf("fresh load = %q, %v; want empty, nil", got, err)
	}
	if err := store.Commit(ctx, Cursor{ID: "opaque/id:42"}); err != nil {
		t.Fatal(err)
	}
	reloaded, err := NewFileCheckpointStore(path)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := reloaded.Load(ctx); err != nil || got.ID != "opaque/id:42" {
		t.Fatalf("reload = %q, %v; want opaque/id:42, nil", got, err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o600 {
		t.Fatalf("checkpoint permissions = %o; want 600", info.Mode().Perm())
	}
}

func TestFileCheckpointCanceledCommitDoesNotReplace(t *testing.T) {
	path := filepath.Join(t.TempDir(), "cursor.json")
	store, err := NewFileCheckpointStore(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := store.Commit(context.Background(), Cursor{ID: "before"}); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if err := store.Commit(ctx, Cursor{ID: "after"}); err == nil {
		t.Fatal("canceled commit succeeded")
	}
	got, err := store.Load(context.Background())
	if err != nil || got.ID != "before" {
		t.Fatalf("load after canceled commit = %q, %v; want before, nil", got, err)
	}
}
