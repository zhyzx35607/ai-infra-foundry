package mux

import (
	"context"
	"fmt"
	"net/http"
	"strconv"
	"time"
)

func (m *Multiplexer) Handler(queueBytes int, policy OverflowPolicy) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet {
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		last := r.Header.Get("Last-Event-ID")
		if last == "" {
			last = r.URL.Query().Get("lastEventID")
		}
		sub, replay, err := m.Subscribe(r.Context(), queueBytes, policy, last)
		if err != nil {
			http.Error(w, "invalid Last-Event-ID", http.StatusBadRequest)
			return
		}
		defer m.Unsubscribe(sub)
		w.Header().Set("Content-Type", "text/event-stream")
		w.Header().Set("Cache-Control", "no-cache")
		w.Header().Set("X-Accel-Buffering", "no")
		flusher, ok := w.(http.Flusher)
		if !ok {
			http.Error(w, "streaming unsupported", http.StatusInternalServerError)
			return
		}
		if replay.Gap {
			_, _ = fmt.Fprintf(w, "event: replay-gap\ndata: requested event is older than retained history\nid: %d\n\n", replay.Oldest-1)
			flusher.Flush()
		}
		for _, e := range replay.Events {
			if err := Encode(w, e); err != nil {
				return
			}
			flusher.Flush()
		}
		for {
			e, err := sub.Next(r.Context())
			if err != nil {
				return
			}
			started := time.Now()
			if err = Encode(w, e); err != nil {
				return
			}
			flusher.Flush()
			m.counters.LatencyNanos.Add(time.Since(started).Nanoseconds())
		}
	})
}

func (m *Multiplexer) PublishSource(ctx context.Context, source string, e Event) error {
	return m.Publish(ctx, source, e)
}
func (m *Multiplexer) StatsHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		s := m.counters.Snapshot()
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		_, _ = fmt.Fprintf(w, "queued_bytes %d\ndropped_total %d\nreplay_events_total %d\nreplay_gaps_total %d\npublished_total %d\nlatency_nanoseconds_total %d\n", s.QueuedBytes, s.Dropped, s.ReplayEvents, s.ReplayGaps, s.Published, s.LatencyNanos)
	})
}

func IDHeaderValue(r *http.Request) uint64 {
	n, _ := strconv.ParseUint(r.Header.Get("Last-Event-ID"), 10, 64)
	return n
}
