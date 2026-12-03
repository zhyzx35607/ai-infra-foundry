package spilljoin

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"testing"
)

type sortSliceReader struct {
	rows  []Row
	index int
}

func (reader *sortSliceReader) Next() (Row, error) {
	if reader.index == len(reader.rows) {
		return Row{}, io.EOF
	}
	row := reader.rows[reader.index]
	reader.index++
	return row, nil
}

func projectSortTempDir(t *testing.T) string {
	t.Helper()
	projectRoot, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	directory, err := os.MkdirTemp(projectRoot, ".sort-test-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := os.RemoveAll(directory); err != nil {
			t.Errorf("remove test temporary directory: %v", err)
		}
	})
	return directory
}

func TestExternalSortStableAcrossBoundedMergePasses(t *testing.T) {
	const inputCount = 500
	input := make([]Row, inputCount)
	for index := range input {
		input[index] = Row{
			Key:   IntegerKey(int64((inputCount - index) % 11)),
			Value: fmt.Sprintf("ordinal-%03d", index),
		}
	}

	output, err := Sort(context.Background(), &sortSliceReader{rows: input}, SortConfig{
		MemoryBytes: 768,
		FanIn:       3,
		TempDir:     projectSortTempDir(t),
		Ordering:    Ordering{Nulls: NullsFirst, Collation: BinaryCollation},
	})
	if err != nil {
		t.Fatal(err)
	}
	defer output.Close()

	var actual []Row
	for {
		row, readErr := output.Next()
		if errors.Is(readErr, io.EOF) {
			break
		}
		if readErr != nil {
			t.Fatal(readErr)
		}
		actual = append(actual, row)
	}
	if len(actual) != len(input) {
		t.Fatalf("output row count = %d, want %d", len(actual), len(input))
	}
	for index := 1; index < len(actual); index++ {
		comparison := CompareKeys(actual[index-1].Key, actual[index].Key, Ordering{Nulls: NullsFirst})
		if comparison > 0 {
			t.Fatalf("keys out of order at output row %d", index)
		}
		if comparison == 0 {
			previousOrdinal := actual[index-1].Value
			currentOrdinal := actual[index].Value
			if previousOrdinal > currentOrdinal {
				t.Fatalf("equal keys were not stable at output row %d: %q before %q", index, previousOrdinal, currentOrdinal)
			}
		}
	}
	stats := output.Stats()
	if stats.OutputRows != inputCount {
		t.Fatalf("accounted output rows = %d, want %d", stats.OutputRows, inputCount)
	}
	if stats.WorkingBytes <= 0 || stats.WorkingBytes > 768 {
		t.Fatalf("accounted working bytes = %d, want 1..768", stats.WorkingBytes)
	}
	if stats.SpillBytes <= 0 {
		t.Fatalf("spill bytes = %d, want positive", stats.SpillBytes)
	}
	if stats.MergePasses < 2 {
		t.Fatalf("merge passes = %d, want at least 2", stats.MergePasses)
	}
}

type cancellingSortReader struct {
	rows   int
	index  int
	cancel context.CancelFunc
}

func (reader *cancellingSortReader) Next() (Row, error) {
	if reader.index == reader.rows {
		reader.cancel()
		return Row{}, io.EOF
	}
	row := Row{Key: IntegerKey(int64(reader.index % 5)), Value: fmt.Sprintf("value-%d", reader.index)}
	reader.index++
	return row, nil
}

func TestExternalSortCancellationRemovesSpillFiles(t *testing.T) {
	parent := projectSortTempDir(t)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	_, err := Sort(ctx, &cancellingSortReader{rows: 30, cancel: cancel}, SortConfig{
		MemoryBytes: 512,
		FanIn:       2,
		TempDir:     parent,
		Ordering:    Ordering{Nulls: NullsFirst, Collation: BinaryCollation},
	})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Sort error = %v, want context.Canceled", err)
	}
	entries, err := os.ReadDir(parent)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 0 {
		t.Fatalf("temporary spill entries remain after cancellation: %v", entries)
	}
}

func TestExternalSortCloseRemovesPrivateSpillDirectory(t *testing.T) {
	parent := projectSortTempDir(t)
	output, err := Sort(context.Background(), &sortSliceReader{rows: []Row{
		{Key: IntegerKey(2), Value: "two"},
		{Key: IntegerKey(1), Value: "one"},
	}}, SortConfig{
		MemoryBytes: 512,
		FanIn:       2,
		TempDir:     parent,
		Ordering:    Ordering{Nulls: NullsFirst, Collation: BinaryCollation},
	})
	if err != nil {
		t.Fatal(err)
	}
	entries, err := os.ReadDir(parent)
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 1 || !entries[0].IsDir() {
		t.Fatalf("private spill directory entries = %v", entries)
	}
	privateDir := filepath.Join(parent, entries[0].Name())
	if err := output.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(privateDir); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("spill directory still exists after Close: %v", err)
	}
}

func TestExternalSortRejectsRecordThatCannotFitBudget(t *testing.T) {
	_, err := Sort(context.Background(), &sortSliceReader{rows: []Row{{
		Key: IntegerKey(1), Value: string(make([]byte, 200)),
	}}}, SortConfig{
		MemoryBytes: 128,
		FanIn:       2,
		TempDir:     projectSortTempDir(t),
		Ordering:    Ordering{Nulls: NullsFirst, Collation: BinaryCollation},
	})
	if !errors.Is(err, ErrMemoryBudget) {
		t.Fatalf("Sort error = %v, want ErrMemoryBudget", err)
	}
}
