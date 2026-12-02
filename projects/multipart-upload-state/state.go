package multipart

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"sort"
)

type UploadStatus string

const (
	UploadOpen       UploadStatus = "open"
	UploadCompleting UploadStatus = "completing"
	UploadCompleted  UploadStatus = "completed"
	UploadAborted    UploadStatus = "aborted"
	UploadExpired    UploadStatus = "expired"
)

type Part struct {
	Number         int    `json:"number"`
	ETag           string `json:"etag"`
	Checksum       string `json:"checksum,omitempty"`
	IdempotencyKey string `json:"idempotency_key"`
}

type Upload struct {
	ID            string       `json:"id"`
	Status        UploadStatus `json:"status"`
	ExpiresAt     int64        `json:"expires_at"`
	Parts         map[int]Part `json:"parts"`
	CompletionKey string       `json:"completion_key,omitempty"`
}

type Event struct {
	ID             string `json:"id"`
	Type           string `json:"type"`
	UploadID       string `json:"upload_id"`
	At             int64  `json:"at"`
	ExpiresAt      int64  `json:"expires_at,omitempty"`
	PartNumber     int    `json:"part_number,omitempty"`
	ETag           string `json:"etag,omitempty"`
	Checksum       string `json:"checksum,omitempty"`
	IdempotencyKey string `json:"idempotency_key,omitempty"`
}

type State struct {
	Uploads   map[string]*Upload  `json:"uploads"`
	EventIDs  map[string]struct{} `json:"-"`
	Errors    []string            `json:"-"`
	Conflicts []string            `json:"-"`
}

var ErrInvalidTransition = errors.New("invalid transition")

func NewState() *State { return &State{Uploads: map[string]*Upload{}, EventIDs: map[string]struct{}{}} }

func (s *State) Apply(e Event) error {
	if e.ID == "" || e.UploadID == "" {
		return fmt.Errorf("%w: event id and upload id are required", ErrInvalidTransition)
	}
	if _, ok := s.EventIDs[e.ID]; ok {
		return nil
	}
	u := s.Uploads[e.UploadID]
	if u != nil && u.Status == UploadOpen && e.At >= u.ExpiresAt && e.Type != "expire" {
		u.Status = UploadExpired
	}
	var err error
	switch e.Type {
	case "create":
		if u != nil || e.ExpiresAt <= e.At {
			err = fmt.Errorf("%w: create requires a new upload and future expiry", ErrInvalidTransition)
			break
		}
		u = &Upload{ID: e.UploadID, Status: UploadOpen, ExpiresAt: e.ExpiresAt, Parts: map[int]Part{}}
		s.Uploads[e.UploadID] = u
	case "part":
		if u == nil || u.Status != UploadOpen || e.At >= u.ExpiresAt {
			err = fmt.Errorf("%w: part requires an unexpired open upload", ErrInvalidTransition)
			break
		}
		if e.PartNumber <= 0 || e.ETag == "" || e.IdempotencyKey == "" {
			err = fmt.Errorf("%w: part number, etag, and idempotency key are required", ErrInvalidTransition)
			break
		}
		if old, ok := u.Parts[e.PartNumber]; ok {
			if old.IdempotencyKey == e.IdempotencyKey && old.ETag == e.ETag && old.Checksum == e.Checksum {
				s.EventIDs[e.ID] = struct{}{}
				return nil
			}
			s.Conflicts = append(s.Conflicts, fmt.Sprintf("upload %s part %d retry conflicts with registered part", e.UploadID, e.PartNumber))
			err = fmt.Errorf("%w: conflicting part retry", ErrInvalidTransition)
			break
		}
		u.Parts[e.PartNumber] = Part{Number: e.PartNumber, ETag: e.ETag, Checksum: e.Checksum, IdempotencyKey: e.IdempotencyKey}
	case "complete_start":
		if u == nil || u.Status != UploadOpen || e.At >= u.ExpiresAt || len(u.Parts) == 0 || e.IdempotencyKey == "" {
			err = fmt.Errorf("%w: completion requires open upload, parts, and idempotency key", ErrInvalidTransition)
			break
		}
		u.Status, u.CompletionKey = UploadCompleting, e.IdempotencyKey
	case "complete":
		if u == nil || u.Status != UploadCompleting || e.IdempotencyKey != u.CompletionKey {
			err = fmt.Errorf("%w: completion requires matching in-progress attempt", ErrInvalidTransition)
			break
		}
		u.Status = UploadCompleted
	case "abort":
		if u == nil || u.Status == UploadCompleted || u.Status == UploadAborted || u.Status == UploadExpired {
			err = fmt.Errorf("%w: abort is fenced by terminal state", ErrInvalidTransition)
			break
		}
		u.Status = UploadAborted
	case "expire":
		if u == nil || u.Status != UploadOpen || e.At < u.ExpiresAt {
			err = fmt.Errorf("%w: expiry requires an open upload at or beyond deadline", ErrInvalidTransition)
			break
		}
		u.Status = UploadExpired
	default:
		err = fmt.Errorf("%w: unknown event type %q", ErrInvalidTransition, e.Type)
	}
	if err == nil {
		s.EventIDs[e.ID] = struct{}{}
	}
	return err
}

func (s *State) Snapshot() []byte {
	type snapshot struct {
		Uploads []*Upload `json:"uploads"`
	}
	ids := make([]string, 0, len(s.Uploads))
	for id := range s.Uploads {
		ids = append(ids, id)
	}
	sort.Strings(ids)
	list := make([]*Upload, 0, len(ids))
	for _, id := range ids {
		u := *s.Uploads[id]
		u.Parts = make(map[int]Part, len(s.Uploads[id].Parts))
		for n, p := range s.Uploads[id].Parts {
			u.Parts[n] = p
		}
		list = append(list, &u)
	}
	b, _ := json.Marshal(snapshot{Uploads: list})
	return b
}

func (s *State) Hash() string { sum := sha256.Sum256(s.Snapshot()); return hex.EncodeToString(sum[:]) }
