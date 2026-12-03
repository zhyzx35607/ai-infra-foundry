package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"math/rand"
	"os"
	"sort"
	"strings"

	"spilljoin"
)

type generatedRows struct {
	random    *rand.Rand
	remaining int
	index     int
	prefix    string
	keyRange  int
}

func newGeneratedRows(seed int64, count int, prefix string) *generatedRows {
	keyRange := count/2 + 1
	if keyRange < 64 {
		keyRange = 64
	}
	return &generatedRows{
		random:    rand.New(rand.NewSource(seed)),
		remaining: count,
		prefix:    prefix,
		keyRange:  keyRange,
	}
}

func (g *generatedRows) Next() (spilljoin.Row, error) {
	if g.remaining == 0 {
		return spilljoin.Row{}, io.EOF
	}

	choice := g.random.Intn(100)
	var key spilljoin.Key
	switch {
	case choice < 4:
		key = spilljoin.NullKey()
	case choice < 76:
		key = spilljoin.IntegerKey(int64(g.random.Intn(g.keyRange)))
	default:
		name := fmt.Sprintf("key-%04d", g.random.Intn(2048))
		if g.random.Intn(2) == 0 {
			name = strings.ToUpper(name)
		}
		key = spilljoin.StringKey(name)
	}
	row := spilljoin.Row{Key: key, Value: fmt.Sprintf("%s%08d", g.prefix, g.index)}
	g.remaining--
	g.index++
	return row, nil
}

type cancelAfterReader struct {
	reader *generatedRows
	cancel context.CancelFunc
	limit  int
	read   int
}

func (r *cancelAfterReader) Next() (spilljoin.Row, error) {
	row, err := r.reader.Next()
	if err == nil {
		r.read++
		if r.read == r.limit {
			r.cancel()
		}
	}
	return row, err
}

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "spilljoin:", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) == 0 {
		return errors.New("usage: spilljoin <sort|join|verify> [flags]")
	}

	flags := flag.NewFlagSet(args[0], flag.ContinueOnError)
	flags.SetOutput(io.Discard)
	seed := flags.Int64("seed", 1, "seed for generated input")
	rows := flags.Int("rows", 100000, "number of generated rows per input")
	memoryBytes := flags.Int64("memory-bytes", 1<<20, "working memory budget")
	fanIn := flags.Int("fan-in", 8, "maximum merge fan-in")
	mode := flags.String("mode", "inner", "join mode: inner or left")
	if err := flags.Parse(args[1:]); err != nil {
		return err
	}
	if flags.NArg() != 0 {
		return fmt.Errorf("unexpected arguments: %s", strings.Join(flags.Args(), " "))
	}
	if *rows < 0 {
		return errors.New("rows must be non-negative")
	}
	if *memoryBytes <= 0 {
		return errors.New("memory-bytes must be positive")
	}

	config, cleanup, err := newConfig(*memoryBytes, *fanIn)
	if err != nil {
		return err
	}
	defer cleanup()

	switch args[0] {
	case "sort":
		return runSort(*seed, *rows, config)
	case "join":
		joinMode, err := parseJoinMode(*mode)
		if err != nil {
			return err
		}
		return runJoin(*seed, *rows, joinMode, config)
	case "verify":
		return runVerify(*seed, *rows, *memoryBytes, config)
	default:
		return fmt.Errorf("unknown command %q (expected sort, join, or verify)", args[0])
	}
}

func newConfig(memoryBytes int64, fanIn int) (spilljoin.SortConfig, func(), error) {
	root, err := os.MkdirTemp(".", ".spilljoin-work-")
	if err != nil {
		return spilljoin.SortConfig{}, nil, err
	}
	config := spilljoin.SortConfig{
		MemoryBytes: memoryBytes,
		FanIn:       fanIn,
		TempDir:     root,
		Ordering: spilljoin.Ordering{
			Nulls:     spilljoin.NullsLast,
			Collation: spilljoin.FoldCaseCollation,
		},
	}
	return config, func() { _ = os.RemoveAll(root) }, nil
}

func runSort(seed int64, count int, config spilljoin.SortConfig) error {
	input := newGeneratedRows(seed, count, "r-")
	sorted, err := spilljoin.Sort(context.Background(), input, config)
	if err != nil {
		return err
	}
	defer sorted.Close()
	var cardinality int64
	for {
		_, err := sorted.Next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return err
		}
		cardinality++
	}
	printStats("sort", sorted.Stats(), cardinality)
	return nil
}

func runJoin(seed int64, count int, mode spilljoin.JoinMode, config spilljoin.SortConfig) error {
	left := newGeneratedRows(seed, count, "l-")
	right := newGeneratedRows(seed^0x5deece66d, count*3/4, "r-")
	stats, err := spilljoin.Join(context.Background(), left, right, mode, config, func(spilljoin.JoinRow) error {
		return nil
	})
	if err != nil {
		return err
	}
	printStats("join", stats, stats.OutputRows)
	return nil
}

func runVerify(seed int64, count int, memoryBytes int64, config spilljoin.SortConfig) error {
	ordering := config.Ordering
	inputRows, err := collect(newGeneratedRows(seed, count, "r-"))
	if err != nil {
		return err
	}
	oracleSorted := append([]spilljoin.Row(nil), inputRows...)
	sort.SliceStable(oracleSorted, func(i, j int) bool {
		return spilljoin.CompareKeys(oracleSorted[i].Key, oracleSorted[j].Key, ordering) < 0
	})
	sorted, err := spilljoin.Sort(context.Background(), newGeneratedRows(seed, count, "r-"), config)
	if err != nil {
		return err
	}
	var sortedCount int64
	for i, expected := range oracleSorted {
		actual, nextErr := sorted.Next()
		if nextErr != nil {
			_ = sorted.Close()
			return fmt.Errorf("sort oracle row %d: %w", i, nextErr)
		}
		if actual != expected {
			_ = sorted.Close()
			return fmt.Errorf("sort differs from oracle at row %d", i)
		}
		sortedCount++
	}
	if _, err := sorted.Next(); !errors.Is(err, io.EOF) {
		_ = sorted.Close()
		return fmt.Errorf("sort output has unexpected trailing row or error: %v", err)
	}
	if err := sorted.Close(); err != nil {
		return err
	}
	sortStats := sorted.Stats()
	if sortStats.WorkingBytes > memoryBytes {
		return fmt.Errorf("sort accounted %d working bytes above budget %d", sortStats.WorkingBytes, memoryBytes)
	}

	leftRows, err := collect(newGeneratedRows(seed, count, "l-"))
	if err != nil {
		return err
	}
	rightCount := count * 3 / 4
	rightSeed := seed ^ 0x5deece66d
	rightRows, err := collect(newGeneratedRows(rightSeed, rightCount, "r-"))
	if err != nil {
		return err
	}
	innerStats, err := verifyJoinAgainstOracle(
		leftRows,
		rightRows,
		seed,
		rightSeed,
		count,
		rightCount,
		spilljoin.InnerJoin,
		ordering,
		config,
	)
	if err != nil {
		return err
	}
	leftStats, err := verifyJoinAgainstOracle(
		leftRows,
		rightRows,
		seed,
		rightSeed,
		count,
		rightCount,
		spilljoin.LeftJoin,
		ordering,
		config,
	)
	if err != nil {
		return err
	}

	if err := verifyCancellationCleanup(seed, config, memoryBytes); err != nil {
		return err
	}
	fmt.Printf("verify: oracle agreement passed for sort (%d rows), inner join (%d rows), and left join (%d rows)\n",
		sortedCount, innerStats.OutputRows, leftStats.OutputRows)
	fmt.Printf("verify: accounted buffers stayed within %d bytes; injected cancellation cleanup passed\n", memoryBytes)
	printStats("sort", sortStats, sortedCount)
	printStats("inner join", innerStats, innerStats.OutputRows)
	printStats("left join", leftStats, leftStats.OutputRows)
	return nil
}

func verifyJoinAgainstOracle(
	leftRows, rightRows []spilljoin.Row,
	leftSeed, rightSeed int64,
	leftCount, rightCount int,
	mode spilljoin.JoinMode,
	ordering spilljoin.Ordering,
	config spilljoin.SortConfig,
) (spilljoin.Stats, error) {
	want := oracleJoin(leftRows, rightRows, mode, ordering)
	outputIndex := 0
	stats, err := spilljoin.Join(
		context.Background(),
		newGeneratedRows(leftSeed, leftCount, "l-"),
		newGeneratedRows(rightSeed, rightCount, "r-"),
		mode,
		config,
		func(row spilljoin.JoinRow) error {
			if outputIndex >= len(want) {
				return fmt.Errorf("join emitted unexpected output row %d", outputIndex)
			}
			if row != want[outputIndex] {
				return fmt.Errorf("join differs from oracle at output row %d", outputIndex)
			}
			outputIndex++
			return nil
		},
	)
	if err != nil {
		return stats, err
	}
	if outputIndex != len(want) {
		return stats, fmt.Errorf("join output has %d rows, oracle has %d", outputIndex, len(want))
	}
	if stats.OutputRows != int64(len(want)) {
		return stats, fmt.Errorf("join reported cardinality %d, want %d", stats.OutputRows, len(want))
	}
	if stats.WorkingBytes > config.MemoryBytes {
		return stats, fmt.Errorf("join accounted %d working bytes above budget %d", stats.WorkingBytes, config.MemoryBytes)
	}
	return stats, nil
}

func collect(reader spilljoin.RowReader) ([]spilljoin.Row, error) {
	var rows []spilljoin.Row
	for {
		row, err := reader.Next()
		if errors.Is(err, io.EOF) {
			return rows, nil
		}
		if err != nil {
			return nil, err
		}
		rows = append(rows, row)
	}
}

func oracleJoin(left, right []spilljoin.Row, mode spilljoin.JoinMode, ordering spilljoin.Ordering) []spilljoin.JoinRow {
	leftSorted := append([]spilljoin.Row(nil), left...)
	rightSorted := append([]spilljoin.Row(nil), right...)
	less := func(rows []spilljoin.Row) func(int, int) bool {
		return func(i, j int) bool { return spilljoin.CompareKeys(rows[i].Key, rows[j].Key, ordering) < 0 }
	}
	sort.SliceStable(leftSorted, less(leftSorted))
	sort.SliceStable(rightSorted, less(rightSorted))
	var result []spilljoin.JoinRow
	leftIndex, rightIndex := 0, 0
	for leftIndex < len(leftSorted) && rightIndex < len(rightSorted) {
		leftKey, rightKey := leftSorted[leftIndex].Key, rightSorted[rightIndex].Key
		if leftKey.Kind == spilljoin.NullKind {
			if mode == spilljoin.LeftJoin {
				result = append(result, spilljoin.JoinRow{Left: leftSorted[leftIndex]})
			}
			leftIndex++
			continue
		}
		if rightKey.Kind == spilljoin.NullKind {
			rightIndex++
			continue
		}
		comparison := spilljoin.CompareKeys(leftKey, rightKey, ordering)
		if comparison < 0 {
			if mode == spilljoin.LeftJoin {
				result = append(result, spilljoin.JoinRow{Left: leftSorted[leftIndex]})
			}
			leftIndex++
			continue
		}
		if comparison > 0 {
			rightIndex++
			continue
		}
		leftEnd := leftIndex + 1
		for leftEnd < len(leftSorted) && spilljoin.CompareKeys(leftSorted[leftIndex].Key, leftSorted[leftEnd].Key, ordering) == 0 {
			leftEnd++
		}
		rightEnd := rightIndex + 1
		for rightEnd < len(rightSorted) && spilljoin.CompareKeys(rightSorted[rightIndex].Key, rightSorted[rightEnd].Key, ordering) == 0 {
			rightEnd++
		}
		for rightGroup := rightIndex; rightGroup < rightEnd; rightGroup++ {
			for leftGroup := leftIndex; leftGroup < leftEnd; leftGroup++ {
				result = append(result, spilljoin.JoinRow{
					Left:    leftSorted[leftGroup],
					Right:   rightSorted[rightGroup],
					Matched: true,
				})
			}
		}
		leftIndex, rightIndex = leftEnd, rightEnd
	}
	if mode == spilljoin.LeftJoin {
		for ; leftIndex < len(leftSorted); leftIndex++ {
			result = append(result, spilljoin.JoinRow{Left: leftSorted[leftIndex]})
		}
	}
	return result
}

func verifyCancellationCleanup(seed int64, config spilljoin.SortConfig, memoryBytes int64) error {
	root, err := os.MkdirTemp(".", ".spilljoin-cancel-check-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(root)
	budget := memoryBytes
	if budget > 1024 {
		budget = 1024
	}
	if budget < 128 {
		budget = 128
	}
	cancelConfig := config
	cancelConfig.TempDir = root
	cancelConfig.MemoryBytes = budget
	ctx, cancel := context.WithCancel(context.Background())
	reader := &cancelAfterReader{reader: newGeneratedRows(seed, 10000, "c-"), cancel: cancel, limit: 128}
	sorted, sortErr := spilljoin.Sort(ctx, reader, cancelConfig)
	if sorted != nil {
		_ = sorted.Close()
	}
	cancel()
	if sortErr == nil {
		return errors.New("injected cancellation unexpectedly completed sorting")
	}
	entries, err := os.ReadDir(root)
	if err != nil {
		return err
	}
	if len(entries) != 0 {
		return fmt.Errorf("cancellation left %d spill files or directories", len(entries))
	}
	return nil
}

func parseJoinMode(value string) (spilljoin.JoinMode, error) {
	switch value {
	case "inner":
		return spilljoin.InnerJoin, nil
	case "left":
		return spilljoin.LeftJoin, nil
	default:
		return 0, fmt.Errorf("invalid join mode %q (expected inner or left)", value)
	}
}

func printStats(operation string, stats spilljoin.Stats, cardinality int64) {
	fmt.Printf("%s: accounted working bytes=%d spill bytes=%d merge passes=%d output cardinality=%d\n",
		operation, stats.WorkingBytes, stats.SpillBytes, stats.MergePasses, cardinality)
}
