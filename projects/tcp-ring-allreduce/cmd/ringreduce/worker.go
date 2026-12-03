package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"math"
	"net"
	"os"
	"strconv"
	"strings"
	"time"

	"tcp-ring-allreduce/ring"
)

type workerResult struct {
	Rank             uint32 `json:"rank"`
	MatchesReference bool   `json:"matches_reference"`
	TransferredBytes uint64 `json:"transferred_bytes"`
	MaxBufferBytes   uint64 `json:"max_buffer_bytes"`
	BufferLimitBytes uint64 `json:"buffer_limit_bytes"`
	MaxFrameBytes    uint64 `json:"max_frame_bytes"`
	ElementsChecked  int    `json:"elements_checked"`
}

func runWorker(args []string) error {
	flags := flag.NewFlagSet("worker", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	rankFlag := flags.Uint("rank", 0, "this rank's zero-based index")
	ranksFlag := flags.Uint("ranks", 0, "number of ranks in the ring")
	listenFlag := flags.String("listen", "", "local TCP listen address")
	peersFlag := flags.String("peers", "", "comma-separated rank TCP addresses")
	epochFlag := flags.Uint64("epoch", 0, "membership epoch")
	collectiveFlag := flags.Uint64("collective-id", 0, "collective identifier")
	lengthFlag := flags.Int("length", -1, "local vector length")
	seedFlag := flags.Uint64("seed", 0, "deterministic input seed")
	timeoutFlag := flags.Duration("timeout", 5*time.Second, "collective deadline")
	chunkFlag := flags.Int("chunk-elements", defaultChunkElements, "maximum elements in a network chunk")
	failFlag := flags.Bool("inject-failure", false, "disconnect after ring setup and before the first data frame")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return fmt.Errorf("unexpected worker argument %q", flags.Arg(0))
	}
	if *ranksFlag == 0 || *ranksFlag > 256 || *rankFlag >= *ranksFlag {
		return errors.New("--rank must be less than --ranks, which must be between 1 and 256")
	}
	if *listenFlag == "" || *peersFlag == "" {
		return errors.New("--listen and --peers are required")
	}
	if *lengthFlag < 0 {
		return errors.New("--length must be nonnegative")
	}
	if *timeoutFlag <= 0 {
		return errors.New("--timeout must be positive")
	}
	if *chunkFlag <= 0 {
		return errors.New("--chunk-elements must be positive")
	}
	peers := strings.Split(*peersFlag, ",")
	if len(peers) != int(*ranksFlag) {
		return fmt.Errorf("--peers has %d endpoints, want %d", len(peers), *ranksFlag)
	}
	for rank, peer := range peers {
		if strings.TrimSpace(peer) != peer || peer == "" {
			return fmt.Errorf("invalid peer endpoint at rank %d", rank)
		}
	}
	listener, err := net.Listen("tcp", *listenFlag)
	if err != nil {
		return fmt.Errorf("listen %s: %w", *listenFlag, err)
	}
	defer listener.Close()
	ctx, cancel := context.WithTimeout(context.Background(), *timeoutFlag)
	defer cancel()
	input := make([]float32, *lengthFlag)
	for index := range input {
		input[index] = verificationInput(*seedFlag, uint32(*rankFlag), index)
	}
	output, stats, err := ring.AllReduce(ctx, ring.Config{
		Rank:          uint32(*rankFlag),
		Ranks:         uint32(*ranksFlag),
		Epoch:         *epochFlag,
		CollectiveID:  *collectiveFlag,
		Peers:         peers,
		Length:        *lengthFlag,
		ChunkElements: *chunkFlag,
		Listener:      listener,
		InjectFailure: *failFlag,
	}, input)
	if err != nil {
		return err
	}
	if *failFlag {
		return errors.New("injected peer failure did not interrupt the collective")
	}
	matched, checked := compareAgainstRingReference(output, *seedFlag, uint32(*ranksFlag))
	if !matched {
		return fmt.Errorf("rank %d result differs from scalar FP32 reference at element %d", *rankFlag, checked)
	}
	return json.NewEncoder(os.Stdout).Encode(workerResult{
		Rank:             uint32(*rankFlag),
		MatchesReference: true,
		TransferredBytes: stats.TransferredBytes,
		MaxBufferBytes:   stats.MaxBufferBytes,
		BufferLimitBytes: stats.BufferLimitBytes,
		MaxFrameBytes:    stats.MaxFrameBytes,
		ElementsChecked:  checked,
	})
}

func workerArguments(rank, ranks, length int, peers []string, epoch, collectiveID, seed uint64, timeout time.Duration, injectFailure bool) []string {
	args := []string{
		"worker",
		"--rank", strconv.Itoa(rank),
		"--ranks", strconv.Itoa(ranks),
		"--listen", peers[rank],
		"--peers", strings.Join(peers, ","),
		"--epoch", strconv.FormatUint(epoch, 10),
		"--collective-id", strconv.FormatUint(collectiveID, 10),
		"--length", strconv.Itoa(length),
		"--seed", strconv.FormatUint(seed, 10),
		"--timeout", timeout.String(),
	}
	if injectFailure {
		args = append(args, "--inject-failure")
	}
	return args
}

const defaultChunkElements = 256

func compareAgainstRingReference(output []float32, seed uint64, ranks uint32) (bool, int) {
	for index, actual := range output {
		shard := ownerOfIndex(index, len(output), ranks)
		var expected float32
		for offset := uint32(0); offset < ranks; offset++ {
			rank := (shard + offset) % ranks
			value := verificationInput(seed, rank, index)
			if offset == 0 {
				expected = value
			} else {
				expected = expected + value
			}
		}
		if math.Float32bits(actual) != math.Float32bits(expected) {
			return false, index
		}
	}
	return true, len(output)
}

func verificationInput(seed uint64, rank uint32, index int) float32 {
	x := seed + uint64(rank)*0x9e3779b97f4a7c15 + uint64(index)*0xbf58476d1ce4e5b9
	x ^= x >> 30
	x *= 0xbf58476d1ce4e5b9
	x ^= x >> 27
	x *= 0x94d049bb133111eb
	x ^= x >> 31
	exponent := uint32(112 + (x>>32)%24)
	bits := exponent<<23 | uint32(x>>41)&0x7fffff
	if x&1 != 0 {
		bits |= 1 << 31
	}
	return math.Float32frombits(bits)
}

func ownerOfIndex(index, length int, ranks uint32) uint32 {
	base := length / int(ranks)
	extra := length % int(ranks)
	wideEnd := (base + 1) * extra
	if index < wideEnd {
		return uint32(index / (base + 1))
	}
	if base == 0 {
		return uint32(index)
	}
	return uint32(extra + (index-wideEnd)/base)
}
