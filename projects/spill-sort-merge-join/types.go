package spilljoin

import (
	"encoding/binary"
	"errors"
	"fmt"
	"math"
	"strings"
	"unicode"
	"unicode/utf8"
)

// KeyKind identifies the physical representation of a key.
type KeyKind uint8

const (
	NullKind KeyKind = iota
	IntegerKind
	StringKind
)

// Key contains exactly one logical key value, selected by Kind.
type Key struct {
	Kind   KeyKind
	Int    int64
	String string
}

func NullKey() Key { return Key{Kind: NullKind} }

func IntegerKey(value int64) Key { return Key{Kind: IntegerKind, Int: value} }

func StringKey(value string) Key { return Key{Kind: StringKind, String: value} }

// Row is the deliberately small spill record used by the sort and join operators.
type Row struct {
	Key   Key
	Value string
}

type NullOrder uint8

const (
	NullsFirst NullOrder = iota
	NullsLast
)

type Collation uint8

const (
	BinaryCollation Collation = iota
	FoldCaseCollation
)

// Ordering defines the comparison rules for keys.
type Ordering struct {
	Nulls     NullOrder
	Collation Collation
}

var (
	ErrInvalidKeyKind  = errors.New("invalid key kind")
	ErrInvalidOrdering = errors.New("invalid ordering")
	ErrInvalidUTF8     = errors.New("string key is not valid UTF-8")
	ErrMalformedRecord = errors.New("malformed spill record")
	ErrRecordTooLarge  = errors.New("spill record exceeds maximum size")
)

// maxRecordBytes also bounds allocations performed by the record decoder.
const maxRecordBytes = 1 << 30

// ValidateRow checks that the row can be represented by this spill format.
func ValidateRow(row Row) error {
	switch row.Key.Kind {
	case NullKind, IntegerKind:
	case StringKind:
		if !utf8.ValidString(row.Key.String) {
			return ErrInvalidUTF8
		}
	default:
		return fmt.Errorf("%w: %d", ErrInvalidKeyKind, row.Key.Kind)
	}
	keyLength := 0
	if row.Key.Kind == StringKind {
		keyLength = len(row.Key.String)
	}
	if uint64(keyLength)+uint64(len(row.Value)) > maxRecordBytes {
		return ErrRecordTooLarge
	}
	return nil
}

// CompareKeys compares keys using an explicit null order and string collation.
// For mixed non-null key types, integer keys sort before string keys.
func CompareKeys(a, b Key, ordering Ordering) int {
	if a.Kind == NullKind || b.Kind == NullKind {
		if a.Kind == NullKind && b.Kind == NullKind {
			return 0
		}
		if ordering.Nulls == NullsLast {
			if a.Kind == NullKind {
				return 1
			}
			return -1
		}
		if a.Kind == NullKind {
			return -1
		}
		return 1
	}

	if a.Kind != b.Kind {
		aRank := keyKindRank(a.Kind)
		bRank := keyKindRank(b.Kind)
		if aRank < bRank {
			return -1
		}
		if aRank > bRank {
			return 1
		}
		return 0
	}

	switch a.Kind {
	case IntegerKind:
		if a.Int < b.Int {
			return -1
		}
		if a.Int > b.Int {
			return 1
		}
		return 0
	case StringKind:
		if ordering.Collation == FoldCaseCollation {
			return strings.Compare(foldString(a.String), foldString(b.String))
		}
		return strings.Compare(a.String, b.String)
	default:
		return 0
	}
}

func keyKindRank(kind KeyKind) uint8 {
	switch kind {
	case IntegerKind:
		return 0
	case StringKind:
		return 1
	default:
		return 2 + uint8(kind)
	}
}

// foldString builds a canonical representative for each Unicode simple-fold
// equivalence class. This gives comparison the same equality classes as
// strings.EqualFold without locale-dependent behavior.
func foldString(value string) string {
	var folded strings.Builder
	folded.Grow(len(value))
	for _, r := range value {
		folded.WriteRune(foldRune(r))
	}
	return folded.String()
}

func foldRune(value rune) rune {
	lowest := value
	for next := unicode.SimpleFold(value); next != value; next = unicode.SimpleFold(next) {
		if next < lowest {
			lowest = next
		}
	}
	return lowest
}

// encodeRow encodes a row and its input ordinal. The outer length prefix is
// owned by the spill-file reader and writer.
func encodeRow(row Row, sequence uint64) ([]byte, error) {
	if err := ValidateRow(row); err != nil {
		return nil, err
	}

	keyBytes := 0
	switch row.Key.Kind {
	case NullKind:
	case IntegerKind:
		keyBytes = 8
	case StringKind:
		keyBytes = 4 + len(row.Key.String)
	}
	total := uint64(1+8+keyBytes+4) + uint64(len(row.Value))
	if total > maxRecordBytes || total > math.MaxUint32 {
		return nil, ErrRecordTooLarge
	}

	encoded := make([]byte, int(total))
	encoded[0] = byte(row.Key.Kind)
	binary.BigEndian.PutUint64(encoded[1:9], sequence)
	position := 9
	switch row.Key.Kind {
	case NullKind:
	case IntegerKind:
		binary.BigEndian.PutUint64(encoded[position:position+8], uint64(row.Key.Int))
		position += 8
	case StringKind:
		binary.BigEndian.PutUint32(encoded[position:position+4], uint32(len(row.Key.String)))
		position += 4
		copy(encoded[position:], row.Key.String)
		position += len(row.Key.String)
	}
	binary.BigEndian.PutUint32(encoded[position:position+4], uint32(len(row.Value)))
	position += 4
	copy(encoded[position:], row.Value)
	return encoded, nil
}

func decodeRow(encoded []byte) (Row, uint64, error) {
	if len(encoded) > maxRecordBytes {
		return Row{}, 0, ErrRecordTooLarge
	}
	if len(encoded) < 13 {
		return Row{}, 0, ErrMalformedRecord
	}

	row := Row{Key: Key{Kind: KeyKind(encoded[0])}}
	sequence := binary.BigEndian.Uint64(encoded[1:9])
	position := 9
	switch row.Key.Kind {
	case NullKind:
	case IntegerKind:
		if len(encoded)-position < 8 {
			return Row{}, 0, ErrMalformedRecord
		}
		row.Key.Int = int64(binary.BigEndian.Uint64(encoded[position : position+8]))
		position += 8
	case StringKind:
		value, next, err := readString(encoded, position)
		if err != nil {
			return Row{}, 0, err
		}
		row.Key.String = value
		position = next
	default:
		return Row{}, 0, fmt.Errorf("%w: %d", ErrInvalidKeyKind, row.Key.Kind)
	}

	value, next, err := readString(encoded, position)
	if err != nil {
		return Row{}, 0, err
	}
	if next != len(encoded) {
		return Row{}, 0, ErrMalformedRecord
	}
	row.Value = value
	if err := ValidateRow(row); err != nil {
		if errors.Is(err, ErrRecordTooLarge) {
			return Row{}, 0, err
		}
		return Row{}, 0, fmt.Errorf("%w: %v", ErrMalformedRecord, err)
	}
	return row, sequence, nil
}

func readString(encoded []byte, position int) (string, int, error) {
	if len(encoded)-position < 4 {
		return "", 0, ErrMalformedRecord
	}
	length := uint64(binary.BigEndian.Uint32(encoded[position : position+4]))
	position += 4
	if length > maxRecordBytes || length > uint64(len(encoded)-position) {
		return "", 0, ErrMalformedRecord
	}
	end := position + int(length)
	return string(encoded[position:end]), end, nil
}
