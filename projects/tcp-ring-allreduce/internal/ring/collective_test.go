package ring

import (
	"context"
	"fmt"
	"net"
	"testing"
	"time"
)

func TestTCPRingCollectiveWithEmptyAndFragmentedPartitions(t *testing.T) {
	for _, tc := range []struct {
		name          string
		ranks, length int
		chunk         int
	}{
		{name: "empty partitions", ranks: 5, length: 1, chunk: 1},
		{name: "uneven fragmented shards", ranks: 3, length: 17, chunk: 2},
	} {
		t.Run(tc.name, func(t *testing.T) {
			listeners := make([]net.Listener, tc.ranks)
			peers := make([]string, tc.ranks)
			for rank := range listeners {
				listener, err := net.Listen("tcp", "127.0.0.1:0")
				if err != nil {
					t.Fatal(err)
				}
				listeners[rank] = listener
				peers[rank] = listener.Addr().String()
			}
			defer func() {
				for _, listener := range listeners {
					_ = listener.Close()
				}
			}()

			type rankOutcome struct {
				rank   int
				result Result
				err    error
			}
			outcomes := make(chan rankOutcome, tc.ranks)
			ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
			defer cancel()
			for rank, listener := range listeners {
				go func(rank int, listener net.Listener) {
					result, err := Run(ctx, Config{
						Rank:          uint32(rank),
						Ranks:         uint32(tc.ranks),
						RunID:         "integrationrun01",
						Peers:         peers,
						Length:        tc.length,
						Seed:          188,
						ChunkElements: tc.chunk,
						Listener:      listener,
					})
					outcomes <- rankOutcome{rank: rank, result: result, err: err}
				}(rank, listener)
			}
			for i := 0; i < tc.ranks; i++ {
				select {
				case outcome := <-outcomes:
					if outcome.err != nil {
						t.Errorf("rank %d: %v", outcome.rank, outcome.err)
						continue
					}
					if !outcome.result.MatchesReference || outcome.result.ElementsChecked != tc.length {
						t.Errorf("rank %d returned incomplete result: %+v", outcome.rank, outcome.result)
					}
					if outcome.result.MaxBufferBytes == 0 || outcome.result.MaxBufferBytes > outcome.result.BufferLimitBytes {
						t.Errorf("rank %d exceeded reported transport bound: %+v", outcome.rank, outcome.result)
					}
				case <-ctx.Done():
					t.Fatal(fmt.Errorf("collective did not finish: %w", ctx.Err()))
				}
			}
		})
	}
}
