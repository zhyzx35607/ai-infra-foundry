package spilljoin

import (
	"errors"
	"math"
	"testing"
)

func TestCompareKeysHonorsNullOrderTypesAndCollation(t *testing.T) {
	if CompareKeys(NullKey(), IntegerKey(1), Ordering{Nulls: NullsFirst}) >= 0 {
		t.Fatal("null should sort first")
	}
	if CompareKeys(NullKey(), IntegerKey(1), Ordering{Nulls: NullsLast}) <= 0 {
		t.Fatal("null should sort last")
	}
	if CompareKeys(IntegerKey(math.MaxInt64), IntegerKey(math.MinInt64), Ordering{}) <= 0 {
		t.Fatal("integer comparison should be numeric")
	}
	if CompareKeys(IntegerKey(1), StringKey("0"), Ordering{}) >= 0 {
		t.Fatal("integer keys should sort before string keys")
	}
	folded := Ordering{Collation: FoldCaseCollation}
	if CompareKeys(StringKey("Straße"), StringKey("STRASSE"), folded) == 0 {
		t.Fatal("simple-fold collation must not apply multi-rune case folding")
	}
	if CompareKeys(StringKey("Σ"), StringKey("ς"), folded) != 0 {
		t.Fatal("simple-fold equivalents should compare equal")
	}
	if CompareKeys(StringKey("A"), StringKey("a"), Ordering{}) == 0 {
		t.Fatal("binary collation should preserve case")
	}
}

func TestSpillRecordRoundTripAndRejectsMalformedData(t *testing.T) {
	rows := []Row{
		{Key: NullKey(), Value: "null"},
		{Key: IntegerKey(math.MinInt64), Value: "integer\x00payload"},
		{Key: StringKey("é/Σ"), Value: "string"},
	}
	for index, original := range rows {
		encoded, err := encodeRow(original, uint64(index+91))
		if err != nil {
			t.Fatalf("encode row %d: %v", index, err)
		}
		decoded, sequence, err := decodeRow(encoded)
		if err != nil {
			t.Fatalf("decode row %d: %v", index, err)
		}
		if decoded != original || sequence != uint64(index+91) {
			t.Fatalf("round trip mismatch: got %#v sequence %d", decoded, sequence)
		}
	}

	if _, _, err := decodeRow([]byte{byte(StringKind), 0, 0, 0, 0, 0, 0, 0, 0}); !errors.Is(err, ErrMalformedRecord) {
		t.Fatalf("expected malformed record error, got %v", err)
	}
	encoded, err := encodeRow(Row{Key: NullKey()}, 1)
	if err != nil {
		t.Fatal(err)
	}
	encoded = append(encoded, 0)
	if _, _, err := decodeRow(encoded); !errors.Is(err, ErrMalformedRecord) {
		t.Fatalf("expected trailing bytes to be rejected, got %v", err)
	}
	if err := ValidateRow(Row{Key: Key{Kind: 99}}); !errors.Is(err, ErrInvalidKeyKind) {
		t.Fatalf("expected invalid key kind error, got %v", err)
	}
}
