package sseclient

import (
	"context"
	"io"
	"strings"
	"testing"
	"time"
)

type memoryStore struct{ cursor Cursor }

func (m *memoryStore) Load(context.Context) (Cursor, error)     { return m.cursor, nil }
func (m *memoryStore) Commit(_ context.Context, c Cursor) error { m.cursor = c; return nil }

type response struct {
	body string
	gap  *GapError
}
type sequenceTransport struct {
	responses []response
	opens     int
}

func (s *sequenceTransport) Open(_ context.Context, cursor string) (io.ReadCloser, error) {
	if s.opens >= len(s.responses) {
		return nil, io.EOF
	}
	r := s.responses[s.opens]
	s.opens++
	if r.gap != nil {
		return nil, &GapError{Requested: cursor, Earliest: r.gap.Earliest}
	}
	return io.NopCloser(strings.NewReader(r.body)), nil
}

func TestRunRecoversGapSuppressesDuplicateAndCommitsAcknowledgedEvents(t *testing.T) {
	store := &memoryStore{}
	transport := &sequenceTransport{responses: []response{
		{gap: &GapError{Earliest: "1"}},
		{body: "id: 2\r\ndata: alpha\n\nevent: change\nid: 2\ndata: duplicate\n\nid: 3\ndata: omega\n\n"},
	}}
	var delivered []string
	client := Client{Transport: transport, Store: store, Config: ClientConfig{
		InitialRetry: time.Nanosecond, MaxRetry: time.Nanosecond, MaxReconnects: 2,
		Sleep: func(context.Context, time.Duration) error { return nil },
		OnGap: func(_ context.Context, g *GapError) error {
			if g.Earliest != "1" {
				t.Fatalf("unexpected gap: %+v", g)
			}
			return nil
		},
	}}
	if err := client.Run(context.Background(), func(_ context.Context, e Event) error { delivered = append(delivered, e.ID+":"+e.Data); return nil }); err != nil {
		t.Fatal(err)
	}
	if got, want := strings.Join(delivered, "|"), "2:alpha|3:omega"; got != want {
		t.Fatalf("delivered %q, want %q", got, want)
	}
	if store.cursor.ID != "3" {
		t.Fatalf("cursor %q, want 3", store.cursor.ID)
	}
	if transport.opens != 2 {
		t.Fatalf("opened %d responses, want 2", transport.opens)
	}
}

func TestNumericGapDetector(t *testing.T) {
	if NumericIDGap("4", "5") || !NumericIDGap("4", "7") || NumericIDGap("cursor-a", "cursor-b") {
		t.Fatal("numeric gap detector did not distinguish adjacent, skipped, and opaque IDs")
	}
}
