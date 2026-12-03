// Package backend provides deterministic CPU inference backends.
package backend

import (
	"context"
	"errors"
	"fmt"
	"math"

	"deadlinebatch/scheduler"
)

var (
	ErrInvalidDimensions = errors.New("invalid dense linear dimensions")
	ErrInvalidRequest    = errors.New("invalid inference request")
	ErrNonFiniteValue    = errors.New("inference input or output contains a non-finite value")
)

// DenseLinear evaluates y = W*x + b using row-major weights. It owns immutable
// copies of the model parameters and is safe for concurrent use.
type DenseLinear struct {
	inputDim  int
	outputDim int
	weights   []float64
	bias      []float64
}

// NewDenseLinear constructs an affine layer. weights must contain
// outputDim*inputDim values in row-major order and bias must contain
// outputDim values.
func NewDenseLinear(inputDim, outputDim int, weights, bias []float64) (*DenseLinear, error) {
	if inputDim <= 0 || outputDim <= 0 || inputDim > int(^uint(0)>>1)/outputDim {
		return nil, ErrInvalidDimensions
	}
	if len(weights) != inputDim*outputDim || len(bias) != outputDim {
		return nil, ErrInvalidDimensions
	}
	for _, value := range weights {
		if !isFinite(value) {
			return nil, ErrNonFiniteValue
		}
	}
	for _, value := range bias {
		if !isFinite(value) {
			return nil, ErrNonFiniteValue
		}
	}

	return &DenseLinear{
		inputDim:  inputDim,
		outputDim: outputDim,
		weights:   append([]float64(nil), weights...),
		bias:      append([]float64(nil), bias...),
	}, nil
}

// Parameters returns copies of the row-major weights and bias for reference
// execution and diagnostics.
func (d *DenseLinear) Parameters() (weights, bias []float64) {
	if d == nil {
		return nil, nil
	}
	return append([]float64(nil), d.weights...), append([]float64(nil), d.bias...)
}

// Infer applies the same model independently to every request. Results retain
// request order and each result carries the corresponding request ID.
func (d *DenseLinear) Infer(ctx context.Context, requests []scheduler.Request) ([]scheduler.Result, error) {
	if d == nil {
		return nil, errors.New("nil dense linear backend")
	}
	if len(requests) == 0 {
		return []scheduler.Result{}, nil
	}
	if ctx == nil {
		return nil, errors.New("nil inference context")
	}

	results := make([]scheduler.Result, len(requests))
	seenIDs := make(map[string]struct{}, len(requests))
	for requestIndex, request := range requests {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		if request.ID == "" {
			return nil, fmt.Errorf("%w: request %d has an empty ID", ErrInvalidRequest, requestIndex)
		}
		if _, exists := seenIDs[request.ID]; exists {
			return nil, fmt.Errorf("%w: duplicate ID %q", ErrInvalidRequest, request.ID)
		}
		seenIDs[request.ID] = struct{}{}
		if len(request.Input) != d.inputDim {
			return nil, fmt.Errorf("%w: request %q has %d input values, want %d", ErrInvalidRequest, request.ID, len(request.Input), d.inputDim)
		}
		for _, value := range request.Input {
			if !isFinite(value) {
				return nil, fmt.Errorf("%w: request %q", ErrNonFiniteValue, request.ID)
			}
		}

		output := make([]float64, d.outputDim)
		for row := 0; row < d.outputDim; row++ {
			if err := ctx.Err(); err != nil {
				return nil, err
			}
			value := d.bias[row]
			weightOffset := row * d.inputDim
			for column, input := range request.Input {
				if column&1023 == 0 {
					if err := ctx.Err(); err != nil {
						return nil, err
					}
				}
				value += d.weights[weightOffset+column] * input
			}
			if !isFinite(value) {
				return nil, fmt.Errorf("%w: request %q output %d", ErrNonFiniteValue, request.ID, row)
			}
			output[row] = value
		}
		results[requestIndex] = scheduler.Result{ID: request.ID, Output: output}
	}
	return results, nil
}

func isFinite(value float64) bool {
	return !math.IsNaN(value) && !math.IsInf(value, 0)
}
