package sseclient

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync"
)

// Cursor is the opaque SSE event ID from which a consumer can resume.
// It is intentionally not interpreted or ordered by the checkpoint store.
type Cursor struct {
	ID string `json:"id"`
}

// CheckpointStore persists the last cursor explicitly committed by the caller.
// A cursor should only be committed after its event has been handled durably.
type CheckpointStore interface {
	Load(context.Context) (Cursor, error)
	Commit(context.Context, Cursor) error
}

// FileCheckpointStore stores one cursor as JSON and replaces it atomically.
// Commit serializes updates from this instance and does not return success
// until the renamed file and its containing directory have been synced.
type FileCheckpointStore struct {
	path string
	mu   sync.Mutex
}

// NewFileCheckpointStore creates a store for path. The parent directory must
// already exist; this avoids silently creating checkpoint state in a typoed
// location.
func NewFileCheckpointStore(path string) (*FileCheckpointStore, error) {
	if path == "" {
		return nil, errors.New("checkpoint path is empty")
	}
	return &FileCheckpointStore{path: path}, nil
}

type checkpointRecord struct {
	Cursor Cursor `json:"cursor"`
}

// Load returns the most recently committed cursor. A missing file represents
// a fresh consumer and returns an empty cursor without error.
func (s *FileCheckpointStore) Load(ctx context.Context) (Cursor, error) {
	if err := ctx.Err(); err != nil {
		return Cursor{}, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return Cursor{}, err
	}
	f, err := os.Open(s.path)
	if errors.Is(err, os.ErrNotExist) {
		return Cursor{}, nil
	}
	if err != nil {
		return Cursor{}, fmt.Errorf("open checkpoint: %w", err)
	}
	defer f.Close()
	dec := json.NewDecoder(io.LimitReader(f, 1<<20))
	var rec checkpointRecord
	if err := dec.Decode(&rec); err != nil {
		return Cursor{}, fmt.Errorf("decode checkpoint: %w", err)
	}
	var extra any
	if err := dec.Decode(&extra); err != io.EOF {
		if err == nil {
			return Cursor{}, errors.New("decode checkpoint: trailing JSON value")
		}
		return Cursor{}, fmt.Errorf("decode checkpoint: %w", err)
	}
	return rec.Cursor, nil
}

// Commit atomically replaces the stored cursor. The caller controls when a
// cursor becomes durable; receiving or parsing an event alone does not commit it.
func (s *FileCheckpointStore) Commit(ctx context.Context, cursor Cursor) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return err
	}
	dir := filepath.Dir(s.path)
	f, err := os.CreateTemp(dir, ".sse-checkpoint-*")
	if err != nil {
		return fmt.Errorf("create checkpoint temp file: %w", err)
	}
	temp := f.Name()
	defer os.Remove(temp)
	if err := f.Chmod(0o600); err != nil {
		f.Close()
		return fmt.Errorf("set checkpoint permissions: %w", err)
	}
	encErr := json.NewEncoder(f).Encode(checkpointRecord{Cursor: cursor})
	if encErr != nil {
		f.Close()
		return fmt.Errorf("write checkpoint: %w", encErr)
	}
	if err := f.Sync(); err != nil {
		f.Close()
		return fmt.Errorf("sync checkpoint: %w", err)
	}
	if err := f.Close(); err != nil {
		return fmt.Errorf("close checkpoint: %w", err)
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := os.Rename(temp, s.path); err != nil {
		return fmt.Errorf("replace checkpoint: %w", err)
	}
	d, err := os.Open(dir)
	if err != nil {
		return fmt.Errorf("open checkpoint directory: %w", err)
	}
	defer d.Close()
	if err := d.Sync(); err != nil {
		return fmt.Errorf("sync checkpoint directory: %w", err)
	}
	return nil
}
