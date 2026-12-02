package flight

import (
	"encoding/binary"
	"errors"
	"fmt"
	"io"
)

type Frame struct {
	Compressed bool
	Payload    []byte
}

// ReadFrames consumes concatenated gRPC message frames and rejects truncation.
func ReadFrames(r io.Reader, limits Limits) ([]Frame, error) {
	data, err := io.ReadAll(io.LimitReader(r, int64(limits.MaxCaptureBytes)+1))
	if err != nil {
		return nil, err
	}
	if len(data) > limits.MaxCaptureBytes {
		return nil, fmt.Errorf("capture exceeds limit (%d > %d)", len(data), limits.MaxCaptureBytes)
	}
	var frames []Frame
	for len(data) > 0 {
		if len(data) < 5 {
			return nil, io.ErrUnexpectedEOF
		}
		n := binary.BigEndian.Uint32(data[1:5])
		if n > uint32(limits.MaxFrameBytes) {
			return nil, fmt.Errorf("gRPC frame exceeds limit (%d > %d)", n, limits.MaxFrameBytes)
		}
		if uint64(n) > uint64(len(data)-5) {
			return nil, io.ErrUnexpectedEOF
		}
		if data[0] > 1 {
			return nil, fmt.Errorf("invalid gRPC compression flag %d", data[0])
		}
		frames = append(frames, Frame{Compressed: data[0] == 1, Payload: data[5 : 5+int(n)]})
		data = data[5+int(n):]
	}
	return frames, nil
}

func EncodeFrame(payload []byte) []byte {
	out := make([]byte, 5+len(payload))
	binary.BigEndian.PutUint32(out[1:5], uint32(len(payload)))
	copy(out[5:], payload)
	return out
}

// ParseIPCMessage parses the continuation marker, FlatBuffer metadata length and message kind.
func ParseIPCMessage(b []byte, l Limits) (IPCMessage, error) {
	var m IPCMessage
	if len(b) < 4 {
		return m, errors.New("truncated Arrow IPC continuation marker")
	}
	off := 4
	n := int(binary.LittleEndian.Uint32(b[:4]))
	if n == 0xffffffff {
		if len(b) < 8 {
			return m, errors.New("truncated Arrow IPC metadata length")
		}
		n = int(binary.LittleEndian.Uint32(b[4:8]))
		off = 8
	}
	if n > l.MaxMetadataBytes {
		return m, fmt.Errorf("Arrow IPC metadata exceeds limit (%d > %d)", n, l.MaxMetadataBytes)
	}
	if n > len(b)-off {
		return m, io.ErrUnexpectedEOF
	}
	meta := b[off : off+n]
	m.MetadataBytes = n
	m.BodyBytes = len(b) - off - n
	if len(meta) < 8 {
		return m, errors.New("malformed Arrow IPC FlatBuffer metadata")
	}
	root := int(binary.LittleEndian.Uint32(meta[:4]))
	if root < 4 || root+4 > len(meta) {
		return m, errors.New("malformed Arrow IPC FlatBuffer root offset")
	}
	table := root
	vtabOffset := table - int(int32(binary.LittleEndian.Uint32(meta[root:root+4])))
	if table < 0 || table+4 > len(meta) || vtabOffset < 0 || vtabOffset+4 > len(meta) {
		return m, errors.New("malformed Arrow IPC FlatBuffer table")
	}
	vlen := int(binary.LittleEndian.Uint16(meta[vtabOffset : vtabOffset+2]))
	objlen := int(binary.LittleEndian.Uint16(meta[vtabOffset+2 : vtabOffset+4]))
	if vlen < 4 || vtabOffset+vlen > table || objlen < 4 || table+objlen > len(meta) {
		return m, errors.New("malformed Arrow IPC vtable")
	}
	vtab := vtabOffset
	field := func(i int) (int, bool) {
		p := vtab + 4 + 2*i
		if p+2 > vtab+vlen {
			return 0, false
		}
		o := int(binary.LittleEndian.Uint16(meta[p : p+2]))
		if o == 0 {
			return 0, false
		}
		if o >= objlen || table+o >= len(meta) {
			return 0, false
		}
		return table + o, true
	}
	kindPos, ok := field(1)
	if !ok {
		return m, errors.New("Arrow IPC message type is missing")
	}
	kind := meta[kindPos]
	switch kind {
	case 1:
		m.Kind = "schema"
	case 2:
		m.Kind = "dictionary_batch"
	case 3:
		m.Kind = "record_batch"
	case 4:
		m.Kind = "tensor"
	case 5:
		m.Kind = "sparse_tensor"
	default:
		return m, fmt.Errorf("unknown Arrow IPC message type %d", kind)
	}
	if kind == 3 {
		if p, ok := field(2); ok {
			if p+4 > len(meta) {
				return m, errors.New("malformed Arrow IPC record-batch header")
			}
			rel := int(binary.LittleEndian.Uint32(meta[p : p+4]))
			vec := p + rel
			if vec+4 <= len(meta) {
				count := int(binary.LittleEndian.Uint32(meta[vec : vec+4]))
				if count <= 100000 {
					m.RecordBatchLength = int64(count)
				}
			}
		}
	}
	if kind == 1 { // Schema fields vector is field 1 of Schema table, reached through Message.header.
		if p, ok := field(2); ok {
			if p+4 > len(meta) {
				return m, errors.New("malformed Arrow IPC schema header")
			}
			rel := int(binary.LittleEndian.Uint32(meta[p : p+4]))
			st := p + rel
			if st+8 <= len(meta) {
				vrel := int(binary.LittleEndian.Uint32(meta[st : st+4]))
				sv := st + vrel
				if sv < 0 || sv+8 > len(meta) {
					return m, errors.New("malformed Arrow IPC schema fields vector")
				}
				slot := sv + 4 + 2*1
				if slot+2 <= len(meta) {
					vo := int(binary.LittleEndian.Uint16(meta[slot : slot+2]))
					if vo > 0 && st+vo+4 <= len(meta) {
						vec := st + vo + int(binary.LittleEndian.Uint32(meta[st+vo:st+vo+4]))
						if vec+4 <= len(meta) {
							m.SchemaFields = int(binary.LittleEndian.Uint32(meta[vec : vec+4]))
						}
					}
				}
			}
		}
	}
	return m, nil
}
