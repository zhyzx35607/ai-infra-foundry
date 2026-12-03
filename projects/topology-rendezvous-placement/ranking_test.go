package placement

import (
	"math"
	"strconv"
	"testing"
)

func TestRankStableAndWeighted(t *testing.T) {
	nodes := []Node{
		{ID: "light", Weight: 1},
		{ID: "heavy", Weight: 3},
	}
	first, err := Rank("replica-7", nodes, 7319)
	if err != nil {
		t.Fatal(err)
	}
	second, err := Rank("replica-7", []Node{nodes[1], nodes[0]}, 7319)
	if err != nil {
		t.Fatal(err)
	}
	if len(first) != len(second) {
		t.Fatalf("rank lengths differ: %d != %d", len(first), len(second))
	}
	for i := range first {
		if first[i].Node.ID != second[i].Node.ID || first[i].Score != second[i].Score || first[i].Rank != i+1 {
			t.Fatalf("ranking changed with input order at %d: %#v != %#v", i, first[i], second[i])
		}
		if i > 0 && first[i-1].Score > first[i].Score {
			t.Fatalf("scores are not ascending: %#v", first)
		}
	}

	// Across independent keys, exponential-race wins should follow the 1:3
	// weight ratio within a conservative deterministic statistical tolerance.
	const keys = 12000
	heavyWins := 0
	for i := 0; i < keys; i++ {
		ranked, err := Rank("key-"+strconv.Itoa(i), nodes, 19)
		if err != nil {
			t.Fatal(err)
		}
		if ranked[0].Node.ID == "heavy" {
			heavyWins++
		}
	}
	share := float64(heavyWins) / keys
	if math.Abs(share-0.75) > 0.035 {
		t.Fatalf("heavy node won %.3f of keys; want near .75", share)
	}
}

func TestRankRejectsInvalidNodes(t *testing.T) {
	tests := []struct {
		name  string
		nodes []Node
	}{
		{"empty ID", []Node{{Weight: 1}}},
		{"duplicate ID", []Node{{ID: "same", Weight: 1}, {ID: "same", Weight: 2}}},
		{"zero weight", []Node{{ID: "zero", Weight: 0}}},
		{"non-finite weight", []Node{{ID: "nan", Weight: math.NaN()}}},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			if _, err := Rank("key", test.nodes, 1); err == nil {
				t.Fatal("expected validation error")
			}
		})
	}
}
