// Package ring exposes the FP32 all-reduce runtime.
package ring

import (
	"context"

	internal "tcp-ring-allreduce/internal/ring"
)

// Config describes one member of a TCP ring. Listener must be bound before
// AllReduce starts so every rank can discover the ring endpoints.
type Config = internal.Config

// Stats reports transport cost and communication-buffer bounds. Tensor storage
// is excluded from the buffer values.
type Stats = internal.Stats

// AllReduce sums input across the TCP ring and returns an independent result
// slice. Input is not modified. Config.Length must equal len(input).
func AllReduce(ctx context.Context, cfg Config, input []float32) ([]float32, Stats, error) {
	return internal.AllReduce(ctx, cfg, input)
}
