package mux

import (
	"context"
	"fmt"
	"net/http"
	"time"
)

// DemoHandler streams deterministic synthetic SSE events, intentionally fragmented by writes.
func DemoHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		w.Header().Set("Cache-Control", "no-cache")
		f, ok := w.(http.Flusher)
		if !ok {
			http.Error(w, "streaming unsupported", http.StatusInternalServerError)
			return
		}
		for i := 0; i < 5; i++ {
			frame := fmt.Sprintf("id: %d\ndata: token-%d\n\n", i, i)
			for j := 0; j < len(frame); j += 3 {
				end := j + 3
				if end > len(frame) {
					end = len(frame)
				}
				if _, err := w.Write([]byte(frame[j:end])); err != nil {
					return
				}
				f.Flush()
				select {
				case <-r.Context().Done():
					return
				case <-time.After(10 * time.Millisecond):
				}
			}
		}
		_, _ = w.Write([]byte("event: done\ndata: [DONE]\n\n"))
		f.Flush()
	})
}

// RunUpstream parses upstream SSE frames and publishes events into a bounded stream.
func RunUpstream(ctx context.Context, p *Parser, s *Stream, source <-chan []byte) error {
	for {
		select {
		case <-ctx.Done():
			s.Cancel()
			return ctx.Err()
		case chunk, ok := <-source:
			if !ok {
				events, err := p.Flush()
				if err != nil {
					s.counters.FramingErrors.Add(1)
					return err
				}
				for _, e := range events {
					if err := s.Publish(ctx, []byte(e.Data)); err != nil {
						return err
					}
				}
				s.finish()
				return nil
			}
			events, err := p.Feed(chunk)
			if err != nil {
				s.counters.FramingErrors.Add(1)
				return err
			}
			for _, e := range events {
				if err := s.Publish(ctx, []byte(e.Data)); err != nil {
					return err
				}
			}
		}
	}
}
