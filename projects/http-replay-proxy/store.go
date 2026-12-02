package replay

import (
	"bufio"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"sync"
	"time"
)

// Interaction is one sanitized request/response exchange. Bodies and headers
// are persisted exactly as supplied; callers must apply redaction first.
type Interaction struct {
	Key             string              `json:"key"`
	Method          string              `json:"method"`
	URL             string              `json:"url"`
	RequestHeaders  map[string][]string `json:"request_headers,omitempty"`
	RequestBody     []byte              `json:"request_body,omitempty"`
	StatusCode      int                 `json:"status_code"`
	ResponseHeaders map[string][]string `json:"response_headers,omitempty"`
	ResponseBody    []byte              `json:"response_body,omitempty"`
	CapturedAt      time.Time           `json:"captured_at"`
	Redactions      []Redaction         `json:"redactions,omitempty"`
}

type diskRecord struct {
	Checksum string          `json:"checksum"`
	Payload  json.RawMessage `json:"payload"`
}

// StoreStats describes validated records currently present in the store.
type StoreStats struct {
	Records       int64 `json:"records"`
	UniqueKeys    int64 `json:"unique_keys"`
	Bytes         int64 `json:"bytes"`
	RecoveredTail bool  `json:"recovered_tail"`
}

// Store is a synchronized append-only JSONL log. Each payload has an independent
// checksum so startup can retain the valid prefix and discard a damaged tail.
type Store struct {
	mu             sync.RWMutex
	file           *os.File
	path           string
	maxRecordBytes int64
	maxStoreBytes  int64
	validBytes     int64
	recovered      bool
	records        []Interaction
	firstByKey     map[string]int
}

// OpenStore opens or creates a store. maxRecordBytes limits serialized payloads;
// zero selects 16 MiB. The aggregate store limit defaults to 1 GiB.
func OpenStore(path string, maxRecordBytes int64) (*Store, error) {
	return OpenStoreWithLimits(path, maxRecordBytes, 1<<30)
}

// OpenStoreWithLimits opens a store with explicit per-record and aggregate limits.
func OpenStoreWithLimits(path string, maxRecordBytes, maxStoreBytes int64) (*Store, error) {
	if maxRecordBytes <= 0 {
		maxRecordBytes = 16 << 20
	}
	if maxStoreBytes <= 0 {
		return nil, errors.New("max store bytes must be positive")
	}
	if maxRecordBytes > maxStoreBytes {
		return nil, errors.New("max record bytes exceeds max store bytes")
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0600)
	if err != nil {
		return nil, err
	}
	s := &Store{file: f, path: path, maxRecordBytes: maxRecordBytes, maxStoreBytes: maxStoreBytes, firstByKey: make(map[string]int)}
	if err := s.recover(); err != nil {
		f.Close()
		return nil, err
	}
	return s, nil
}

func (s *Store) recover() error {
	info, err := s.file.Stat()
	if err != nil {
		return err
	}
	if info.Size() > s.maxStoreBytes {
		return fmt.Errorf("store is %d bytes, exceeding configured limit %d", info.Size(), s.maxStoreBytes)
	}
	if _, err = s.file.Seek(0, io.SeekStart); err != nil {
		return err
	}
	r := bufio.NewReader(s.file)
	var offset int64
	for {
		line, readErr, tooLong := readBoundedLine(r, s.maxRecordBytes+(1<<10))
		if len(line) == 0 && readErr == io.EOF {
			break
		}
		valid := readErr == nil && !tooLong
		if valid {
			var d diskRecord
			valid = json.Unmarshal(line[:len(line)-1], &d) == nil && int64(len(d.Payload)) <= s.maxRecordBytes
			if valid {
				h := sha256.Sum256(d.Payload)
				valid = d.Checksum == hex.EncodeToString(h[:])
				if valid {
					var record Interaction
					valid = json.Unmarshal(d.Payload, &record) == nil && record.Key != ""
					if valid {
						s.index(record)
					}
				}
			}
		}
		if !valid {
			s.recovered = true
			break
		}
		offset += int64(len(line))
	}
	s.validBytes = offset
	if s.recovered || offset != info.Size() {
		if err := s.file.Truncate(offset); err != nil {
			return err
		}
		if err := s.file.Sync(); err != nil {
			return err
		}
	}
	_, err = s.file.Seek(offset, io.SeekStart)
	return err
}

func readBoundedLine(r *bufio.Reader, limit int64) ([]byte, error, bool) {
	var line []byte
	for {
		part, err := r.ReadSlice('\n')
		if int64(len(line))+int64(len(part)) > limit {
			return nil, err, true
		}
		line = append(line, part...)
		if err != bufio.ErrBufferFull {
			return line, err, false
		}
	}
}

func (s *Store) index(record Interaction) {
	if _, exists := s.firstByKey[record.Key]; !exists {
		s.firstByKey[record.Key] = len(s.records)
	}
	s.records = append(s.records, record)
}

// Append writes one complete checksummed record and synchronizes it before returning.
func (s *Store) Append(record Interaction) error {
	if record.Key == "" {
		return errors.New("interaction key is required")
	}
	payload, err := json.Marshal(record)
	if err != nil {
		return err
	}
	if int64(len(payload)) > s.maxRecordBytes {
		return fmt.Errorf("record is %d bytes, exceeding configured limit %d", len(payload), s.maxRecordBytes)
	}
	h := sha256.Sum256(payload)
	line, err := json.Marshal(diskRecord{Checksum: hex.EncodeToString(h[:]), Payload: payload})
	if err != nil {
		return err
	}
	line = append(line, '\n')
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.file == nil {
		return os.ErrClosed
	}
	if s.validBytes+int64(len(line)) > s.maxStoreBytes {
		return fmt.Errorf("append exceeds configured store limit of %d bytes", s.maxStoreBytes)
	}
	n, err := s.file.Write(line)
	if err != nil || n != len(line) {
		_ = s.file.Truncate(s.validBytes)
		_, _ = s.file.Seek(s.validBytes, io.SeekStart)
		if err == nil {
			err = io.ErrShortWrite
		}
		return err
	}
	if err := s.file.Sync(); err != nil {
		_ = s.file.Truncate(s.validBytes)
		_, _ = s.file.Seek(s.validBytes, io.SeekStart)
		return err
	}
	s.validBytes += int64(len(line))
	s.index(record)
	return nil
}

// Find returns the earliest appended interaction for key, making duplicate-key
// selection stable across runs.
func (s *Store) Find(key string) (Interaction, bool) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	i, ok := s.firstByKey[key]
	if !ok {
		return Interaction{}, false
	}
	return cloneInteraction(s.records[i]), true
}

func (s *Store) Records() []Interaction {
	s.mu.RLock()
	defer s.mu.RUnlock()
	out := make([]Interaction, len(s.records))
	for i, record := range s.records {
		out[i] = cloneInteraction(record)
	}
	return out
}

func (s *Store) Stats() StoreStats {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return StoreStats{Records: int64(len(s.records)), UniqueKeys: int64(len(s.firstByKey)), Bytes: s.validBytes, RecoveredTail: s.recovered}
}

func (s *Store) Close() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.file == nil {
		return nil
	}
	err := s.file.Close()
	s.file = nil
	return err
}

func cloneInteraction(in Interaction) Interaction {
	out := in
	out.RequestBody = append([]byte(nil), in.RequestBody...)
	out.ResponseBody = append([]byte(nil), in.ResponseBody...)
	out.Redactions = append([]Redaction(nil), in.Redactions...)
	out.RequestHeaders = cloneHeaders(in.RequestHeaders)
	out.ResponseHeaders = cloneHeaders(in.ResponseHeaders)
	return out
}

func cloneHeaders(in map[string][]string) map[string][]string {
	if in == nil {
		return nil
	}
	out := make(map[string][]string, len(in))
	for key, values := range in {
		out[key] = append([]string(nil), values...)
	}
	return out
}
