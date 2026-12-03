package backend

import (
	"context"
	"errors"
	"math"
	"testing"

	"deadlinebatch/scheduler"
)

func TestDenseLinearDemultiplexesRequests(t *testing.T) {
	weights := []float64{1, 2, -1, 3}
	bias := []float64{0.5, -2}
	model, err := NewDenseLinear(2, 2, weights, bias)
	if err != nil {
		t.Fatal(err)
	}
	weights[0] = 99
	bias[0] = 99

	requests := []scheduler.Request{
		{ID: "first", Input: []float64{2, 4}},
		{ID: "second", Input: []float64{-3, 1}},
	}
	results, err := model.Infer(context.Background(), requests)
	if err != nil {
		t.Fatal(err)
	}
	if len(results) != 2 || results[0].ID != "first" || results[1].ID != "second" {
		t.Fatalf("unexpected result mapping: %#v", results)
	}
	want := [][]float64{{10.5, 8}, {-0.5, 4}}
	for i := range want {
		for j, value := range want[i] {
			if results[i].Output[j] != value {
				t.Fatalf("result %d output %d = %v, want %v", i, j, results[i].Output[j], value)
			}
		}
	}
}

func TestDenseLinearRejectsInvalidAndCancelledInference(t *testing.T) {
	if _, err := NewDenseLinear(2, 1, []float64{1}, []float64{0}); !errors.Is(err, ErrInvalidDimensions) {
		t.Fatalf("expected dimension error, got %v", err)
	}
	model, err := NewDenseLinear(1, 1, []float64{1}, []float64{0})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := model.Infer(context.Background(), []scheduler.Request{{ID: "bad", Input: []float64{math.NaN()}}}); !errors.Is(err, ErrNonFiniteValue) {
		t.Fatalf("expected non-finite input error, got %v", err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := model.Infer(ctx, []scheduler.Request{{ID: "cancelled", Input: []float64{1}}}); !errors.Is(err, context.Canceled) {
		t.Fatalf("expected cancellation error, got %v", err)
	}
}
