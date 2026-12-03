package delta

import (
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
)

const (
	signatureMagic    = "RDSIG001"
	signatureVersion  = uint16(1)
	maxSupportedBlock = uint32(64 << 20)
)

var ErrSignatureMemory = errors.New("signature memory limit exceeded")

// BlockSignature identifies a source block. Weak is an Adler-style rolling
// checksum; Strong confirms a candidate with SHA-256.
type BlockSignature struct {
	Index  uint64
	Length uint32
	Weak   uint32
	Strong [32]byte
}

// SignatureSet describes the exact base file from which Blocks were made.
type SignatureSet struct {
	BlockSize    uint32
	SourceSize   uint64
	SourceDigest [32]byte
	Blocks       []BlockSignature
}

// SignatureMemoryEstimate is a conservative retained-memory estimate for a
// signature slice and its weak-checksum lookup index. It reserves 128 bytes
// per signature plus 4 KiB of map and slice overhead.
func SignatureMemoryEstimate(blockCount uint64) uint64 {
	const overhead = uint64(4096)
	if blockCount > (^uint64(0)-overhead)/128 {
		return ^uint64(0)
	}
	return overhead + blockCount*128
}

// GenerateSignatures reads source in fixed-size blocks, including a shorter
// final block, and records the whole-file SHA-256 identity.
func GenerateSignatures(source io.Reader, blockSize uint32) (*SignatureSet, error) {
	if source == nil {
		return nil, errors.New("nil source reader")
	}
	if blockSize == 0 || blockSize > maxSupportedBlock {
		return nil, fmt.Errorf("block size must be between 1 and %d", maxSupportedBlock)
	}
	set := &SignatureSet{BlockSize: blockSize}
	wholeHash := sha256.New()
	buf := make([]byte, int(blockSize))
	for {
		n, err := io.ReadFull(source, buf)
		if n > 0 {
			block := buf[:n]
			if uint64(n) > ^uint64(0)-set.SourceSize {
				return nil, errors.New("source size overflows uint64")
			}
			_, _ = wholeHash.Write(block)
			set.Blocks = append(set.Blocks, BlockSignature{
				Index: uint64(len(set.Blocks)), Length: uint32(n),
				Weak: weakChecksum(block), Strong: sha256.Sum256(block),
			})
			set.SourceSize += uint64(n)
		}
		if err == io.EOF || err == io.ErrUnexpectedEOF {
			break
		}
		if err != nil {
			return nil, fmt.Errorf("read source: %w", err)
		}
	}
	copy(set.SourceDigest[:], wholeHash.Sum(nil))
	return set, nil
}

// WriteSignatures writes the versioned, deterministic signature file format.
func WriteSignatures(w io.Writer, set *SignatureSet) error {
	if w == nil {
		return errors.New("nil signature writer")
	}
	if err := validateSignatureSet(set); err != nil {
		return err
	}
	if err := writeAll(w, []byte(signatureMagic)); err != nil {
		return err
	}
	if err := binary.Write(w, binary.BigEndian, signatureVersion); err != nil {
		return err
	}
	if err := binary.Write(w, binary.BigEndian, set.BlockSize); err != nil {
		return err
	}
	if err := binary.Write(w, binary.BigEndian, set.SourceSize); err != nil {
		return err
	}
	if err := writeAll(w, set.SourceDigest[:]); err != nil {
		return err
	}
	if err := binary.Write(w, binary.BigEndian, uint64(len(set.Blocks))); err != nil {
		return err
	}
	for _, sig := range set.Blocks {
		if err := binary.Write(w, binary.BigEndian, sig.Index); err != nil {
			return err
		}
		if err := binary.Write(w, binary.BigEndian, sig.Length); err != nil {
			return err
		}
		if err := binary.Write(w, binary.BigEndian, sig.Weak); err != nil {
			return err
		}
		if err := writeAll(w, sig.Strong[:]); err != nil {
			return err
		}
	}
	return nil
}

// ReadSignatures parses a signature file. If maxBytes is nonzero, it bounds
// the conservative estimated retained memory, not merely the encoded length.
func ReadSignatures(r io.Reader, maxBytes uint64) (*SignatureSet, error) {
	if r == nil {
		return nil, errors.New("nil signature reader")
	}
	var magic [8]byte
	if _, err := io.ReadFull(r, magic[:]); err != nil {
		return nil, fmt.Errorf("read signature header: %w", err)
	}
	if string(magic[:]) != signatureMagic {
		return nil, errors.New("invalid signature magic")
	}
	var version uint16
	var blockSize uint32
	var sourceSize uint64
	var count uint64
	var digest [32]byte
	for _, field := range []any{&version, &blockSize, &sourceSize} {
		if err := binary.Read(r, binary.BigEndian, field); err != nil {
			return nil, fmt.Errorf("read signature header: %w", err)
		}
	}
	if version != signatureVersion {
		return nil, fmt.Errorf("unsupported signature version %d", version)
	}
	if blockSize == 0 || blockSize > maxSupportedBlock {
		return nil, fmt.Errorf("invalid signature block size %d", blockSize)
	}
	if _, err := io.ReadFull(r, digest[:]); err != nil {
		return nil, fmt.Errorf("read signature digest: %w", err)
	}
	if err := binary.Read(r, binary.BigEndian, &count); err != nil {
		return nil, fmt.Errorf("read signature count: %w", err)
	}
	expected := sourceSize / uint64(blockSize)
	if sourceSize%uint64(blockSize) != 0 {
		expected++
	}
	if count != expected {
		return nil, fmt.Errorf("signature count %d does not match source length (expected %d)", count, expected)
	}
	if count > uint64(int(^uint(0)>>1))/64 {
		return nil, errors.New("signature count is too large")
	}
	if maxBytes > 0 && SignatureMemoryEstimate(count) > maxBytes {
		return nil, fmt.Errorf("need about %d bytes for signatures, limit is %d: %w", SignatureMemoryEstimate(count), maxBytes, ErrSignatureMemory)
	}
	set := &SignatureSet{BlockSize: blockSize, SourceSize: sourceSize, SourceDigest: digest, Blocks: make([]BlockSignature, int(count))}
	for i := range set.Blocks {
		sig := &set.Blocks[i]
		if err := binary.Read(r, binary.BigEndian, &sig.Index); err != nil {
			return nil, fmt.Errorf("read signature %d: %w", i, err)
		}
		if err := binary.Read(r, binary.BigEndian, &sig.Length); err != nil {
			return nil, fmt.Errorf("read signature %d: %w", i, err)
		}
		if err := binary.Read(r, binary.BigEndian, &sig.Weak); err != nil {
			return nil, fmt.Errorf("read signature %d: %w", i, err)
		}
		if _, err := io.ReadFull(r, sig.Strong[:]); err != nil {
			return nil, fmt.Errorf("read signature %d: %w", i, err)
		}
	}
	if err := ensureEOF(r); err != nil {
		return nil, fmt.Errorf("trailing signature data: %w", err)
	}
	if err := validateSignatureSet(set); err != nil {
		return nil, err
	}
	return set, nil
}

func validateSignatureSet(set *SignatureSet) error {
	if set == nil {
		return errors.New("nil signature set")
	}
	if set.BlockSize == 0 || set.BlockSize > maxSupportedBlock {
		return fmt.Errorf("invalid block size %d", set.BlockSize)
	}
	expected := set.SourceSize / uint64(set.BlockSize)
	if set.SourceSize%uint64(set.BlockSize) != 0 {
		expected++
	}
	if uint64(len(set.Blocks)) != expected {
		return fmt.Errorf("signature count %d does not match source length (expected %d)", len(set.Blocks), expected)
	}
	for i, sig := range set.Blocks {
		want := set.BlockSize
		if i == len(set.Blocks)-1 && set.SourceSize%uint64(set.BlockSize) != 0 {
			want = uint32(set.SourceSize % uint64(set.BlockSize))
		}
		if sig.Index != uint64(i) || sig.Length != want {
			return fmt.Errorf("invalid signature %d: index or length mismatch", i)
		}
	}
	return nil
}

func weakChecksum(data []byte) uint32 {
	const mod = uint32(65521)
	var a, b uint32
	for _, c := range data {
		a += uint32(c)
		b += a
		if a >= mod {
			a %= mod
		}
		if b >= mod {
			b %= mod
		}
	}
	return b<<16 | a
}

func weakRoll(a, b uint32, old, next byte, length uint32) (uint32, uint32) {
	const mod = int64(65521)
	newA := (int64(a) - int64(old) + int64(next)) % mod
	if newA < 0 {
		newA += mod
	}
	newB := (int64(b) - int64(length)*int64(old) + newA) % mod
	if newB < 0 {
		newB += mod
	}
	return uint32(newA), uint32(newB)
}

// weakDrop updates the weighted checksum when the window's leading byte is
// removed at EOF, where no replacement byte is appended.
func weakDrop(a, b uint32, old byte, length uint32) (uint32, uint32) {
	const mod = int64(65521)
	newA := (int64(a) - int64(old)) % mod
	if newA < 0 {
		newA += mod
	}
	newB := (int64(b) - int64(length)*int64(old)) % mod
	if newB < 0 {
		newB += mod
	}
	return uint32(newA), uint32(newB)
}

func writeAll(w io.Writer, p []byte) error {
	for len(p) > 0 {
		n, err := w.Write(p)
		if n > 0 {
			p = p[n:]
		}
		if err != nil {
			return err
		}
		if n == 0 {
			return io.ErrShortWrite
		}
	}
	return nil
}
