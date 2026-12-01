package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"strings"
	"time"

	sse "sse-client-resume"
)

type fixture struct {
	Chunks []string `json:"chunks"`
	Gap    *struct {
		Requested string `json:"requested"`
		Earliest  string `json:"earliest"`
	} `json:"gap,omitempty"`
}
type recorded struct {
	Fixtures []fixture `json:"fixtures"`
}
type replayTransport struct {
	fixtures []fixture
	opens    int
}

func (t *replayTransport) Open(_ context.Context, cursor string) (io.ReadCloser, error) {
	if t.opens >= len(t.fixtures) {
		return nil, io.EOF
	}
	f := t.fixtures[t.opens]
	t.opens++
	if f.Gap != nil {
		return nil, &sse.GapError{Requested: cursor, Earliest: f.Gap.Earliest}
	}
	return io.NopCloser(strings.NewReader(strings.Join(f.Chunks, ""))), nil
}

func main() {
	fixturePath := flag.String("fixture", "", "JSON fixture with sequential stream opens and arbitrary chunks")
	checkpointPath := flag.String("checkpoint", "replay.checkpoint", "durable cursor file")
	flag.Parse()
	if *fixturePath == "" {
		fmt.Fprintln(os.Stderr, "usage: replay -fixture FILE [-checkpoint FILE]")
		os.Exit(2)
	}
	b, err := os.ReadFile(*fixturePath)
	fatalIf(err)
	var data recorded
	fatalIf(json.Unmarshal(b, &data))
	if len(data.Fixtures) == 0 {
		fatalIf(errors.New("fixture has no stream opens"))
	}
	store, err := sse.NewFileCheckpointStore(*checkpointPath)
	fatalIf(err)
	transport := &replayTransport{fixtures: data.Fixtures}
	var delivered []string
	client := sse.Client{Transport: transport, Store: store, Config: sse.ClientConfig{
		InitialRetry: time.Nanosecond, MaxRetry: time.Nanosecond, MaxReconnects: len(data.Fixtures),
		CompareIDs: sse.NumericIDOrder,
		DetectGap:  sse.NumericIDGap,
		Sleep:      func(context.Context, time.Duration) error { return nil },
		OnGap: func(_ context.Context, g *sse.GapError) error {
			fmt.Printf("gap requested=%q earliest=%q\n", g.Requested, g.Earliest)
			return nil
		},
	}}
	err = client.Run(context.Background(), func(_ context.Context, e sse.Event) error {
		delivered = append(delivered, e.ID)
		fmt.Printf("deliver id=%q type=%q data=%q\n", e.ID, e.Type, e.Data)
		return nil
	})
	if err != nil && !errors.Is(err, io.EOF) {
		fatalIf(err)
	}
	cursor, err := store.Load(context.Background())
	fatalIf(err)
	fmt.Printf("summary cursor=%q delivered=%v opens=%d\n", cursor.ID, delivered, transport.opens)
}
func fatalIf(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
