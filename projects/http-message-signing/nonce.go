package signing

import (
	"sync"
	"time"
)

// MemoryNonceStore atomically claims a key ID and nonce until expiry.
type MemoryNonceStore struct {
	mu      sync.Mutex
	entries map[string]time.Time
	now     func() time.Time
}

func NewMemoryNonceStore() *MemoryNonceStore {
	return &MemoryNonceStore{entries: make(map[string]time.Time), now: time.Now}
}
func (s *MemoryNonceStore) Use(keyID, nonce string, expires time.Time) (bool, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	now := s.now()
	for key, expiry := range s.entries {
		if !expiry.After(now) {
			delete(s.entries, key)
		}
	}
	key := keyID + "\x00" + nonce
	if expiry, exists := s.entries[key]; exists && expiry.After(now) {
		return false, nil
	}
	s.entries[key] = expires
	return true, nil
}
