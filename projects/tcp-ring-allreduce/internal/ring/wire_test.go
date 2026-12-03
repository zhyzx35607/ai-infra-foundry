package ring

import (
	"bytes"
	"encoding/binary"
	"errors"
	"math"
	"testing"
)

func TestFrameRoundTripAndChecksumRejection(t *testing.T) {
	want := Frame{
		Version: ProtocolVersion,
		RunID:   "0123456789abcdef",
		From:    2,
		To:      3,
		Phase:   PhaseReduceScatter,
		Step:    4,
		Chunk:   1,
		Payload: []float64{1.25, -3, math.Inf(1), math.NaN()},
	}
	var wire bytes.Buffer
	if err := Encode(&wire, want); err != nil {
		t.Fatal(err)
	}
	got, err := Decode(bytes.NewReader(wire.Bytes()), 32)
	if err != nil {
		t.Fatal(err)
	}
	if got.Version != want.Version || got.RunID != want.RunID || got.From != want.From || got.To != want.To || got.Phase != want.Phase || got.Step != want.Step || got.Chunk != want.Chunk {
		t.Fatalf("header mismatch: got %+v, want %+v", got, want)
	}
	for i := range want.Payload {
		if math.Float64bits(got.Payload[i]) != math.Float64bits(want.Payload[i]) {
			t.Fatalf("payload[%d] = %v, want %v", i, got.Payload[i], want.Payload[i])
		}
	}

	corrupt := append([]byte(nil), wire.Bytes()...)
	corrupt[HeaderSize] ^= 1
	if _, err := Decode(bytes.NewReader(corrupt), 32); !errors.Is(err, ErrBadChecksum) {
		t.Fatalf("corrupt payload error = %v, want %v", err, ErrBadChecksum)
	}
}

func TestDecodeRejectsMalformedOrOversizedLengthBeforePayloadRead(t *testing.T) {
	frame := Frame{Version: ProtocolVersion, RunID: "0123456789abcdef", Phase: PhaseAllGather}
	var wire bytes.Buffer
	if err := Encode(&wire, frame); err != nil {
		t.Fatal(err)
	}
	misaligned := append([]byte(nil), wire.Bytes()...)
	binary.BigEndian.PutUint32(misaligned[42:46], 7)
	if _, err := Decode(bytes.NewReader(misaligned), 64); !errors.Is(err, ErrBadLength) {
		t.Fatalf("misaligned payload error = %v, want %v", err, ErrBadLength)
	}

	oversized := append([]byte(nil), wire.Bytes()...)
	binary.BigEndian.PutUint32(oversized[42:46], 16)
	if _, err := Decode(bytes.NewReader(oversized), 8); !errors.Is(err, ErrPayloadTooBig) {
		t.Fatalf("oversized payload error = %v, want %v", err, ErrPayloadTooBig)
	}
}
