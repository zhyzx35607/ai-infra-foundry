package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"net"
	"os"
	"strconv"
	"strings"
	"time"

	"tcp-ring-allreduce/internal/ring"
)

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "rank:", err)
		os.Exit(1)
	}
}

func run() error {
	flags := flag.NewFlagSet("rank", flag.ContinueOnError)
	flags.SetOutput(os.Stderr)
	rankFlag := flags.Uint("rank", 0, "this rank's zero-based index")
	ranksFlag := flags.Uint("ranks", 0, "number of ranks in the ring")
	listenFlag := flags.String("listen", "", "local TCP listen address")
	peersFlag := flags.String("peers", "", "comma-separated rank TCP addresses")
	runIDFlag := flags.String("run-id", "", "16-byte collective run identity")
	lengthFlag := flags.Int("length", -1, "local vector length")
	seedFlag := flags.Uint64("seed", 0, "deterministic input seed")
	timeoutFlag := flags.Duration("timeout", 5*time.Second, "collective deadline")
	chunkFlag := flags.Int("chunk-elements", ring.DefaultChunkElements, "maximum float64 values per frame")
	failFlag := flags.Bool("inject-failure", false, "exit after binding without completing the collective")
	corruptFlag := flags.Bool("inject-corrupt-frame", false, "send one frame with an invalid checksum")
	if err := flags.Parse(os.Args[1:]); err != nil {
		return err
	}
	if *ranksFlag == 0 || *rankFlag >= *ranksFlag {
		return errors.New("--rank must be less than nonzero --ranks")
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
	for i, peer := range peers {
		if strings.TrimSpace(peer) != peer || peer == "" {
			return fmt.Errorf("invalid peer endpoint at rank %d", i)
		}
	}
	if _, err := strconv.ParseUint(*runIDFlag, 16, 64); err != nil || len(*runIDFlag) != 16 {
		return errors.New("--run-id must be 16 hexadecimal characters")
	}
	listener, err := net.Listen("tcp", *listenFlag)
	if err != nil {
		return fmt.Errorf("listen %s: %w", *listenFlag, err)
	}
	if *failFlag {
		// Keep the listener available briefly so all other processes can enter
		// connection setup; exiting then exercises real peer teardown.
		time.Sleep(250 * time.Millisecond)
		_ = listener.Close()
		return errors.New("injected rank failure")
	}
	ctx, cancel := context.WithTimeout(context.Background(), *timeoutFlag)
	defer cancel()
	result, err := ring.Run(ctx, ring.Config{
		Rank:          uint32(*rankFlag),
		Ranks:         uint32(*ranksFlag),
		RunID:         *runIDFlag,
		Peers:         peers,
		Length:        *lengthFlag,
		Seed:          *seedFlag,
		ChunkElements: *chunkFlag,
		Listener:      listener,
		CorruptFirst:  *corruptFlag,
	})
	if err != nil {
		return err
	}
	if !result.MatchesReference || result.ElementsChecked != *lengthFlag {
		return fmt.Errorf("rank %d did not verify every element against the sequential reference", *rankFlag)
	}
	return json.NewEncoder(os.Stdout).Encode(result)
}
