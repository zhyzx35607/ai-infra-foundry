package main

import (
	"context"
	"encoding/json"
	"flag"
	"log"
	"net/http"
	"os"
	"time"

	mux "sse-multiplexer"
)

func main() {
	addr := flag.String("addr", ":8080", "HTTP listen address")
	queueBytes := flag.Int("queue-bytes", 1024, "per-consumer queue bound")
	replayEvents := flag.Int("replay-events", 32, "retained event count")
	events := flag.Int("events", 100, "events in the slow-consumer exercise")
	consumerDelay := flag.Duration("consumer-delay", 10*time.Millisecond, "delay between consumed events")
	flag.Parse()

	counters := &mux.Counters{}
	m := mux.New(mux.Config{QueueBytes: *queueBytes, ReplayEvents: *replayEvents}, counters)
	sub, _, err := m.Subscribe(context.Background(), *queueBytes, mux.DropNewest, "")
	if err != nil {
		log.Fatal(err)
	}
	for i := 0; i < *events; i++ {
		_ = m.Publish(context.Background(), "load-driver", mux.Event{Event: "message", Data: "synthetic-event"})
	}
	go func() {
		for {
			if _, err := sub.Next(context.Background()); err != nil {
				return
			}
			time.Sleep(*consumerDelay)
		}
	}()
	replay, err := m.Resume("0")
	if err != nil {
		log.Fatal(err)
	}
	result := struct {
		QueueLimit int          `json:"queue_limit_bytes"`
		Snapshot   mux.Snapshot `json:"counters"`
		ReplayGap  bool         `json:"replay_gap"`
	}{*queueBytes, counters.Snapshot(), replay.Gap}
	if err := json.NewEncoder(os.Stdout).Encode(result); err != nil {
		log.Fatal(err)
	}

	http.Handle("/events", m.Handler(*queueBytes, mux.DropNewest))
	http.Handle("/metrics", m.StatsHandler())
	log.Printf("HTTP SSE endpoint listening on %s", *addr)
	log.Fatal(http.ListenAndServe(*addr, nil))
}
