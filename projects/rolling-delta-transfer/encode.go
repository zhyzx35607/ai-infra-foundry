package delta

import (
	"bufio"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	"hash"
	"io"
)

const (
	patchMagic       = "RDLTCH01"
	patchVersion     = uint16(1)
	opLiteral        = byte(0)
	opCopy           = byte(1)
	opEnd            = byte(255)
	defaultInstrSize = uint32(64 << 10)
)

// EncodeOptions controls memory used for signature lookup and the largest
// serialized instruction. A zero MaxSignatureMemory means unlimited; a zero
// MaxInstructionBytes selects the 64 KiB default.
type EncodeOptions struct {
	MaxSignatureMemory  uint64
	MaxInstructionBytes uint32
}

// EncodeStats reports target bytes represented by each instruction type.
type EncodeStats struct {
	LiteralBytes uint64
	CopiedBytes  uint64
}

// EncodeDelta streams target bytes into a versioned patch. Candidate blocks
// are selected by rolling checksum, then confirmed with SHA-256. Duplicate
// source blocks resolve to the lowest source index for deterministic output.
func EncodeDelta(set *SignatureSet, target io.Reader, patch io.Writer, opts EncodeOptions) (EncodeStats, error) {
	var stats EncodeStats
	if target == nil || patch == nil {
		return stats, errors.New("nil target reader or patch writer")
	}
	if err := validateSignatureSet(set); err != nil {
		return stats, err
	}
	need := SignatureMemoryEstimate(uint64(len(set.Blocks)))
	if opts.MaxSignatureMemory > 0 && need > opts.MaxSignatureMemory {
		return stats, fmt.Errorf("need about %d bytes for signatures, limit is %d: %w", need, opts.MaxSignatureMemory, ErrSignatureMemory)
	}
	maxInstr := opts.MaxInstructionBytes
	if maxInstr == 0 {
		maxInstr = defaultInstrSize
	}
	if maxInstr > maxSupportedBlock {
		return stats, fmt.Errorf("maximum instruction size exceeds %d", maxSupportedBlock)
	}
	index := make(map[uint64][]int, len(set.Blocks))
	for i := range set.Blocks {
		sig := &set.Blocks[i]
		key := checksumKey(sig.Weak, sig.Length)
		index[key] = append(index[key], i)
	}
	if err := writePatchHeader(patch, set); err != nil {
		return stats, fmt.Errorf("write patch header: %w", err)
	}
	bufTarget := bufio.NewReaderSize(target, 32<<10)
	window := newRollingWindow(set.BlockSize)
	partialLen := uint32(set.SourceSize % uint64(set.BlockSize))
	window.partialLen = partialLen
	if err := window.fill(bufTarget); err != nil {
		return stats, fmt.Errorf("read target: %w", err)
	}
	targetHash := sha256.New()
	var targetSize uint64
	var oneByte [1]byte
	literal := make([]byte, 0, maxInstr)
	flushLiteral := func() error {
		if len(literal) == 0 {
			return nil
		}
		if err := writeLiteral(patch, literal); err != nil {
			return err
		}
		stats.LiteralBytes += uint64(len(literal))
		literal = literal[:0]
		return nil
	}
	appendLiteralByte := func(b byte) error {
		if len(literal) == int(maxInstr) {
			if err := flushLiteral(); err != nil {
				return err
			}
		}
		literal = append(literal, b)
		oneByte[0] = b
		_, _ = targetHash.Write(oneByte[:])
		if targetSize == ^uint64(0) {
			return errors.New("target size overflows uint64")
		}
		targetSize++
		return nil
	}
	for window.size > 0 {
		if window.size == int(set.BlockSize) {
			if sigIndex, ok := findMatch(window, index, set.Blocks); ok {
				if err := flushLiteral(); err != nil {
					return stats, err
				}
				matched := set.Blocks[sigIndex]
				if err := writeCopy(patch, matched.Index*uint64(set.BlockSize), matched.Length, maxInstr); err != nil {
					return stats, err
				}
				if err := window.writeTo(targetHash); err != nil {
					return stats, err
				}
				if uint64(window.size) > ^uint64(0)-targetSize {
					return stats, errors.New("target size overflows uint64")
				}
				targetSize += uint64(window.size)
				stats.CopiedBytes += uint64(matched.Length)
				if err := window.resetAndFill(bufTarget); err != nil {
					return stats, fmt.Errorf("read target: %w", err)
				}
				continue
			}
			if partialLen > 0 {
				if sigIndex, ok := findPrefixMatch(window, partialLen, index, set.Blocks); ok {
					if err := flushLiteral(); err != nil {
						return stats, err
					}
					matched := set.Blocks[sigIndex]
					if err := writeCopy(patch, matched.Index*uint64(set.BlockSize), matched.Length, maxInstr); err != nil {
						return stats, err
					}
					if err := window.writePrefixTo(targetHash, int(partialLen)); err != nil {
						return stats, err
					}
					if uint64(partialLen) > ^uint64(0)-targetSize {
						return stats, errors.New("target size overflows uint64")
					}
					targetSize += uint64(partialLen)
					stats.CopiedBytes += uint64(partialLen)
					if err := window.consumeAndFill(int(partialLen), bufTarget); err != nil {
						return stats, fmt.Errorf("read target: %w", err)
					}
					continue
				}
			}
		}
		if window.size < int(set.BlockSize) && window.eof {
			partial := uint32(0)
			if set.SourceSize%uint64(set.BlockSize) != 0 {
				partial = uint32(set.SourceSize % uint64(set.BlockSize))
			}
			for partial > 0 && uint32(window.size) > partial {
				b := window.first()
				if err := appendLiteralByte(b); err != nil {
					return stats, err
				}
				window.drop()
			}
			if uint32(window.size) == partial && partial > 0 {
				if sigIndex, ok := findMatch(window, index, set.Blocks); ok {
					if err := flushLiteral(); err != nil {
						return stats, err
					}
					matched := set.Blocks[sigIndex]
					if err := writeCopy(patch, matched.Index*uint64(set.BlockSize), matched.Length, maxInstr); err != nil {
						return stats, err
					}
					if err := window.writeTo(targetHash); err != nil {
						return stats, err
					}
					if uint64(window.size) > ^uint64(0)-targetSize {
						return stats, errors.New("target size overflows uint64")
					}
					targetSize += uint64(window.size)
					stats.CopiedBytes += uint64(matched.Length)
					window.size = 0
					break
				}
			}
			for window.size > 0 {
				b := window.first()
				if err := appendLiteralByte(b); err != nil {
					return stats, err
				}
				window.drop()
			}
			break
		}
		b := window.first()
		if err := appendLiteralByte(b); err != nil {
			return stats, err
		}
		next, err := bufTarget.ReadByte()
		if err == nil {
			window.roll(next)
			continue
		}
		if err != io.EOF {
			return stats, fmt.Errorf("read target: %w", err)
		}
		window.eof = true
		window.drop()
	}
	if err := flushLiteral(); err != nil {
		return stats, err
	}
	if err := writeAll(patch, []byte{opEnd}); err != nil {
		return stats, err
	}
	var targetDigest [32]byte
	copy(targetDigest[:], targetHash.Sum(nil))
	if err := binary.Write(patch, binary.BigEndian, targetSize); err != nil {
		return stats, err
	}
	if err := writeAll(patch, targetDigest[:]); err != nil {
		return stats, err
	}
	return stats, nil
}

func writePatchHeader(w io.Writer, set *SignatureSet) error {
	if err := writeAll(w, []byte(patchMagic)); err != nil {
		return err
	}
	if err := binary.Write(w, binary.BigEndian, patchVersion); err != nil {
		return err
	}
	if err := binary.Write(w, binary.BigEndian, set.SourceSize); err != nil {
		return err
	}
	if err := writeAll(w, set.SourceDigest[:]); err != nil {
		return err
	}
	return binary.Write(w, binary.BigEndian, set.BlockSize)
}

func writeLiteral(w io.Writer, data []byte) error {
	if len(data) == 0 || uint64(len(data)) > uint64(^uint32(0)) {
		return errors.New("invalid literal instruction length")
	}
	if err := writeAll(w, []byte{opLiteral}); err != nil {
		return err
	}
	if err := binary.Write(w, binary.BigEndian, uint32(len(data))); err != nil {
		return err
	}
	return writeAll(w, data)
}

func writeCopy(w io.Writer, offset uint64, length, maxInstr uint32) error {
	for length > 0 {
		part := length
		if part > maxInstr {
			part = maxInstr
		}
		if err := writeAll(w, []byte{opCopy}); err != nil {
			return err
		}
		if err := binary.Write(w, binary.BigEndian, offset); err != nil {
			return err
		}
		if err := binary.Write(w, binary.BigEndian, part); err != nil {
			return err
		}
		offset += uint64(part)
		length -= part
	}
	return nil
}

func checksumKey(weak, length uint32) uint64 {
	return uint64(weak)<<32 | uint64(length)
}

func findMatch(window *rollingWindow, index map[uint64][]int, blocks []BlockSignature) (int, bool) {
	key := checksumKey(window.weak(), uint32(window.size))
	candidates := index[key]
	if len(candidates) == 0 {
		return 0, false
	}
	for _, candidate := range candidates {
		digest := window.digest()
		if digest == blocks[candidate].Strong {
			return candidate, true
		}
	}
	return 0, false
}

func findPrefixMatch(window *rollingWindow, length uint32, index map[uint64][]int, blocks []BlockSignature) (int, bool) {
	candidates := index[checksumKey(window.prefixWeak(), length)]
	for _, candidate := range candidates {
		if window.digestPrefix(int(length)) == blocks[candidate].Strong {
			return candidate, true
		}
	}
	return 0, false
}

type rollingWindow struct {
	data       []byte
	head       int
	size       int
	a          uint32
	b          uint32
	partialLen uint32
	pa         uint32
	pb         uint32
	eof        bool
}

func newRollingWindow(capacity uint32) *rollingWindow {
	return &rollingWindow{data: make([]byte, int(capacity))}
}

func (w *rollingWindow) fill(r *bufio.Reader) error {
	for w.size < len(w.data) {
		b, err := r.ReadByte()
		if err == io.EOF {
			w.eof = true
			break
		}
		if err != nil {
			return err
		}
		at := (w.head + w.size) % len(w.data)
		w.data[at] = b
		w.size++
	}
	w.recompute()
	return nil
}

func (w *rollingWindow) resetAndFill(r *bufio.Reader) error {
	w.head, w.size, w.a, w.b = 0, 0, 0, 0
	w.pa, w.pb, w.eof = 0, 0, false
	return w.fill(r)
}

func (w *rollingWindow) recompute() {
	w.a, w.b = 0, 0
	w.pa, w.pb = 0, 0
	const mod = uint32(65521)
	for i := 0; i < w.size; i++ {
		w.a += uint32(w.at(i))
		w.b += w.a
		if uint32(i) < w.partialLen {
			w.pa += uint32(w.at(i))
			w.pb += w.pa
			if w.pa >= mod {
				w.pa %= mod
			}
			if w.pb >= mod {
				w.pb %= mod
			}
		}
		if w.a >= mod {
			w.a %= mod
		}
		if w.b >= mod {
			w.b %= mod
		}
	}
}

func (w *rollingWindow) at(i int) byte {
	return w.data[(w.head+i)%len(w.data)]
}

func (w *rollingWindow) first() byte { return w.data[w.head] }

func (w *rollingWindow) weak() uint32 { return w.b<<16 | w.a }

func (w *rollingWindow) prefixWeak() uint32 { return w.pb<<16 | w.pa }

func (w *rollingWindow) roll(next byte) {
	old := w.first()
	w.a, w.b = weakRoll(w.a, w.b, old, next, uint32(w.size))
	if w.partialLen > 0 {
		prefixNext := next
		if int(w.partialLen) < w.size {
			prefixNext = w.at(int(w.partialLen))
		}
		w.pa, w.pb = weakRoll(w.pa, w.pb, old, prefixNext, w.partialLen)
	}
	w.head = (w.head + 1) % len(w.data)
	w.data[(w.head+w.size-1)%len(w.data)] = next
}

func (w *rollingWindow) drop() {
	old := w.first()
	w.a, w.b = weakDrop(w.a, w.b, old, uint32(w.size))
	w.head = (w.head + 1) % len(w.data)
	w.size--
	if w.size == 0 {
		w.head, w.a, w.b = 0, 0, 0
	}
}

func (w *rollingWindow) digest() [32]byte {
	return w.digestPrefix(w.size)
}

func (w *rollingWindow) digestPrefix(length int) [32]byte {
	h := sha256.New()
	firstLen := len(w.data) - w.head
	if firstLen > length {
		firstLen = length
	}
	_, _ = h.Write(w.data[w.head : w.head+firstLen])
	if firstLen < length {
		_, _ = h.Write(w.data[:length-firstLen])
	}
	var sum [32]byte
	copy(sum[:], h.Sum(nil))
	return sum
}

func (w *rollingWindow) writeTo(h hash.Hash) error {
	return w.writePrefixTo(h, w.size)
}

func (w *rollingWindow) writePrefixTo(h hash.Hash, length int) error {
	firstLen := len(w.data) - w.head
	if firstLen > length {
		firstLen = length
	}
	if _, err := h.Write(w.data[w.head : w.head+firstLen]); err != nil {
		return err
	}
	if firstLen < length {
		_, err := h.Write(w.data[:length-firstLen])
		return err
	}
	return nil
}

func (w *rollingWindow) consumeAndFill(count int, r *bufio.Reader) error {
	for i := 0; i < count; i++ {
		w.head = (w.head + 1) % len(w.data)
		w.size--
	}
	if w.size == 0 {
		w.head = 0
	}
	for w.size < len(w.data) {
		b, err := r.ReadByte()
		if err == io.EOF {
			w.eof = true
			break
		}
		if err != nil {
			return err
		}
		at := (w.head + w.size) % len(w.data)
		w.data[at] = b
		w.size++
	}
	w.recompute()
	return nil
}
