package spilljoin

import (
	"container/heap"
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"path/filepath"
	"sort"
)

// RowReader supplies rows to the external sorter. Next returns io.EOF after
// the last row.
type RowReader interface {
	Next() (Row, error)
}

// SortConfig bounds the sort's working set and merge fan-in.
type SortConfig struct {
	MemoryBytes int64
	FanIn       int
	TempDir     string
	Ordering    Ordering
}

// Stats reports accounted peak working bytes and logical spill-file writes.
type Stats struct {
	WorkingBytes int64
	SpillBytes   int64
	MergePasses  int
	OutputRows   int64
}

// SortedRows streams the final sorted run. Close removes its private spill
// directory and all files created by the sort.
type SortedRows struct {
	file   *os.File
	dir    string
	budget int64
	stats  Stats
	closed bool
}

type sortItem struct {
	row      Row
	sequence uint64
}

const (
	rowWorkingOverhead  int64 = 64
	mergeReaderOverhead int64 = 32
	spillLengthPrefix         = 4
	maximumSortFanIn          = 1 << 16
)

var (
	ErrInvalidSortConfig = errors.New("invalid external sort configuration")
	ErrMemoryBudget      = errors.New("external sort record or buffers exceed memory budget")
)

// Sort generates sorted runs within MemoryBytes, then merges no more than
// FanIn runs at a time. Temporary files live in a private child directory of
// TempDir and are removed by Close or on every error return.
func Sort(ctx context.Context, input RowReader, config SortConfig) (_ *SortedRows, returnErr error) {
	if input == nil {
		return nil, fmt.Errorf("%w: nil input reader", ErrInvalidSortConfig)
	}
	if config.MemoryBytes <= 0 || config.FanIn < 2 || config.FanIn > maximumSortFanIn {
		return nil, fmt.Errorf("%w: memory must be positive and fan-in must be between 2 and %d", ErrInvalidSortConfig, maximumSortFanIn)
	}
	if config.Ordering.Nulls != NullsFirst && config.Ordering.Nulls != NullsLast {
		return nil, fmt.Errorf("%w: null ordering", ErrInvalidSortConfig)
	}
	if config.Ordering.Collation != BinaryCollation && config.Ordering.Collation != FoldCaseCollation {
		return nil, fmt.Errorf("%w: string collation", ErrInvalidSortConfig)
	}
	if ctx == nil {
		return nil, fmt.Errorf("%w: nil context", ErrInvalidSortConfig)
	}

	tempRoot := config.TempDir
	if tempRoot == "" {
		tempRoot = "."
	}
	dir, err := os.MkdirTemp(tempRoot, "spill-sort-")
	if err != nil {
		return nil, fmt.Errorf("create spill directory: %w", err)
	}
	keepDirectory := false
	defer func() {
		if !keepDirectory {
			if cleanupErr := os.RemoveAll(dir); cleanupErr != nil {
				returnErr = errors.Join(returnErr, fmt.Errorf("remove spill directory: %w", cleanupErr))
			}
		}
	}()

	stats := Stats{}
	var runs []string
	var buffer []sortItem
	var bufferBytes int64
	var maximumRecordBytes int64
	var sequence uint64
	runNumber := 0

	flushRun := func() error {
		if len(buffer) == 0 {
			return nil
		}
		sort.Slice(buffer, func(i, j int) bool {
			comparison := CompareKeys(buffer[i].row.Key, buffer[j].row.Key, config.Ordering)
			if comparison != 0 {
				return comparison < 0
			}
			return buffer[i].sequence < buffer[j].sequence
		})
		path := filepath.Join(dir, fmt.Sprintf("run-%08d.bin", runNumber))
		runNumber++
		if err := writeRun(ctx, path, buffer, bufferBytes, config.MemoryBytes, &stats); err != nil {
			return err
		}
		runs = append(runs, path)
		buffer = nil
		bufferBytes = 0
		maximumRecordBytes = 0
		return nil
	}

	for {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		row, readErr := input.Next()
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		if readErr != nil {
			if errors.Is(readErr, io.EOF) {
				break
			}
			return nil, fmt.Errorf("read sort input: %w", readErr)
		}
		if sequence == math.MaxUint64 {
			return nil, fmt.Errorf("sort input ordinal overflow")
		}
		recordBytes, sizeErr := encodedRowSize(row)
		if sizeErr != nil {
			return nil, fmt.Errorf("size sort input row %d: %w", sequence, sizeErr)
		}
		rowCharge := recordBytes + rowWorkingOverhead
		if rowCharge > config.MemoryBytes {
			return nil, fmt.Errorf("row %d: %w", sequence, ErrMemoryBudget)
		}

		newBufferBytes := bufferBytes + rowCharge
		newMaximumRecordBytes := maximumRecordBytes
		if recordBytes > newMaximumRecordBytes {
			newMaximumRecordBytes = recordBytes
		}
		// Retained rows plus the largest row serialization scratch area must
		// fit together. The input row is owned by the reader until accepted.
		if len(buffer) != 0 && newBufferBytes+newMaximumRecordBytes > config.MemoryBytes {
			if err := flushRun(); err != nil {
				return nil, err
			}
			newBufferBytes = rowCharge
			newMaximumRecordBytes = recordBytes
		}
		if newBufferBytes+newMaximumRecordBytes > config.MemoryBytes {
			return nil, fmt.Errorf("row %d: %w", sequence, ErrMemoryBudget)
		}
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, newBufferBytes+newMaximumRecordBytes)
		buffer = append(buffer, sortItem{row: row, sequence: sequence})
		bufferBytes = newBufferBytes
		maximumRecordBytes = newMaximumRecordBytes
		stats.OutputRows++
		sequence++
	}
	if err := flushRun(); err != nil {
		return nil, err
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}

	if len(runs) == 0 {
		path := filepath.Join(dir, "run-empty.bin")
		file, createErr := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
		if createErr != nil {
			return nil, fmt.Errorf("create empty output run: %w", createErr)
		}
		if closeErr := file.Close(); closeErr != nil {
			return nil, fmt.Errorf("close empty output run: %w", closeErr)
		}
		runs = append(runs, path)
	}

	for len(runs) > 1 {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		stats.MergePasses++
		nextRuns := make([]string, 0, (len(runs)+config.FanIn-1)/config.FanIn)
		for start := 0; start < len(runs); start += config.FanIn {
			if err := ctx.Err(); err != nil {
				return nil, err
			}
			end := minInt(start+config.FanIn, len(runs))
			group := runs[start:end]
			if len(group) == 1 {
				nextRuns = append(nextRuns, group[0])
				continue
			}
			outPath := filepath.Join(dir, fmt.Sprintf("run-%08d.bin", runNumber))
			runNumber++
			if err := mergeRuns(ctx, group, outPath, config, &stats); err != nil {
				return nil, err
			}
			for _, inputPath := range group {
				if err := os.Remove(inputPath); err != nil {
					return nil, fmt.Errorf("remove consumed run: %w", err)
				}
			}
			nextRuns = append(nextRuns, outPath)
		}
		runs = nextRuns
	}

	file, err := os.Open(runs[0])
	if err != nil {
		return nil, fmt.Errorf("open sorted output run: %w", err)
	}
	keepDirectory = true
	return &SortedRows{file: file, dir: dir, budget: config.MemoryBytes, stats: stats}, nil
}

// Next reads one sorted row without retaining the remaining output.
func (rows *SortedRows) Next() (Row, error) {
	if rows == nil || rows.closed || rows.file == nil {
		return Row{}, os.ErrClosed
	}
	row, _, bodyBytes, eof, err := readSpillRecord(rows.file, rows.budget)
	if err != nil {
		return Row{}, err
	}
	if eof {
		return Row{}, io.EOF
	}
	rows.stats.WorkingBytes = maxInt64(rows.stats.WorkingBytes, int64(bodyBytes)*2+rowWorkingOverhead)
	return row, nil
}

// Close closes the output stream and deterministically removes its spill files.
func (rows *SortedRows) Close() error {
	if rows == nil {
		return nil
	}
	rows.closed = true
	var closeErr error
	if rows.file != nil {
		closeErr = rows.file.Close()
		rows.file = nil
	}
	var removeErr error
	if rows.dir != "" {
		removeErr = os.RemoveAll(rows.dir)
		if removeErr == nil {
			rows.dir = ""
		}
	}
	return errors.Join(closeErr, removeErr)
}

// Stats returns the sort's final accounted counters.
func (rows *SortedRows) Stats() Stats {
	if rows == nil {
		return Stats{}
	}
	return rows.stats
}

func writeRun(ctx context.Context, path string, items []sortItem, bufferBytes, budget int64, stats *Stats) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	file, err := os.OpenFile(path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return fmt.Errorf("create sorted run: %w", err)
	}
	writeErr := error(nil)
	for _, item := range items {
		if err := ctx.Err(); err != nil {
			writeErr = err
			break
		}
		recordBytes, sizeErr := encodedRowSize(item.row)
		if sizeErr != nil {
			writeErr = fmt.Errorf("size sorted row: %w", sizeErr)
			break
		}
		if bufferBytes+recordBytes > budget {
			writeErr = ErrMemoryBudget
			break
		}
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, bufferBytes+recordBytes)
		body, encodeErr := encodeRow(item.row, item.sequence)
		if encodeErr != nil {
			writeErr = fmt.Errorf("encode sorted row: %w", encodeErr)
			break
		}
		if int64(len(body)) != recordBytes {
			writeErr = fmt.Errorf("encoded row size changed during serialization")
			break
		}
		if err := writeSpillRecord(file, body, stats); err != nil {
			writeErr = fmt.Errorf("write sorted run: %w", err)
			break
		}
		body = nil
	}
	closeErr := file.Close()
	if writeErr != nil {
		return errors.Join(writeErr, closeErr)
	}
	if closeErr != nil {
		return fmt.Errorf("close sorted run: %w", closeErr)
	}
	return nil
}

type mergeHead struct {
	row      Row
	sequence uint64
	cursor   int
	charge   int64
}

type mergeHeap struct {
	items    []*mergeHead
	ordering Ordering
}

func (heads mergeHeap) Len() int { return len(heads.items) }

func (heads mergeHeap) Less(i, j int) bool {
	comparison := CompareKeys(heads.items[i].row.Key, heads.items[j].row.Key, heads.ordering)
	if comparison != 0 {
		return comparison < 0
	}
	if heads.items[i].sequence != heads.items[j].sequence {
		return heads.items[i].sequence < heads.items[j].sequence
	}
	return heads.items[i].cursor < heads.items[j].cursor
}

func (heads mergeHeap) Swap(i, j int) {
	heads.items[i], heads.items[j] = heads.items[j], heads.items[i]
}

func (heads *mergeHeap) Push(value any) { heads.items = append(heads.items, value.(*mergeHead)) }

func (heads *mergeHeap) Pop() any {
	last := len(heads.items) - 1
	item := heads.items[last]
	heads.items[last] = nil
	heads.items = heads.items[:last]
	return item
}

func mergeRuns(ctx context.Context, paths []string, outputPath string, config SortConfig, stats *Stats) error {
	files := make([]*os.File, 0, len(paths))
	for _, path := range paths {
		file, err := os.Open(path)
		if err != nil {
			for _, opened := range files {
				_ = opened.Close()
			}
			return fmt.Errorf("open merge input run: %w", err)
		}
		files = append(files, file)
	}
	defer func() {
		for _, file := range files {
			_ = file.Close()
		}
	}()

	baseBytes := int64(len(files)) * mergeReaderOverhead
	if baseBytes > config.MemoryBytes {
		return ErrMemoryBudget
	}
	heads := &mergeHeap{ordering: config.Ordering}
	var liveBytes int64
	for cursor, file := range files {
		row, sequence, bodyBytes, eof, err := readSpillRecord(file, config.MemoryBytes-baseBytes-liveBytes)
		if err != nil {
			return fmt.Errorf("read merge input: %w", err)
		}
		if eof {
			continue
		}
		charge := int64(bodyBytes) + rowWorkingOverhead
		liveBytes += charge
		readPeak := baseBytes + liveBytes - charge + 2*int64(bodyBytes) + rowWorkingOverhead
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, readPeak)
		heap.Push(heads, &mergeHead{row: row, sequence: sequence, cursor: cursor, charge: charge})
	}
	if baseBytes+liveBytes > config.MemoryBytes {
		return ErrMemoryBudget
	}

	output, err := os.OpenFile(outputPath, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return fmt.Errorf("create merged run: %w", err)
	}
	var mergeErr error
	for heads.Len() > 0 {
		if err := ctx.Err(); err != nil {
			mergeErr = err
			break
		}
		item := heap.Pop(heads).(*mergeHead)
		recordBytes, sizeErr := encodedRowSize(item.row)
		if sizeErr != nil {
			mergeErr = fmt.Errorf("size merged row: %w", sizeErr)
			break
		}
		if baseBytes+liveBytes+recordBytes > config.MemoryBytes {
			mergeErr = ErrMemoryBudget
			break
		}
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, baseBytes+liveBytes+recordBytes)
		body, encodeErr := encodeRow(item.row, item.sequence)
		if encodeErr != nil {
			mergeErr = fmt.Errorf("encode merged row: %w", encodeErr)
			break
		}
		if int64(len(body)) != recordBytes {
			mergeErr = fmt.Errorf("encoded row size changed during serialization")
			break
		}
		if err := writeSpillRecord(output, body, stats); err != nil {
			mergeErr = fmt.Errorf("write merged run: %w", err)
			break
		}
		body = nil

		cursor := item.cursor
		item.row = Row{}
		liveBytes -= item.charge
		item.charge = 0
		row, sequence, bodyBytes, eof, readErr := readSpillRecord(files[cursor], config.MemoryBytes-baseBytes-liveBytes)
		if readErr != nil {
			mergeErr = fmt.Errorf("read merge input: %w", readErr)
			break
		}
		if eof {
			continue
		}
		charge := int64(bodyBytes) + rowWorkingOverhead
		liveBytes += charge
		readPeak := baseBytes + liveBytes - charge + 2*int64(bodyBytes) + rowWorkingOverhead
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, readPeak)
		item.row = row
		item.sequence = sequence
		item.charge = charge
		heap.Push(heads, item)
	}

	closeErr := output.Close()
	if mergeErr != nil || closeErr != nil {
		return errors.Join(mergeErr, closeErr)
	}
	return nil
}

func readSpillRecord(file *os.File, availableBytes int64) (Row, uint64, int, bool, error) {
	var prefix [spillLengthPrefix]byte
	n, err := io.ReadFull(file, prefix[:])
	if err != nil {
		if errors.Is(err, io.EOF) && n == 0 {
			return Row{}, 0, 0, true, nil
		}
		if errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
			return Row{}, 0, 0, false, fmt.Errorf("%w: truncated length prefix", ErrMalformedRecord)
		}
		return Row{}, 0, 0, false, err
	}
	length := binary.BigEndian.Uint32(prefix[:])
	if uint64(length) > uint64(maxRecordBytes) {
		return Row{}, 0, 0, false, ErrRecordTooLarge
	}
	bodySize := int64(length)
	transientBytes := bodySize*2 + rowWorkingOverhead
	if transientBytes > availableBytes {
		return Row{}, 0, 0, false, ErrMemoryBudget
	}
	body := make([]byte, int(length))
	if _, err := io.ReadFull(file, body); err != nil {
		if errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
			return Row{}, 0, 0, false, fmt.Errorf("%w: truncated record body", ErrMalformedRecord)
		}
		return Row{}, 0, 0, false, err
	}
	row, sequence, err := decodeRow(body)
	if err != nil {
		return Row{}, 0, 0, false, err
	}
	return row, sequence, len(body), false, nil
}

func writeSpillRecord(file *os.File, body []byte, stats *Stats) error {
	if uint64(len(body)) > math.MaxUint32 {
		return ErrRecordTooLarge
	}
	var prefix [spillLengthPrefix]byte
	binary.BigEndian.PutUint32(prefix[:], uint32(len(body)))
	written, err := writeAll(file, prefix[:])
	stats.SpillBytes += int64(written)
	if err != nil {
		return err
	}
	written, err = writeAll(file, body)
	stats.SpillBytes += int64(written)
	return err
}

func writeAll(writer io.Writer, value []byte) (int, error) {
	total := 0
	for total < len(value) {
		written, err := writer.Write(value[total:])
		total += written
		if err != nil {
			return total, err
		}
		if written == 0 {
			return total, io.ErrShortWrite
		}
	}
	return total, nil
}

func encodedRowSize(row Row) (int64, error) {
	if err := ValidateRow(row); err != nil {
		return 0, err
	}
	size := uint64(1 + 8 + 4 + len(row.Value))
	switch row.Key.Kind {
	case NullKind:
	case IntegerKind:
		size += 8
	case StringKind:
		size += uint64(4 + len(row.Key.String))
	default:
		return 0, fmt.Errorf("%w: %d", ErrInvalidKeyKind, row.Key.Kind)
	}
	if size > uint64(maxRecordBytes) || size > math.MaxUint32 {
		return 0, ErrRecordTooLarge
	}
	return int64(size), nil
}

func maxInt64(left, right int64) int64 {
	if left > right {
		return left
	}
	return right
}

func minInt(left, right int) int {
	if left < right {
		return left
	}
	return right
}
