package spilljoin

import (
	"context"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
)

// JoinMode selects the rows produced by Join.
type JoinMode uint8

const (
	InnerJoin JoinMode = iota
	LeftJoin
)

// JoinRow contains a matching pair, or a left row with Matched=false for a
// left-join row that has no right-side match.
type JoinRow struct {
	Left    Row
	Right   Row
	Matched bool
}

// Join sorts both inputs and streams their merge join to emit. Duplicate left
// groups are stored on disk and rewound for each matching right row, so group
// cardinality does not determine the in-memory working set.
func Join(ctx context.Context, left, right RowReader, mode JoinMode, config SortConfig, emit func(JoinRow) error) (stats Stats, err error) {
	if ctx == nil {
		return stats, errors.New("join context is nil")
	}
	if left == nil || right == nil {
		return stats, errors.New("join input reader is nil")
	}
	if emit == nil {
		return stats, errors.New("join output callback is nil")
	}
	if mode != InnerJoin && mode != LeftJoin {
		return stats, fmt.Errorf("invalid join mode %d", mode)
	}
	if config.TempDir == "" {
		config.TempDir = "."
	}

	leftRows, err := Sort(ctx, left, config)
	if err != nil {
		return stats, err
	}
	defer func() {
		if closeErr := leftRows.Close(); err == nil && closeErr != nil {
			err = closeErr
		}
	}()
	leftStats := leftRows.Stats()

	rightRows, err := Sort(ctx, right, config)
	if err != nil {
		return stats, err
	}
	defer func() {
		if closeErr := rightRows.Close(); err == nil && closeErr != nil {
			err = closeErr
		}
	}()
	rightStats := rightRows.Stats()
	stats.WorkingBytes = maxInt64(leftStats.WorkingBytes, rightStats.WorkingBytes)
	stats.SpillBytes = leftStats.SpillBytes + rightStats.SpillBytes
	stats.MergePasses = leftStats.MergePasses + rightStats.MergePasses

	base := config.TempDir
	if err := os.MkdirAll(base, 0o700); err != nil {
		return stats, fmt.Errorf("create join spill directory: %w", err)
	}
	groupDir, err := os.MkdirTemp(base, "spilljoin-groups-")
	if err != nil {
		return stats, fmt.Errorf("create duplicate-group spill directory: %w", err)
	}
	defer func() {
		if removeErr := os.RemoveAll(groupDir); err == nil && removeErr != nil {
			err = fmt.Errorf("remove duplicate-group spill directory: %w", removeErr)
		}
	}()

	var leftCurrent, rightCurrent Row
	var hasLeft, hasRight bool
	advance := func(reader *SortedRows, current *Row, exists *bool, other *Row) error {
		working, advanceErr := advanceSorted(ctx, reader, current, exists, other, 0, config.MemoryBytes)
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, working)
		return advanceErr
	}
	if err = advance(leftRows, &leftCurrent, &hasLeft, nil); err != nil {
		return stats, err
	}
	var otherHead *Row
	if hasLeft {
		otherHead = &leftCurrent
	}
	if err = advance(rightRows, &rightCurrent, &hasRight, otherHead); err != nil {
		return stats, err
	}
	if hasLeft && hasRight {
		working := rowWorkingBytes(leftCurrent) + rowWorkingBytes(rightCurrent)
		if working > config.MemoryBytes {
			return stats, fmt.Errorf("join merge heads require %d accounted bytes, budget is %d", working, config.MemoryBytes)
		}
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, working)
	}

	for hasLeft && hasRight {
		if err := ctx.Err(); err != nil {
			return stats, err
		}
		comparison := CompareKeys(leftCurrent.Key, rightCurrent.Key, config.Ordering)
		if comparison < 0 {
			if mode == LeftJoin {
				if err := emitJoinRow(ctx, emit, JoinRow{Left: leftCurrent}, &stats.OutputRows); err != nil {
					return stats, err
				}
			}
			if err := advance(leftRows, &leftCurrent, &hasLeft, &rightCurrent); err != nil {
				return stats, err
			}
			continue
		}
		if comparison > 0 {
			if err := advance(rightRows, &rightCurrent, &hasRight, &leftCurrent); err != nil {
				return stats, err
			}
			continue
		}

		// NULLs participate in ordering but never match under SQL equality.
		if leftCurrent.Key.Kind == NullKind || rightCurrent.Key.Kind == NullKind {
			if mode == LeftJoin {
				if err := emitJoinRow(ctx, emit, JoinRow{Left: leftCurrent}, &stats.OutputRows); err != nil {
					return stats, err
				}
			}
			if err := advance(leftRows, &leftCurrent, &hasLeft, &rightCurrent); err != nil {
				return stats, err
			}
			continue
		}

		groupEmitted, groupSpillBytes, groupWorkingBytes, groupErr := joinEqualGroup(
			ctx,
			leftRows,
			rightRows,
			&leftCurrent,
			&hasLeft,
			&rightCurrent,
			&hasRight,
			groupDir,
			config,
			emit,
		)
		stats.OutputRows += groupEmitted
		stats.SpillBytes += groupSpillBytes
		stats.WorkingBytes = maxInt64(stats.WorkingBytes, groupWorkingBytes)
		if groupErr != nil {
			return stats, groupErr
		}
	}

	if mode == LeftJoin {
		for hasLeft {
			if err := emitJoinRow(ctx, emit, JoinRow{Left: leftCurrent}, &stats.OutputRows); err != nil {
				return stats, err
			}
			if err := advance(leftRows, &leftCurrent, &hasLeft, nil); err != nil {
				return stats, err
			}
		}
	}
	return stats, nil
}

func joinEqualGroup(
	ctx context.Context,
	leftRows, rightRows *SortedRows,
	leftCurrent *Row,
	hasLeft *bool,
	rightCurrent *Row,
	hasRight *bool,
	groupDir string,
	config SortConfig,
	emit func(JoinRow) error,
) (emitted, spillBytes, peakWorking int64, err error) {
	groupKey := leftCurrent.Key
	reservedGroupKey := rowWorkingBytes(groupKeyRow(groupKey))
	groupFile, err := os.CreateTemp(groupDir, "duplicate-group-*.spill")
	if err != nil {
		return 0, 0, 0, fmt.Errorf("create duplicate group spill: %w", err)
	}
	groupPath := groupFile.Name()
	defer func() {
		if closeErr := groupFile.Close(); err == nil && closeErr != nil {
			err = fmt.Errorf("close duplicate group spill: %w", closeErr)
		}
		if removeErr := os.Remove(groupPath); err == nil && removeErr != nil {
			err = fmt.Errorf("remove duplicate group spill: %w", removeErr)
		}
	}()

	var groupRows uint64
	for *hasLeft && CompareKeys(leftCurrent.Key, groupKey, config.Ordering) == 0 {
		if err := ctx.Err(); err != nil {
			return emitted, spillBytes, peakWorking, err
		}
		recordBytes, estimateErr := encodedRowBytes(*leftCurrent)
		if estimateErr != nil {
			return emitted, spillBytes, peakWorking, fmt.Errorf("estimate duplicate group row: %w", estimateErr)
		}
		working := rowWorkingBytes(*leftCurrent) + rowWorkingBytes(*rightCurrent) + reservedGroupKey + recordBytes + spillLengthPrefix
		peakWorking = maxInt64(peakWorking, working)
		if working > config.MemoryBytes {
			return emitted, spillBytes, peakWorking, fmt.Errorf("duplicate group write requires %d accounted bytes, budget is %d", working, config.MemoryBytes)
		}
		body, encodeErr := encodeRow(*leftCurrent, 0)
		if encodeErr != nil {
			return emitted, spillBytes, peakWorking, fmt.Errorf("encode duplicate group row: %w", encodeErr)
		}
		if int64(len(body)) != recordBytes {
			return emitted, spillBytes, peakWorking, fmt.Errorf("duplicate group row estimate %d differs from encoding length %d", recordBytes, len(body))
		}
		written, writeErr := writeLengthPrefixed(groupFile, body)
		spillBytes += written
		if writeErr != nil {
			return emitted, spillBytes, peakWorking, fmt.Errorf("write duplicate group spill: %w", writeErr)
		}
		body = nil
		groupRows++
		advanceWorking, advanceErr := advanceSorted(ctx, leftRows, leftCurrent, hasLeft, rightCurrent, reservedGroupKey, config.MemoryBytes)
		peakWorking = maxInt64(peakWorking, advanceWorking)
		if advanceErr != nil {
			return emitted, spillBytes, peakWorking, advanceErr
		}
	}

	for *hasRight && CompareKeys(rightCurrent.Key, groupKey, config.Ordering) == 0 {
		if err := ctx.Err(); err != nil {
			return emitted, spillBytes, peakWorking, err
		}
		if _, err := groupFile.Seek(0, io.SeekStart); err != nil {
			return emitted, spillBytes, peakWorking, fmt.Errorf("rewind duplicate group spill: %w", err)
		}
		for rowIndex := uint64(0); rowIndex < groupRows; rowIndex++ {
			if err := ctx.Err(); err != nil {
				return emitted, spillBytes, peakWorking, err
			}
			leftHeadBytes := int64(0)
			if *hasLeft {
				leftHeadBytes = rowWorkingBytes(*leftCurrent)
			}
			groupKeyBytes := rowWorkingBytes(groupKeyRow(groupKey))
			available := config.MemoryBytes - rowWorkingBytes(*rightCurrent) - leftHeadBytes - groupKeyBytes - 48
			if available < 0 {
				return emitted, spillBytes, peakWorking, fmt.Errorf("duplicate group read exceeds memory budget %d", config.MemoryBytes)
			}
			leftRow, bodyBytes, readErr := readSpillRow(groupFile, available/2)
			if readErr != nil {
				return emitted, spillBytes, peakWorking, fmt.Errorf("read duplicate group spill: %w", readErr)
			}
			working := rowWorkingBytes(*rightCurrent) + leftHeadBytes + groupKeyBytes + 48 + 2*bodyBytes
			peakWorking = maxInt64(peakWorking, working)
			if working > config.MemoryBytes {
				return emitted, spillBytes, peakWorking, fmt.Errorf("duplicate group read requires %d accounted bytes, budget is %d", working, config.MemoryBytes)
			}
			if err := emitJoinRow(ctx, emit, JoinRow{Left: leftRow, Right: *rightCurrent, Matched: true}, &emitted); err != nil {
				return emitted, spillBytes, peakWorking, err
			}
			leftRow = Row{}
		}
		var otherLeft *Row
		if *hasLeft {
			otherLeft = leftCurrent
		}
		advanceWorking, advanceErr := advanceSorted(ctx, rightRows, rightCurrent, hasRight, otherLeft, reservedGroupKey, config.MemoryBytes)
		peakWorking = maxInt64(peakWorking, advanceWorking)
		if advanceErr != nil {
			return emitted, spillBytes, peakWorking, advanceErr
		}
	}
	return emitted, spillBytes, peakWorking, nil
}

// groupKeyRow lets the accounting include a potentially long string key that
// remains live while the left group is being rewound.
func groupKeyRow(key Key) Row {
	return Row{Key: key}
}

func encodedRowBytes(row Row) (int64, error) {
	if err := ValidateRow(row); err != nil {
		return 0, err
	}
	size := int64(1 + 8 + 4 + len(row.Value))
	switch row.Key.Kind {
	case NullKind:
	case IntegerKind:
		size += 8
	case StringKind:
		size += 4 + int64(len(row.Key.String))
	default:
		return 0, fmt.Errorf("invalid key kind %d", row.Key.Kind)
	}
	if size > maxRecordBytes || size > math.MaxUint32 {
		return 0, ErrRecordTooLarge
	}
	return size, nil
}

func advanceSorted(ctx context.Context, reader *SortedRows, current *Row, exists *bool, other *Row, reservedBytes, budget int64) (int64, error) {
	if err := ctx.Err(); err != nil {
		*current = Row{}
		*exists = false
		return 0, err
	}
	*current = Row{}
	if reader == nil || reader.closed || reader.file == nil {
		*exists = false
		return 0, os.ErrClosed
	}
	otherBytes := int64(0)
	if other != nil {
		otherBytes = rowWorkingBytes(*other)
	}
	available := budget - otherBytes - reservedBytes
	if available < spillLengthPrefix {
		*exists = false
		return otherBytes + reservedBytes, fmt.Errorf("join merge buffers require at least %d accounted bytes, budget is %d", otherBytes+reservedBytes+spillLengthPrefix, budget)
	}
	bodyBudget := available - spillLengthPrefix
	row, _, bodyBytes, eof, err := readSpillRecord(reader.file, bodyBudget)
	if err != nil {
		*exists = false
		transient := otherBytes + reservedBytes + spillLengthPrefix
		return transient, err
	}
	if eof {
		*exists = false
		return otherBytes + reservedBytes + spillLengthPrefix, nil
	}
	*current = row
	*exists = true
	transient := otherBytes + reservedBytes + spillLengthPrefix + int64(bodyBytes)*2 + rowWorkingOverhead
	retained := otherBytes + reservedBytes + rowWorkingBytes(row)
	return maxInt64(transient, retained), nil
}

func emitJoinRow(ctx context.Context, emit func(JoinRow) error, row JoinRow, outputCount *int64) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := emit(row); err != nil {
		return err
	}
	*outputCount++
	return nil
}

func writeLengthPrefixed(writer io.Writer, body []byte) (int64, error) {
	if uint64(len(body)) > math.MaxUint32 {
		return 0, fmt.Errorf("spill record is too large: %d bytes", len(body))
	}
	var prefix [4]byte
	binary.BigEndian.PutUint32(prefix[:], uint32(len(body)))
	prefixWritten, err := writeAll(writer, prefix[:])
	written := int64(prefixWritten)
	if err != nil {
		return written, err
	}
	bodyWritten, err := writeAll(writer, body)
	written += int64(bodyWritten)
	if err != nil {
		return written, err
	}
	return written, nil
}

func readSpillRow(reader io.Reader, maxBodyBytes int64) (Row, int64, error) {
	var prefix [4]byte
	if _, err := io.ReadFull(reader, prefix[:]); err != nil {
		return Row{}, 0, err
	}
	recordSize := binary.BigEndian.Uint32(prefix[:])
	if int64(recordSize) > maxBodyBytes {
		return Row{}, 0, fmt.Errorf("spill record length %d exceeds remaining working budget %d", recordSize, maxBodyBytes)
	}
	if uint64(recordSize) > uint64(maxInt()) {
		return Row{}, 0, fmt.Errorf("spill record length %d exceeds platform limit", recordSize)
	}
	body := make([]byte, int(recordSize))
	if _, err := io.ReadFull(reader, body); err != nil {
		return Row{}, 0, err
	}
	row, _, err := decodeRow(body)
	return row, int64(len(body)), err
}

func rowWorkingBytes(row Row) int64 {
	keyBytes := int64(0)
	if row.Key.Kind == StringKind {
		keyBytes = int64(len(row.Key.String))
	}
	return 48 + keyBytes + int64(len(row.Value))
}

func maxInt() int {
	return int(^uint(0) >> 1)
}
