// Package transport implements the bounded wire protocol used by the TCP ring.
package transport

import (
	"encoding/binary"
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"math"
	"net"
	"time"
)

const (
	ProtocolVersion uint16 = 1
	HeaderSize             = 50
	MaxPayloadBytes uint32 = 64 << 20
)

var magic = [4]byte{'T', 'C', 'R', 'G'}

// Phase identifies a data or control frame in a collective.
type Phase uint8

const (
	PhaseReduceScatter Phase = 1
	PhaseAllGather     Phase = 2
	PhaseAbort         Phase = 3
	PhaseReady         Phase = 4
)

var (
	ErrBadMagic         = errors.New("ring transport: bad magic")
	ErrBadVersion       = errors.New("ring transport: unsupported protocol version")
	ErrBadPhase         = errors.New("ring transport: invalid phase")
	ErrBadLength        = errors.New("ring transport: invalid payload length")
	ErrPayloadTooLarge  = errors.New("ring transport: payload exceeds limit")
	ErrBadChecksum      = errors.New("ring transport: payload checksum mismatch")
	ErrProtocolMismatch = errors.New("ring transport: protocol identifier mismatch")
)

// Frame carries one bounded payload. Epoch fences stale membership, while
// CollectiveID, Phase, and Chunk identify its precise position in a collective.
type Frame struct {
	Epoch        uint64
	CollectiveID uint64
	Round        uint32
	Phase        Phase
	From         uint32
	To           uint32
	Chunk        uint32
	Payload      []byte
}

// Expected identifies the frame the caller is currently waiting to receive.
type Expected struct {
	Epoch        uint64
	CollectiveID uint64
	Round        uint32
	Phase        Phase
	From         uint32
	To           uint32
	Chunk        uint32
}

// ValidateExpected rejects a frame that is stale or out of sequence.
func (f Frame) ValidateExpected(expected Expected) error {
	if f.Epoch != expected.Epoch || f.CollectiveID != expected.CollectiveID ||
		f.Round != expected.Round || f.Phase != expected.Phase ||
		f.From != expected.From || f.To != expected.To || f.Chunk != expected.Chunk {
		return fmt.Errorf("%w: got epoch=%d collective=%d round=%d phase=%d from=%d to=%d chunk=%d, want epoch=%d collective=%d round=%d phase=%d from=%d to=%d chunk=%d",
			ErrProtocolMismatch, f.Epoch, f.CollectiveID, f.Round, f.Phase, f.From, f.To, f.Chunk,
			expected.Epoch, expected.CollectiveID, expected.Round, expected.Phase, expected.From, expected.To, expected.Chunk)
	}
	return nil
}

// FrameSize returns the encoded size for a valid frame, including its header.
func FrameSize(frame Frame) (uint64, error) {
	if !validPhase(frame.Phase) {
		return 0, ErrBadPhase
	}
	if uint64(len(frame.Payload)) > uint64(MaxPayloadBytes) {
		return 0, ErrPayloadTooLarge
	}
	return uint64(HeaderSize) + uint64(len(frame.Payload)), nil
}

// WriteFrame emits one frame without buffering a second copy of its payload.
func WriteFrame(w io.Writer, frame Frame) error {
	if !validPhase(frame.Phase) {
		return ErrBadPhase
	}
	if uint64(len(frame.Payload)) > uint64(MaxPayloadBytes) {
		return ErrPayloadTooLarge
	}
	var header [HeaderSize]byte
	copy(header[0:4], magic[:])
	binary.BigEndian.PutUint16(header[4:6], ProtocolVersion)
	binary.BigEndian.PutUint64(header[6:14], frame.Epoch)
	binary.BigEndian.PutUint64(header[14:22], frame.CollectiveID)
	binary.BigEndian.PutUint32(header[22:26], frame.Round)
	header[26] = byte(frame.Phase)
	binary.BigEndian.PutUint32(header[30:34], frame.From)
	binary.BigEndian.PutUint32(header[34:38], frame.To)
	binary.BigEndian.PutUint32(header[38:42], frame.Chunk)
	binary.BigEndian.PutUint32(header[42:46], uint32(len(frame.Payload)))
	binary.BigEndian.PutUint32(header[46:50], crc32.ChecksumIEEE(frame.Payload))
	if err := writeAll(w, header[:]); err != nil {
		return fmt.Errorf("ring transport: write header: %w", err)
	}
	if err := writeAll(w, frame.Payload); err != nil {
		return fmt.Errorf("ring transport: write payload: %w", err)
	}
	return nil
}

// ReadFrame reads exactly one frame and checks its size before allocating the
// payload. maxPayloadBytes is an additional caller-selected cap. The protocol
// cap always applies, including when the caller supplies a larger value.
func ReadFrame(r io.Reader, maxPayloadBytes uint32) (Frame, error) {
	var header [HeaderSize]byte
	if _, err := io.ReadFull(r, header[:]); err != nil {
		return Frame{}, fmt.Errorf("ring transport: read header: %w", err)
	}
	if string(header[0:4]) != string(magic[:]) {
		return Frame{}, ErrBadMagic
	}
	version := binary.BigEndian.Uint16(header[4:6])
	if version != ProtocolVersion {
		return Frame{}, fmt.Errorf("%w: got %d, want %d", ErrBadVersion, version, ProtocolVersion)
	}
	if header[27] != 0 || header[28] != 0 || header[29] != 0 {
		return Frame{}, errors.New("ring transport: nonzero reserved header bytes")
	}
	phase := Phase(header[26])
	if !validPhase(phase) {
		return Frame{}, ErrBadPhase
	}
	payloadLength := binary.BigEndian.Uint32(header[42:46])
	limit := maxPayloadBytes
	if limit > MaxPayloadBytes {
		limit = MaxPayloadBytes
	}
	if payloadLength > limit {
		return Frame{}, fmt.Errorf("%w: %d > %d", ErrPayloadTooLarge, payloadLength, limit)
	}
	payload := make([]byte, int(payloadLength))
	if _, err := io.ReadFull(r, payload); err != nil {
		return Frame{}, fmt.Errorf("ring transport: read payload: %w", err)
	}
	if crc32.ChecksumIEEE(payload) != binary.BigEndian.Uint32(header[46:50]) {
		return Frame{}, ErrBadChecksum
	}
	return Frame{
		Epoch:        binary.BigEndian.Uint64(header[6:14]),
		CollectiveID: binary.BigEndian.Uint64(header[14:22]),
		Round:        binary.BigEndian.Uint32(header[22:26]),
		Phase:        phase,
		From:         binary.BigEndian.Uint32(header[30:34]),
		To:           binary.BigEndian.Uint32(header[34:38]),
		Chunk:        binary.BigEndian.Uint32(header[38:42]),
		Payload:      payload,
	}, nil
}

// WriteFrameDeadline applies a write deadline before writing one frame and
// returns the complete frame size when the write succeeds.
func WriteFrameDeadline(conn net.Conn, frame Frame, deadline time.Time) (uint64, error) {
	if err := conn.SetWriteDeadline(deadline); err != nil {
		return 0, fmt.Errorf("ring transport: set write deadline: %w", err)
	}
	if err := WriteFrame(conn, frame); err != nil {
		return 0, err
	}
	return FrameSize(frame)
}

// ReadFrameDeadline applies a read deadline before reading one bounded frame.
func ReadFrameDeadline(conn net.Conn, maxPayloadBytes uint32, deadline time.Time) (Frame, uint64, error) {
	if err := conn.SetReadDeadline(deadline); err != nil {
		return Frame{}, 0, fmt.Errorf("ring transport: set read deadline: %w", err)
	}
	frame, err := ReadFrame(conn, maxPayloadBytes)
	if err != nil {
		return Frame{}, 0, err
	}
	size, err := FrameSize(frame)
	return frame, size, err
}

func validPhase(phase Phase) bool {
	return phase == PhaseReduceScatter || phase == PhaseAllGather || phase == PhaseAbort || phase == PhaseReady
}

func writeAll(w io.Writer, data []byte) error {
	for len(data) != 0 {
		n, err := w.Write(data)
		if n < 0 || n > len(data) {
			return errors.New("ring transport: writer returned invalid byte count")
		}
		data = data[n:]
		if err != nil {
			return err
		}
		if n == 0 {
			return io.ErrShortWrite
		}
	}
	return nil
}

// Float32PayloadSize reports the byte length of a float32 payload, with
// overflow checking for callers that derive a frame bound from element count.
func Float32PayloadSize(elements uint64) (uint32, error) {
	if elements > math.MaxUint32/4 || elements*4 > uint64(MaxPayloadBytes) {
		return 0, ErrPayloadTooLarge
	}
	return uint32(elements * 4), nil
}
