package sseclient

import (
	"errors"
	"testing"
	"time"
)

func TestParserFragmentedFrameAndStreamFields(t *testing.T) {
	p := NewParser(Limits{})
	var got []Event
	for _, part := range []string{"\xef\xbb\xbf: ping\r", "\ndata: first\r", "\ndata:second\nevent: update\nid: 17\nretry: 125\n\n"} {
		events, err := p.Feed([]byte(part))
		if err != nil {
			t.Fatal(err)
		}
		got = append(got, events...)
	}
	if len(got) != 1 {
		t.Fatalf("got %d events", len(got))
	}
	if got[0].Data != "first\nsecond" || got[0].Type != "update" || got[0].ID != "17" || !got[0].HasRetry || got[0].Retry != 125*time.Millisecond {
		t.Fatalf("unexpected event: %#v", got[0])
	}
	if p.LastEventID() != "17" {
		t.Fatalf("last id = %q", p.LastEventID())
	}
}

func TestParserEmptyDataAndIDOnlyBlock(t *testing.T) {
	p := NewParser(Limits{})
	events, err := p.Feed([]byte("id: old\n\ndata:\n\n"))
	if err != nil {
		t.Fatal(err)
	}
	if len(events) != 1 || events[0].Data != "" || events[0].ID != "old" {
		t.Fatalf("unexpected events: %#v", events)
	}
}

func TestParserBoundsAndClose(t *testing.T) {
	p := NewParser(Limits{MaxLineBytes: 3})
	if _, err := p.Feed([]byte("data")); !errors.Is(err, ErrLineTooLarge) {
		t.Fatalf("expected line bound error, got %v", err)
	}
	q := NewParser(Limits{})
	if _, err := q.Feed([]byte("data: final")); err != nil {
		t.Fatal(err)
	}
	events, err := q.Close()
	if err != nil {
		t.Fatal(err)
	}
	if len(events) != 1 || events[0].Data != "final" {
		t.Fatalf("close events: %#v", events)
	}
	if _, err := q.Feed(nil); err == nil {
		t.Fatal("expected feed-after-close error")
	}
}
