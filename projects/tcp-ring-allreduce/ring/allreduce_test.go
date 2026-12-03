package ring

import (
	"context"
	"math"
	"net"
	"testing"
	"time"
)

func TestAllReduceUsesCallerFP32TensorAndPreservesInput(t *testing.T) {
	const ranks = 3
	listeners := make([]net.Listener, ranks)
	peers := make([]string, ranks)
	for rank := range listeners {
		listener, err := net.Listen("tcp", "localhost:0")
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

	inputs := [][]float32{
		{1e20, 1e20, 1e20, 1e20, 1e20},
		{-1e20, -1e20, -1e20, -1e20, -1e20},
		{3, 3, 3, 3, 3},
	}
	inputsBefore := make([][]float32, ranks)
	for rank := range inputs {
		inputsBefore[rank] = append([]float32(nil), inputs[rank]...)
	}
	expected := []float32{3, 3, 0, 0, 0}
	type outcome struct {
		rank   int
		output []float32
		stats  Stats
		err    error
	}
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	results := make(chan outcome, ranks)
	for rank, listener := range listeners {
		go func(rank int, listener net.Listener) {
			output, stats, err := AllReduce(ctx, Config{
				Rank:          uint32(rank),
				Ranks:         ranks,
				Epoch:         4,
				CollectiveID:  9,
				Peers:         peers,
				Length:        len(expected),
				ChunkElements: 1,
				Listener:      listener,
			}, inputs[rank])
			results <- outcome{rank: rank, output: output, stats: stats, err: err}
		}(rank, listener)
	}

	for range ranks {
		select {
		case result := <-results:
			if result.err != nil {
				t.Errorf("rank %d: %v", result.rank, result.err)
				continue
			}
			for index, want := range expected {
				if math.Float32bits(result.output[index]) != math.Float32bits(want) {
					t.Errorf("rank %d output[%d] = %v, want %v", result.rank, index, result.output[index], want)
				}
			}
			for index, value := range inputsBefore[result.rank] {
				if math.Float32bits(inputs[result.rank][index]) != math.Float32bits(value) {
					t.Errorf("rank %d mutated caller input at element %d", result.rank, index)
					break
				}
			}
			if result.stats.TransferredBytes == 0 || result.stats.MaxBufferBytes > result.stats.BufferLimitBytes {
				t.Errorf("rank %d returned invalid transport stats: %+v", result.rank, result.stats)
			}
		case <-ctx.Done():
			t.Fatalf("all-reduce did not finish: %v", ctx.Err())
		}
	}
}
