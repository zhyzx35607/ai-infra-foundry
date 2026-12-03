package ring

import (
	"context"
	"fmt"
	"net"
	"testing"
	"time"

	"tcp-ring-allreduce/transport"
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

func TestPeerFailurePropagatesAbortAroundTCPRing(t *testing.T) {
	const ranks = 4
	listeners := make([]net.Listener, ranks)
	peers := make([]string, ranks)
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

	type outcome struct {
		rank int
		err  error
	}
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	results := make(chan outcome, ranks)
	started := time.Now()
	for rank, listener := range listeners {
		go func(rank int, listener net.Listener) {
			_, err := Run(ctx, Config{
				Rank:          uint32(rank),
				Ranks:         ranks,
				Epoch:         12,
				CollectiveID:  42,
				Peers:         peers,
				Length:        17,
				Seed:          1706,
				ChunkElements: 1,
				Listener:      listener,
				InjectFailure: rank == 2,
			})
			results <- outcome{rank: rank, err: err}
		}(rank, listener)
	}

	for range ranks {
		select {
		case result := <-results:
			if result.err == nil {
				t.Errorf("rank %d reported success after its peer disconnected", result.rank)
			}
		case <-ctx.Done():
			t.Fatalf("peer failure did not terminate all ranks within the deadline: %v", ctx.Err())
		}
	}
	if elapsed := time.Since(started); elapsed >= 3*time.Second {
		t.Fatalf("abort took the full deadline: %v", elapsed)
	}
}

func TestBroadcastAbortFitsFramePayloadBound(t *testing.T) {
	const payloadLimit = uint32(4)
	reader, writer := net.Pipe()
	defer reader.Close()
	defer writer.Close()
	deadline := time.Now().Add(time.Second)
	state := transferState{
		sendConn:   writer,
		cfg:        Config{Rank: 0, Ranks: 2},
		maxPayload: payloadLimit,
		deadline:   deadline,
	}
	done := make(chan struct{})
	go func() {
		state.broadcastAbort(7, transport.PhaseReduceScatter, fmt.Errorf("0123456789"))
		close(done)
	}()
	frame, _, err := transport.ReadFrameDeadline(reader, payloadLimit, deadline)
	if err != nil {
		t.Fatalf("read bounded abort frame: %v", err)
	}
	if frame.Phase != transport.PhaseAbort || string(frame.Payload) != "0123" {
		t.Fatalf("unexpected abort frame: %+v", frame)
	}
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("abort writer did not finish")
	}
}
