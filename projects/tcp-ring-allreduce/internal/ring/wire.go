package ring

import (
	"encoding/binary"
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"math"
)

// The on-wire header is fixed-width and big-endian, while float64 payload
// elements are little-endian IEEE-754 values. The 50-byte header layout is:
// magic[4], version[2], run ID[16], from[4], to[4], phase[1], reserved[3],
// step[4], chunk[4], payload length[4], and CRC32-IEEE[4].
const (
	ProtocolVersion      uint16 = 1
	MaxFramePayloadBytes uint32 = 64 << 20
	HeaderSize                  = 50
	ChecksumOffset              = 46
	maxRunIDBytes               = 16
	payloadBlockBytes           = 4096
)

var frameMagic = [4]byte{'T', 'R', 'N', 'G'}

// Phase identifies one of the two ordered stages in a ring all-reduce.
type Phase uint8

const (
	PhaseReduceScatter Phase = 1
	PhaseAllGather     Phase = 2
)

var (
	ErrBadMagic      = errors.New("ring frame: bad magic")
	ErrBadVersion    = errors.New("ring frame: unsupported protocol version")
	ErrBadPhase      = errors.New("ring frame: invalid phase")
	ErrBadLength     = errors.New("ring frame: invalid payload length")
	ErrPayloadTooBig = errors.New("ring frame: payload exceeds limit")
	ErrBadChecksum   = errors.New("ring frame: payload checksum mismatch")
)

// Frame is one payload exchange between adjacent ranks. RunID is encoded as
// exactly 16 bytes, so callers should use a fixed-width token (for example, a
// 16-character hexadecimal identifier).
type Frame struct {
	Version uint16
	RunID   string
	From    uint32
	To      uint32
	Phase   Phase
	Step    uint32
	Chunk   uint32
	Payload []float64
}

// Encode writes a complete v1 frame. It uses bounded scratch space rather
// than constructing a second copy of the complete payload.
func Encode(w io.Writer, frame Frame) error {
	if frame.Version != ProtocolVersion {
		return fmt.Errorf("%w: got %d, want %d", ErrBadVersion, frame.Version, ProtocolVersion)
	}
	if len(frame.RunID) != maxRunIDBytes {
		return fmt.Errorf("ring frame: run ID must be exactly %d bytes", maxRunIDBytes)
	}
	if !validPhase(frame.Phase) {
		return ErrBadPhase
	}
	if uint64(len(frame.Payload))*8 > uint64(MaxFramePayloadBytes) {
		return ErrPayloadTooBig
	}
	payloadLen := uint32(len(frame.Payload) * 8)
	checksum := payloadChecksum(frame.Payload)

	var header [HeaderSize]byte
	copy(header[0:4], frameMagic[:])
	binary.BigEndian.PutUint16(header[4:6], frame.Version)
	copy(header[6:22], frame.RunID)
	binary.BigEndian.PutUint32(header[22:26], frame.From)
	binary.BigEndian.PutUint32(header[26:30], frame.To)
	header[30] = byte(frame.Phase)
	// Bytes 31..33 are reserved and remain zero for forward compatibility.
	binary.BigEndian.PutUint32(header[34:38], frame.Step)
	binary.BigEndian.PutUint32(header[38:42], frame.Chunk)
	binary.BigEndian.PutUint32(header[42:46], payloadLen)
	binary.BigEndian.PutUint32(header[46:50], checksum)
	if err := writeAll(w, header[:]); err != nil {
		return fmt.Errorf("ring frame: write header: %w", err)
	}

	var scratch [payloadBlockBytes]byte
	for offset := 0; offset < len(frame.Payload); {
		count := len(frame.Payload) - offset
		if count > len(scratch)/8 {
			count = len(scratch) / 8
		}
		for i, value := range frame.Payload[offset : offset+count] {
			binary.LittleEndian.PutUint64(scratch[i*8:], math.Float64bits(value))
		}
		if err := writeAll(w, scratch[:count*8]); err != nil {
			return fmt.Errorf("ring frame: write payload: %w", err)
		}
		offset += count
	}
	return nil
}

// Decode reads one complete frame and rejects malformed or oversized payloads
// before allocating payload storage. maxPayloadBytes is a caller-selected cap;
// the protocol's own 64 MiB cap always applies as well.
func Decode(r io.Reader, maxPayloadBytes uint32) (Frame, error) {
	var header [HeaderSize]byte
	if _, err := io.ReadFull(r, header[:]); err != nil {
		return Frame{}, fmt.Errorf("ring frame: read header: %w", err)
	}
	if string(header[0:4]) != string(frameMagic[:]) {
		return Frame{}, ErrBadMagic
	}
	version := binary.BigEndian.Uint16(header[4:6])
	if version != ProtocolVersion {
		return Frame{}, fmt.Errorf("%w: got %d, want %d", ErrBadVersion, version, ProtocolVersion)
	}
	for _, value := range header[31:34] {
		if value != 0 {
			return Frame{}, errors.New("ring frame: nonzero reserved header bytes")
		}
	}
	phase := Phase(header[30])
	if !validPhase(phase) {
		return Frame{}, ErrBadPhase
	}
	payloadLen := binary.BigEndian.Uint32(header[42:46])
	if payloadLen%8 != 0 {
		return Frame{}, ErrBadLength
	}
	limit := maxPayloadBytes
	if limit > MaxFramePayloadBytes {
		limit = MaxFramePayloadBytes
	}
	if payloadLen > limit {
		return Frame{}, fmt.Errorf("%w: %d > %d", ErrPayloadTooBig, payloadLen, limit)
	}
	elementCount := payloadLen / 8
	if uint64(elementCount) > uint64(maxInt()) {
		return Frame{}, ErrBadLength
	}

	frame := Frame{
		Version: version,
		RunID:   string(header[6:22]),
		From:    binary.BigEndian.Uint32(header[22:26]),
		To:      binary.BigEndian.Uint32(header[26:30]),
		Phase:   phase,
		Step:    binary.BigEndian.Uint32(header[34:38]),
		Chunk:   binary.BigEndian.Uint32(header[38:42]),
		Payload: make([]float64, int(elementCount)),
	}

	checksum := crc32.NewIEEE()
	var scratch [payloadBlockBytes]byte
	for offset := 0; offset < len(frame.Payload); {
		count := len(frame.Payload) - offset
		if count > len(scratch)/8 {
			count = len(scratch) / 8
		}
		block := scratch[:count*8]
		if _, err := io.ReadFull(r, block); err != nil {
			return Frame{}, fmt.Errorf("ring frame: read payload: %w", err)
		}
		_, _ = checksum.Write(block)
		for i := 0; i < count; i++ {
			frame.Payload[offset+i] = math.Float64frombits(binary.LittleEndian.Uint64(block[i*8:]))
		}
		offset += count
	}
	if checksum.Sum32() != binary.BigEndian.Uint32(header[46:50]) {
		return Frame{}, ErrBadChecksum
	}
	return frame, nil
}

func validPhase(phase Phase) bool {
	return phase == PhaseReduceScatter || phase == PhaseAllGather
}

func payloadChecksum(payload []float64) uint32 {
	checksum := crc32.NewIEEE()
	var scratch [payloadBlockBytes]byte
	for offset := 0; offset < len(payload); {
		count := len(payload) - offset
		if count > len(scratch)/8 {
			count = len(scratch) / 8
		}
		for i, value := range payload[offset : offset+count] {
			binary.LittleEndian.PutUint64(scratch[i*8:], math.Float64bits(value))
		}
		_, _ = checksum.Write(scratch[:count*8])
		offset += count
	}
	return checksum.Sum32()
}

func writeAll(w io.Writer, data []byte) error {
	for len(data) > 0 {
		n, err := w.Write(data)
		if n < 0 || n > len(data) {
			return errors.New("ring frame: writer returned invalid byte count")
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

func maxInt() int { return int(^uint(0) >> 1) }
