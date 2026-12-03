package journal

import (
	"bytes"
	"encoding/binary"
	"hash/crc32"
	"os"
	"path/filepath"
	"testing"
)

func TestRecoveryTruncatesIncompleteTailAndPreservesRecords(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.log")
	journal, _, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := journal.Append([]byte("first")); err != nil {
		t.Fatal(err)
	}
	if err := journal.Close(); err != nil {
		t.Fatal(err)
	}
	original, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, append(append([]byte(nil), original...), []byte("DWQ1\x00\x00")...), 0o600); err != nil {
		t.Fatal(err)
	}

	recovered, records, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer recovered.Close()
	if len(records) != 1 || !bytes.Equal(records[0], []byte("first")) {
		t.Fatalf("recovered records = %q", records)
	}
	got, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, original) {
		t.Fatal("incomplete tail was not truncated")
	}
}

func TestRejectsCompleteChecksumCorruption(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.log")
	j, _, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Append([]byte("a complete record")); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	data[headerSize] ^= 0x01
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, _, err := Open(path); err == nil {
		t.Fatal("expected checksum corruption error")
	}
}

func TestRejectsInteriorCorruptionEvenWhenLaterRecordIsValid(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.log")
	j, _, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Append([]byte("first")); err != nil {
		t.Fatal(err)
	}
	if err := j.Append([]byte("second")); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	data[headerSize] ^= 0x01
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, _, err := Open(path); err == nil {
		t.Fatal("expected interior corruption error")
	}
}

func TestRejectsHeaderCorruption(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.log")
	j, _, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Append([]byte("record")); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	data[4] ^= 0x01
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, _, err := Open(path); err == nil {
		t.Fatal("expected header corruption error")
	}
}

func TestAppendRejectsOversizedRecord(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.log")
	j, _, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer j.Close()
	if err := j.Append(make([]byte, maxRecordSize+1)); err == nil {
		t.Fatal("expected oversized record error")
	}
}

func TestFrameHeaderChecksumUsesExpectedEncoding(t *testing.T) {
	path := filepath.Join(t.TempDir(), "queue.log")
	j, _, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Append(nil); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if got, want := binary.BigEndian.Uint32(data[8:12]), crc32.Checksum(data[:8], table); got != want {
		t.Fatalf("header checksum = %08x, want %08x", got, want)
	}
}
