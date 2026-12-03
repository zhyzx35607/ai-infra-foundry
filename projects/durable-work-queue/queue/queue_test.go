package queue

import (
	"encoding/json"
	"errors"
	"path/filepath"
	"testing"
	"time"
)

func TestDeduplicationFencingAndAcknowledgementSurviveRestart(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.journal")
	q, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	payload := json.RawMessage(`{"value":1}`)
	first, duplicate, err := q.Enqueue("request-1", payload)
	if err != nil || duplicate {
		t.Fatalf("first enqueue = (%v, %v, %v)", first, duplicate, err)
	}
	repeated, duplicate, err := q.Enqueue("request-1", payload)
	if err != nil || !duplicate || repeated.ID != first.ID {
		t.Fatalf("duplicate enqueue = (%v, %v, %v)", repeated, duplicate, err)
	}
	lease, err := q.Lease("worker-a", 2*time.Second)
	if err != nil || lease == nil || lease.Generation != 1 {
		t.Fatalf("first lease = (%v, %v)", lease, err)
	}
	if err := q.Close(); err != nil {
		t.Fatal(err)
	}

	q, err = Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer q.Close()
	if err := q.Ack(lease.ID, "worker-a", lease.Generation+1); !errors.Is(err, ErrStaleLease) {
		t.Fatalf("future-generation acknowledgement = %v, want stale", err)
	}
	if err := q.Ack(lease.ID, "worker-b", lease.Generation); !errors.Is(err, ErrStaleLease) {
		t.Fatalf("wrong-worker acknowledgement = %v, want stale", err)
	}
	if err := q.Ack(lease.ID, "worker-a", lease.Generation); err != nil {
		t.Fatal(err)
	}
	if item, err := q.Lease("worker-b", time.Second); err != nil {
		t.Fatal(err)
	} else if item != nil {
		t.Fatalf("acknowledged item was delivered again: %+v", item)
	}
	result, duplicate, err := q.Enqueue("request-1", payload)
	if err != nil || !duplicate || result.ID != first.ID {
		t.Fatalf("restart deduplication = (%v, %v, %v)", result, duplicate, err)
	}
}

func TestExpiredLeasePersistsBoundedRetryAndFencesOldAck(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.journal")
	q, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer q.Close()
	item, _, err := q.Enqueue("retry-me", json.RawMessage(`"payload"`))
	if err != nil {
		t.Fatal(err)
	}
	firstLease, err := q.Lease("worker-a", time.Millisecond)
	if err != nil || firstLease == nil {
		t.Fatalf("lease = (%v, %v)", firstLease, err)
	}
	time.Sleep(3 * time.Millisecond)
	if err := q.Ack(item.ID, "worker-a", firstLease.Generation); !errors.Is(err, ErrStaleLease) {
		t.Fatalf("expired acknowledgement = %v, want stale", err)
	}
	if next, err := q.Lease("worker-b", time.Second); err != nil || next != nil {
		t.Fatalf("retry ignored backoff: item=%v err=%v", next, err)
	}
	time.Sleep(retryBase + 20*time.Millisecond)
	secondLease, err := q.Lease("worker-b", time.Second)
	if err != nil || secondLease == nil || secondLease.Generation != firstLease.Generation+1 || secondLease.Attempts != firstLease.Attempts+1 {
		t.Fatalf("redelivery lease = (%v, %v)", secondLease, err)
	}
	if err := q.Ack(item.ID, "worker-a", firstLease.Generation); !errors.Is(err, ErrStaleLease) {
		t.Fatalf("old generation acknowledgement = %v, want stale", err)
	}
	if err := q.Ack(item.ID, "worker-b", secondLease.Generation); err != nil {
		t.Fatal(err)
	}
}
