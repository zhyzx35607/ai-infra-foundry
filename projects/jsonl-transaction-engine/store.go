package journal

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"os"
	"sort"
	"sync"
)

const formatVersion = 1
const maxFrameBytes = 64 << 20

type Record struct {
	Seq    uint64         `json:"seq"`
	Time   int64          `json:"time,omitempty"`
	Fields map[string]any `json:"fields"`
}
type payload struct {
	Version int      `json:"version"`
	Tx      uint64   `json:"tx"`
	Records []Record `json:"records"`
}
type frame struct {
	Version int      `json:"version"`
	Tx      uint64   `json:"tx"`
	Records []Record `json:"records"`
	CRC32   uint32   `json:"crc32"`
}
type Durability int

const (
	DurabilityNone Durability = iota
	DurabilityBatch
	DurabilityAlways
)

type Options struct {
	Durability    Durability
	IndexedFields []string
}
type Store struct {
	mu              sync.RWMutex
	file            *os.File
	path            string
	opts            Options
	records         []Record
	nextSeq, nextTx uint64
	indexes         map[string]map[string][]int
}

func Open(path string, opts Options) (*Store, error) {
	if opts.Durability > DurabilityAlways {
		return nil, errors.New("invalid durability mode")
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, 0600)
	if err != nil {
		return nil, err
	}
	s := &Store{file: f, path: path, opts: opts, nextSeq: 1, nextTx: 1, indexes: make(map[string]map[string][]int)}
	for _, field := range opts.IndexedFields {
		s.indexes[field] = make(map[string][]int)
	}
	if err := s.recover(); err != nil {
		f.Close()
		return nil, err
	}
	return s, nil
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
func (s *Store) Append(fields map[string]any) ([]Record, error) {
	return s.AppendBatch([]map[string]any{fields})
}
func (s *Store) AppendBatch(items []map[string]any) ([]Record, error) {
	if len(items) == 0 {
		return nil, errors.New("transaction must contain at least one record")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.file == nil {
		return nil, errors.New("store is closed")
	}
	recs := make([]Record, len(items))
	for i, fields := range items {
		if fields == nil {
			fields = map[string]any{}
		}
		recs[i] = Record{Seq: s.nextSeq + uint64(i), Fields: fields}
	}
	p := payload{Version: formatVersion, Tx: s.nextTx, Records: recs}
	raw, err := json.Marshal(p)
	if err != nil {
		return nil, err
	}
	f := frame{Version: p.Version, Tx: p.Tx, Records: p.Records, CRC32: crc32.ChecksumIEEE(raw)}
	line, err := json.Marshal(f)
	if err != nil {
		return nil, err
	}
	line = append(line, '\n')
	if _, err = s.file.Seek(0, io.SeekEnd); err != nil {
		return nil, err
	}
	n, err := s.file.Write(line)
	if err != nil {
		return nil, err
	}
	if n != len(line) {
		return nil, io.ErrShortWrite
	}
	if s.opts.Durability != DurabilityNone {
		if err = s.file.Sync(); err != nil {
			return nil, err
		}
	}
	s.apply(recs)
	s.nextSeq += uint64(len(recs))
	s.nextTx++
	return recs, nil
}
func (s *Store) apply(recs []Record) {
	for _, r := range recs {
		idx := len(s.records)
		s.records = append(s.records, r)
		for field, values := range s.indexes {
			if v, ok := r.Fields[field]; ok {
				key, _ := json.Marshal(v)
				values[string(key)] = append(values[string(key)], idx)
			}
		}
	}
}
func (s *Store) recover() error {
	if _, err := s.file.Seek(0, io.SeekStart); err != nil {
		return err
	}
	reader := bufio.NewReader(s.file)
	var offset int64
	for {
		start := offset
		line, err := reader.ReadBytes('\n')
		offset += int64(len(line))
		if len(line) == 0 && err == io.EOF {
			break
		}
		if len(line) > maxFrameBytes {
			return fmt.Errorf("frame exceeds %d bytes at offset %d", maxFrameBytes, start)
		}
		if err == io.EOF {
			if e := s.file.Truncate(start); e != nil {
				return e
			}
			break
		}
		var f frame
		if e := json.Unmarshal(bytes.TrimSuffix(line, []byte{'\n'}), &f); e != nil {
			return fmt.Errorf("corrupt frame at offset %d: %w", start, e)
		}
		if f.Version != formatVersion {
			return fmt.Errorf("unsupported format version %d at offset %d", f.Version, start)
		}
		p := payload{Version: f.Version, Tx: f.Tx, Records: f.Records}
		raw, _ := json.Marshal(p)
		if crc32.ChecksumIEEE(raw) != f.CRC32 {
			return fmt.Errorf("checksum mismatch at offset %d", start)
		}
		if f.Tx != s.nextTx || len(f.Records) == 0 {
			return fmt.Errorf("invalid transaction sequence at offset %d", start)
		}
		for i, r := range f.Records {
			if r.Seq != s.nextSeq+uint64(i) {
				return fmt.Errorf("invalid record sequence at offset %d", start)
			}
		}
		s.apply(f.Records)
		s.nextSeq += uint64(len(f.Records))
		s.nextTx++
		if err != nil && err != io.EOF {
			return err
		}
	}
	_, err := s.file.Seek(0, io.SeekEnd)
	return err
}
func (s *Store) All() []Record   { s.mu.RLock(); defer s.mu.RUnlock(); return clone(s.records) }
func clone(in []Record) []Record { out := make([]Record, len(in)); copy(out, in); return out }
func (s *Store) Equal(field string, value any) []Record {
	s.mu.RLock()
	defer s.mu.RUnlock()
	key, _ := json.Marshal(value)
	idx := s.indexes[field]
	found := idx[string(key)]
	out := make([]Record, 0, len(found))
	for _, i := range found {
		out = append(out, s.records[i])
	}
	return clone(out)
}
func (s *Store) Range(start, end uint64) []Record {
	s.mu.RLock()
	defer s.mu.RUnlock()
	lo := sort.Search(len(s.records), func(i int) bool { return s.records[i].Seq >= start })
	hi := sort.Search(len(s.records), func(i int) bool { return s.records[i].Seq > end })
	return clone(s.records[lo:hi])
}
func (s *Store) Stats() (records, transactions int, indexEntries int) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	for _, v := range s.indexes {
		for _, entries := range v {
			indexEntries += len(entries)
		}
	}
	return len(s.records), int(s.nextTx - 1), indexEntries
}
func (s *Store) Sync() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.file == nil {
		return errors.New("store is closed")
	}
	return s.file.Sync()
}
