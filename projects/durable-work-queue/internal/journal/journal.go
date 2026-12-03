// Package journal implements a checksummed, append-only record file.
package journal

import (
	"encoding/binary"
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"os"
	"sync"
)

const (
	magic         = "DWQ1"
	headerSize    = 12 // magic, length, and header checksum
	trailerSize   = 4
	maxRecordSize = 16 << 20
)

var (
	ErrClosed = errors.New("journal is closed")
	table     = crc32.MakeTable(crc32.Castagnoli)
)

type Journal struct {
	mu     sync.Mutex
	file   *os.File
	closed bool
	broken error
}

// Open opens path and returns all complete records in order. An incomplete
// final frame is discarded. A complete frame with invalid framing or checksum
// is reported as corruption.
func Open(path string) (*Journal, [][]byte, error) {
	file, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0o600)
	if err != nil {
		return nil, nil, fmt.Errorf("open journal: %w", err)
	}

	records, validEnd, err := recoverRecords(file)
	if err != nil {
		_ = file.Close()
		return nil, nil, err
	}
	info, err := file.Stat()
	if err != nil {
		_ = file.Close()
		return nil, nil, fmt.Errorf("stat journal: %w", err)
	}
	if validEnd != info.Size() {
		if err := file.Truncate(validEnd); err != nil {
			_ = file.Close()
			return nil, nil, fmt.Errorf("truncate incomplete journal tail: %w", err)
		}
		if err := file.Sync(); err != nil {
			_ = file.Close()
			return nil, nil, fmt.Errorf("sync recovered journal: %w", err)
		}
	}
	if _, err := file.Seek(0, io.SeekEnd); err != nil {
		_ = file.Close()
		return nil, nil, fmt.Errorf("seek journal end: %w", err)
	}
	return &Journal{file: file}, records, nil
}

// Append writes and syncs one record before returning. The caller can therefore
// acknowledge the operation only after this method succeeds.
func (j *Journal) Append(record []byte) error {
	if len(record) > maxRecordSize {
		return fmt.Errorf("journal record exceeds %d bytes", maxRecordSize)
	}
	frame := make([]byte, headerSize+len(record)+trailerSize)
	copy(frame[:4], magic)
	binary.BigEndian.PutUint32(frame[4:8], uint32(len(record)))
	binary.BigEndian.PutUint32(frame[8:12], crc32.Checksum(frame[:8], table))
	copy(frame[headerSize:], record)
	binary.BigEndian.PutUint32(frame[headerSize+len(record):], crc32.Checksum(record, table))

	j.mu.Lock()
	defer j.mu.Unlock()
	if j.closed {
		return ErrClosed
	}
	if j.broken != nil {
		return fmt.Errorf("journal is unusable after a failed rollback: %w", j.broken)
	}
	offset, err := j.file.Seek(0, io.SeekEnd)
	if err != nil {
		return fmt.Errorf("seek journal end before append: %w", err)
	}
	count, writeErr := j.file.Write(frame)
	if writeErr == nil && count != len(frame) {
		writeErr = io.ErrShortWrite
	}
	if writeErr != nil {
		return j.rollback(offset, fmt.Errorf("append journal record: %w", writeErr))
	}
	if err := j.file.Sync(); err != nil {
		return j.rollback(offset, fmt.Errorf("sync journal record: %w", err))
	}
	return nil
}

func (j *Journal) rollback(offset int64, cause error) error {
	if err := j.file.Truncate(offset); err != nil {
		j.broken = err
		return fmt.Errorf("%w; truncate failed append: %v", cause, err)
	}
	if _, err := j.file.Seek(offset, io.SeekStart); err != nil {
		j.broken = err
		return fmt.Errorf("%w; seek after failed append: %v", cause, err)
	}
	if err := j.file.Sync(); err != nil {
		j.broken = err
		return fmt.Errorf("%w; sync failed-append rollback: %v", cause, err)
	}
	return cause
}

// Close syncs any accepted writes and closes the journal. Repeated calls are
// harmless and return nil.
func (j *Journal) Close() error {
	j.mu.Lock()
	defer j.mu.Unlock()
	if j.closed {
		return nil
	}
	j.closed = true
	syncErr := j.file.Sync()
	closeErr := j.file.Close()
	if syncErr != nil {
		return fmt.Errorf("sync journal on close: %w", syncErr)
	}
	if closeErr != nil {
		return fmt.Errorf("close journal: %w", closeErr)
	}
	return nil
}

func recoverRecords(file *os.File) ([][]byte, int64, error) {
	info, err := file.Stat()
	if err != nil {
		return nil, 0, fmt.Errorf("stat journal: %w", err)
	}
	size := info.Size()
	var records [][]byte
	var offset int64
	for offset < size {
		remaining := size - offset
		if remaining < headerSize {
			prefix := make([]byte, remaining)
			if _, err := file.ReadAt(prefix, offset); err != nil && !errors.Is(err, io.EOF) {
				return nil, 0, fmt.Errorf("read journal tail: %w", err)
			}
			if !isMagicPrefix(prefix) {
				return nil, 0, fmt.Errorf("journal corruption at byte %d: invalid partial frame header", offset)
			}
			return records, offset, nil
		}

		header := make([]byte, headerSize)
		if _, err := file.ReadAt(header, offset); err != nil {
			return nil, 0, fmt.Errorf("read journal header at byte %d: %w", offset, err)
		}
		if string(header[:4]) != magic {
			return nil, 0, fmt.Errorf("journal corruption at byte %d: invalid frame magic", offset)
		}
		wantHeaderCRC := binary.BigEndian.Uint32(header[8:12])
		if got := crc32.Checksum(header[:8], table); got != wantHeaderCRC {
			return nil, 0, fmt.Errorf("journal corruption at byte %d: invalid frame header checksum", offset)
		}
		length := binary.BigEndian.Uint32(header[4:8])
		if length > maxRecordSize {
			return nil, 0, fmt.Errorf("journal corruption at byte %d: frame length %d exceeds limit", offset, length)
		}
		frameSize := int64(headerSize) + int64(length) + trailerSize
		if remaining < frameSize {
			return records, offset, nil
		}

		payload := make([]byte, int(length))
		if _, err := file.ReadAt(payload, offset+headerSize); err != nil {
			return nil, 0, fmt.Errorf("read journal payload at byte %d: %w", offset, err)
		}
		var checksum [trailerSize]byte
		if _, err := file.ReadAt(checksum[:], offset+headerSize+int64(length)); err != nil {
			return nil, 0, fmt.Errorf("read journal checksum at byte %d: %w", offset, err)
		}
		if got, want := crc32.Checksum(payload, table), binary.BigEndian.Uint32(checksum[:]); got != want {
			return nil, 0, fmt.Errorf("journal corruption at byte %d: invalid record checksum", offset)
		}
		records = append(records, payload)
		offset += frameSize
	}
	return records, offset, nil
}

func isMagicPrefix(data []byte) bool {
	if len(data) < len(magic) {
		return string(data) == magic[:len(data)]
	}
	return string(data[:len(magic)]) == magic
}
