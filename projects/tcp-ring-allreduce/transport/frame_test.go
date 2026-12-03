package transport

import (
	"bytes"
	"encoding/binary"
	"errors"
	"net"
	"testing"
	"time"
)

func TestFrameRoundTripAndSequenceValidation(t *testing.T) {
	want := Frame{
		Epoch:        17,
		CollectiveID: 802,
		Round:        3,
		Phase:        PhaseAllGather,
		From:         2,
		To:           3,
		Chunk:        5,
		Payload:      []byte{0, 1, 2, 255},
	}
	var encoded bytes.Buffer
	if err := WriteFrame(&encoded, want); err != nil {
		t.Fatal(err)
	}
	got, err := ReadFrame(&encoded, 16)
	if err != nil {
		t.Fatal(err)
	}
	if got.Epoch != want.Epoch || got.CollectiveID != want.CollectiveID ||
		got.Round != want.Round || got.Phase != want.Phase || got.From != want.From ||
		got.To != want.To || got.Chunk != want.Chunk || !bytes.Equal(got.Payload, want.Payload) {
		t.Fatalf("decoded frame differs: got %+v, want %+v", got, want)
	}
	expected := Expected{Epoch: 17, CollectiveID: 802, Round: 3, Phase: PhaseAllGather, From: 2, To: 3, Chunk: 5}
	if err := got.ValidateExpected(expected); err != nil {
		t.Fatalf("matching sequence rejected: %v", err)
	}
	expected.Epoch++
	if err := got.ValidateExpected(expected); !errors.Is(err, ErrProtocolMismatch) {
		t.Fatalf("stale epoch was not rejected: %v", err)
	}
}

func TestReadRejectsOversizeBeforePayloadRead(t *testing.T) {
	var encoded bytes.Buffer
	frame := Frame{Epoch: 1, CollectiveID: 1, Phase: PhaseReduceScatter}
	if err := WriteFrame(&encoded, frame); err != nil {
		t.Fatal(err)
	}
	header := encoded.Bytes()
	binary.BigEndian.PutUint32(header[42:46], 9)
	if _, err := ReadFrame(bytes.NewReader(header[:HeaderSize]), 8); !errors.Is(err, ErrPayloadTooLarge) {
		t.Fatalf("oversized declaration was not rejected: %v", err)
	}
}

func TestReadRejectsCorruptedPayloadChecksum(t *testing.T) {
	var encoded bytes.Buffer
	frame := Frame{
		Epoch:        2,
		CollectiveID: 3,
		Phase:        PhaseReduceScatter,
		Payload:      []byte{1, 2, 3, 4},
	}
	if err := WriteFrame(&encoded, frame); err != nil {
		t.Fatal(err)
	}
	encoded.Bytes()[HeaderSize] ^= 0xff
	if _, err := ReadFrame(&encoded, 4); !errors.Is(err, ErrBadChecksum) {
		t.Fatalf("corrupt payload was not rejected: %v", err)
	}
}

func TestReadDeadlineBoundsTransportWait(t *testing.T) {
	reader, writer := net.Pipe()
	defer reader.Close()
	defer writer.Close()
	deadline := time.Now().Add(30 * time.Millisecond)
	_, _, err := ReadFrameDeadline(reader, 0, deadline)
	if err == nil {
		t.Fatal("expected read timeout")
	}
	var networkErr net.Error
	if !errors.As(err, &networkErr) || !networkErr.Timeout() {
		t.Fatalf("expected timeout error, got %v", err)
	}
}
