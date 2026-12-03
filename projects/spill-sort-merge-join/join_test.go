package spilljoin

import (
	"context"
	"fmt"
	"io"
	"os"
	"strings"
	"testing"
)

type joinTestReader struct {
	rows  []Row
	index int
}

func (reader *joinTestReader) Next() (Row, error) {
	if reader.index == len(reader.rows) {
		return Row{}, io.EOF
	}
	row := reader.rows[reader.index]
	reader.index++
	return row, nil
}

func TestJoinDuplicateGroupsAndNulls(t *testing.T) {
	tempRoot, err := os.MkdirTemp(".", ".join-test-")
	if err != nil {
		t.Fatalf("create project-local temp root: %v", err)
	}
	t.Cleanup(func() {
		if err := os.RemoveAll(tempRoot); err != nil {
			t.Errorf("remove project-local temp root: %v", err)
		}
	})
	left := []Row{
		{Key: IntegerKey(1), Value: "left-before"},
		{Key: NullKey(), Value: "left-null"},
		{Key: IntegerKey(9), Value: "left-after"},
	}
	for index := 0; index < 40; index++ {
		left = append(left, Row{Key: IntegerKey(7), Value: fmt.Sprintf("left-%02d-%s", index, strings.Repeat("x", 32))})
	}
	right := []Row{
		{Key: IntegerKey(8), Value: "right-between"},
		{Key: NullKey(), Value: "right-null"},
		{Key: IntegerKey(7), Value: "right-0"},
		{Key: IntegerKey(7), Value: "right-1"},
	}
	config := SortConfig{
		MemoryBytes: 512,
		FanIn:       2,
		TempDir:     tempRoot,
		Ordering:    Ordering{Nulls: NullsFirst, Collation: BinaryCollation},
	}

	var inner []JoinRow
	innerStats, err := Join(context.Background(), &joinTestReader{rows: left}, &joinTestReader{rows: right}, InnerJoin, config, func(row JoinRow) error {
		inner = append(inner, row)
		return nil
	})
	if err != nil {
		t.Fatalf("inner join: %v", err)
	}
	if len(inner) != 80 || innerStats.OutputRows != 80 {
		t.Fatalf("inner join output count = %d, stats = %d, want 80", len(inner), innerStats.OutputRows)
	}
	if innerStats.WorkingBytes > config.MemoryBytes {
		t.Fatalf("inner join accounted %d bytes over budget %d", innerStats.WorkingBytes, config.MemoryBytes)
	}
	if innerStats.SpillBytes == 0 {
		t.Fatal("inner join did not account spill writes")
	}
	for _, pair := range inner {
		if !pair.Matched || pair.Left.Key.Kind == NullKind || pair.Left.Key.Int != 7 || pair.Right.Key.Int != 7 {
			t.Fatalf("unexpected inner join row: %+v", pair)
		}
	}

	var leftRows []JoinRow
	leftStats, err := Join(context.Background(), &joinTestReader{rows: left}, &joinTestReader{rows: right}, LeftJoin, config, func(row JoinRow) error {
		leftRows = append(leftRows, row)
		return nil
	})
	if err != nil {
		t.Fatalf("left join: %v", err)
	}
	if len(leftRows) != 83 || leftStats.OutputRows != 83 {
		t.Fatalf("left join output count = %d, stats = %d, want 83", len(leftRows), leftStats.OutputRows)
	}
	if leftStats.WorkingBytes > config.MemoryBytes {
		t.Fatalf("left join accounted %d bytes over budget %d", leftStats.WorkingBytes, config.MemoryBytes)
	}
	unmatched := 0
	for _, row := range leftRows {
		if row.Matched {
			continue
		}
		unmatched++
		if row.Right != (Row{}) {
			t.Fatalf("unmatched row retained a right value: %+v", row)
		}
	}
	if unmatched != 3 {
		t.Fatalf("left join unmatched count = %d, want 3", unmatched)
	}
	entries, err := os.ReadDir(tempRoot)
	if err != nil {
		t.Fatalf("inspect project-local temp root: %v", err)
	}
	if len(entries) != 0 {
		t.Fatalf("join left spill files behind: %v", entries)
	}
}
