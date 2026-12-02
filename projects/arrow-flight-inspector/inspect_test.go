package flight

import (
	"bytes"
	"encoding/binary"
	"encoding/hex"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func putVarint(dst []byte, v uint64) []byte {
	var b [10]byte
	n := binary.PutUvarint(b[:], v)
	return append(dst, b[:n]...)
}
func bytesField(dst []byte, n int, v []byte) []byte {
	dst = putVarint(dst, uint64(n<<3|2))
	dst = putVarint(dst, uint64(len(v)))
	return append(dst, v...)
}
func validSchemaIPC() []byte {
	// FlatBuffer Message with schema type and an empty Schema table.
	meta := make([]byte, 22)
	binary.LittleEndian.PutUint32(meta[:4], 14)
	binary.LittleEndian.PutUint16(meta[4:6], 10)
	binary.LittleEndian.PutUint16(meta[6:8], 8)
	binary.LittleEndian.PutUint16(meta[8:10], 4)
	binary.LittleEndian.PutUint16(meta[10:12], 5)
	binary.LittleEndian.PutUint16(meta[12:14], 0)
	binary.LittleEndian.PutUint32(meta[14:18], 10)
	meta[19] = 1
	out := make([]byte, 8+len(meta))
	binary.LittleEndian.PutUint32(out[:4], 0xffffffff)
	binary.LittleEndian.PutUint32(out[4:8], uint32(len(meta)))
	copy(out[8:], meta)
	return out
}
func TestFixturesAndBounds(t *testing.T) {
	l := DefaultLimits()
	descriptor := bytesField(nil, 1, []byte{1})
	descriptor = bytesField(descriptor, 2, bytesField(nil, 1, []byte("table")))
	data := bytesField(nil, 1, descriptor)
	data = bytesField(data, 2, validSchemaIPC())
	data = bytesField(data, 3, []byte{1, 2, 3, 4})
	data = bytesField(data, 4, []byte("secret-token"))
	var capture bytes.Buffer
	capture.Write(EncodeFrame(data))
	s, err := Inspect(bytes.NewReader(capture.Bytes()), "server", l)
	if err != nil {
		t.Fatal(err)
	}
	if s.Frames != 1 || s.Schemas != 1 || s.RecordBatches != 0 || s.BodyBytes != 4 || s.MetadataBytes != 12 || !s.MetadataRedacted || len(s.Descriptors) != 1 || s.Descriptors[0].Path[0] != "table" {
		t.Fatalf("unexpected summary: %+v", s)
	}
	if strings.Contains(string(capture.Bytes()), "secret-token") == false {
		t.Fatal("fixture should carry metadata for redaction check")
	}
	if _, err = ReadFrames(bytes.NewReader(capture.Bytes()[:len(capture.Bytes())-1]), l); err == nil {
		t.Fatal("truncated frame accepted")
	}
	l.MaxCaptureBytes = 3
	if _, err = ReadFrames(bytes.NewReader(capture.Bytes()), l); err == nil {
		t.Fatal("oversized capture accepted")
	}
	if _, err = ParseFlightData([]byte{0x0a, 0x05, 0x01}, DefaultLimits()); err == nil {
		t.Fatal("malformed protobuf accepted")
	}
}

func TestCheckedInCaptureFixtures(t *testing.T) {
	read := func(name string) []byte {
		t.Helper()
		encoded, err := os.ReadFile(filepath.Join("fixtures", name+".grpc.hex"))
		if err != nil {
			t.Fatal(err)
		}
		data, err := hex.DecodeString(strings.TrimSpace(string(encoded)))
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	valid, err := Inspect(bytes.NewReader(read("valid")), "fixture", DefaultLimits())
	if err != nil || valid.Schemas != 1 || valid.RecordBatches != 0 || !valid.MetadataRedacted {
		t.Fatalf("valid fixture summary=%+v err=%v", valid, err)
	}
	for _, name := range []string{"truncated", "malformed"} {
		if _, err := Inspect(bytes.NewReader(read(name)), "fixture", DefaultLimits()); err == nil {
			t.Fatalf("%s fixture was accepted", name)
		}
	}
}

func TestCoreMessageDecoders(t *testing.T) {
	limits := DefaultLimits()
	command, err := ParseCommand(bytesField(nil, 1, []byte("query")), limits)
	if err != nil || command.Bytes != 5 {
		t.Fatalf("command=%+v err=%v", command, err)
	}
	ticket, err := ParseTicket(bytesField(nil, 1, []byte("opaque")), limits)
	if err != nil || ticket.Bytes != 6 {
		t.Fatalf("ticket=%+v err=%v", ticket, err)
	}
	infoData := bytesField(nil, 2, bytesField(nil, 1, []byte{1}))
	infoData = bytesField(infoData, 3, []byte("endpoint"))
	infoData = append(infoData, putVarint(nil, 4<<3)...)
	infoData = append(infoData, putVarint(nil, 9)...)
	info, err := ParseFlightInfo(infoData, limits)
	if err != nil || info.EndpointCount != 1 || info.TotalRecords != 9 || info.Descriptor.Type != "path" {
		t.Fatalf("info=%+v err=%v", info, err)
	}
	result, err := ParseResult(bytesField(nil, 1, []byte("ignored")), limits)
	if err != nil || result.BodyBytes != 7 {
		t.Fatalf("result=%+v err=%v", result, err)
	}
}

func TestMalformedIPCDoesNotPanic(t *testing.T) {
	for _, payload := range [][]byte{{0, 0, 0, 0, 1, 0, 0, 0}, {0xff, 0xff, 0xff, 0xff, 1, 0, 0, 0, 0}} {
		if _, err := ParseIPCMessage(payload, DefaultLimits()); err == nil {
			t.Fatalf("malformed metadata accepted: %x", payload)
		}
	}
}
