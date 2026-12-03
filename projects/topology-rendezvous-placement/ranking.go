// Package placement implements deterministic weighted rendezvous placement.
package placement

import (
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	"math"
	"sort"
)

// Node is a placement target. Weight must be positive and finite. Rack and
// Zone are topology labels; Capacity is consumed by the batch planner.
type Node struct {
	ID       string  `json:"id"`
	Weight   float64 `json:"weight"`
	Rack     string  `json:"rack,omitempty"`
	Zone     string  `json:"zone,omitempty"`
	Capacity int     `json:"capacity,omitempty"`
}

// RankedNode is a node's position for one key. Score is the exponential-race
// value -ln(U)/Weight; smaller scores are preferred. Hash is the leading
// 64 bits of the domain-separated race digest and provides a stable secondary
// ordering when floating-point scores tie.
type RankedNode struct {
	Node  Node    `json:"node"`
	Score float64 `json:"score"`
	Hash  uint64  `json:"hash"`
	Rank  int     `json:"rank"`
}

// Rank returns weighted rendezvous order for key across nodes. For each
// key-node pair it hashes independently domain-separated key and node tokens,
// then derives U from the leading 52 digest bits. It minimizes -ln(U)/Weight,
// the standard exponential-race formulation of weighted rendezvous hashing.
// A fixed seed and identical inputs therefore produce identical results.
func Rank(key string, nodes []Node, seed uint64) ([]RankedNode, error) {
	if err := validateNodes(nodes); err != nil {
		return nil, err
	}
	seedBytes := make([]byte, 8)
	binary.BigEndian.PutUint64(seedBytes, seed)
	keyToken := domainHash("key", seedBytes, []byte(key))

	ranked := make([]RankedNode, 0, len(nodes))
	for _, node := range nodes {
		nodeToken := domainHash("node", seedBytes, []byte(node.ID))
		raceDigest := pairHash(keyToken, nodeToken)
		first := binary.BigEndian.Uint64(raceDigest[:8])
		// Use 52 bits so every integer and the half-step are exactly
		// representable as float64. This maps to the open interval (0, 1).
		x := first >> 12
		u := (float64(x) + 0.5) / float64(uint64(1)<<52)
		value := -math.Log(u) / node.Weight
		ranked = append(ranked, RankedNode{
			Node:  node,
			Score: value,
			Hash:  first,
		})
	}
	sort.Slice(ranked, func(i, j int) bool {
		if ranked[i].Score != ranked[j].Score {
			return ranked[i].Score < ranked[j].Score
		}
		if ranked[i].Hash != ranked[j].Hash {
			return ranked[i].Hash < ranked[j].Hash
		}
		return ranked[i].Node.ID < ranked[j].Node.ID
	})
	for i := range ranked {
		ranked[i].Rank = i + 1
	}
	return ranked, nil
}

func validateNodes(nodes []Node) error {
	seen := make(map[string]struct{}, len(nodes))
	for _, node := range nodes {
		if node.ID == "" {
			return errors.New("node ID must not be empty")
		}
		if _, ok := seen[node.ID]; ok {
			return fmt.Errorf("duplicate node ID %q", node.ID)
		}
		seen[node.ID] = struct{}{}
		if node.Weight <= 0 || math.IsNaN(node.Weight) || math.IsInf(node.Weight, 0) {
			return fmt.Errorf("node %q weight must be positive and finite", node.ID)
		}
	}
	return nil
}

// domainHash uses a versioned domain tag, a fixed-width seed, and a
// length-prefixed value. Length-prefixing prevents ambiguous concatenations.
func domainHash(domain string, seed, value []byte) [32]byte {
	h := sha256.New()
	h.Write([]byte("topology-rendezvous-placement/v1/"))
	h.Write([]byte(domain))
	h.Write([]byte{0})
	h.Write(seed)
	var length [8]byte
	binary.BigEndian.PutUint64(length[:], uint64(len(value)))
	h.Write(length[:])
	h.Write(value)
	var digest [32]byte
	copy(digest[:], h.Sum(nil))
	return digest
}

func pairHash(keyToken, nodeToken [32]byte) [32]byte {
	h := sha256.New()
	h.Write([]byte("topology-rendezvous-placement/v1/race\x00"))
	h.Write(keyToken[:])
	h.Write(nodeToken[:])
	var digest [32]byte
	copy(digest[:], h.Sum(nil))
	return digest
}
