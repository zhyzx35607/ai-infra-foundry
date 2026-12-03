package delta

import (
	"bufio"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	"hash"
	"io"
	"math"
	"os"
	"path/filepath"
)

// ApplyOptions limits total output size. A zero MaxOutputBytes means unlimited.
type ApplyOptions struct {
	MaxOutputBytes uint64
}

// ApplyPatch validates the base identity and patch stream, writes to a
// same-directory temporary file, and replaces destination only after the
// target length and SHA-256 digest match the patch footer.
func ApplyPatch(base io.Reader, patch io.Reader, destination string, opts ApplyOptions) (retErr error) {
	if base == nil || patch == nil {
		return errors.New("nil base reader or patch reader")
	}
	if destination == "" {
		return errors.New("empty destination path")
	}
	patchReader := bufio.NewReader(patch)
	var magic [8]byte
	if _, err := io.ReadFull(patchReader, magic[:]); err != nil {
		return fmt.Errorf("read patch header: %w", err)
	}
	if string(magic[:]) != patchMagic {
		return errors.New("invalid patch magic")
	}
	var version uint16
	var sourceSize uint64
	var sourceDigest [32]byte
	var blockSize uint32
	if err := binary.Read(patchReader, binary.BigEndian, &version); err != nil {
		return fmt.Errorf("read patch version: %w", err)
	}
	if version != patchVersion {
		return fmt.Errorf("unsupported patch version %d", version)
	}
	if err := binary.Read(patchReader, binary.BigEndian, &sourceSize); err != nil {
		return fmt.Errorf("read patch source length: %w", err)
	}
	if _, err := io.ReadFull(patchReader, sourceDigest[:]); err != nil {
		return fmt.Errorf("read patch source digest: %w", err)
	}
	if err := binary.Read(patchReader, binary.BigEndian, &blockSize); err != nil {
		return fmt.Errorf("read patch block size: %w", err)
	}
	if blockSize == 0 || blockSize > maxSupportedBlock {
		return fmt.Errorf("invalid patch block size %d", blockSize)
	}
	destination = filepath.Clean(destination)
	dir := filepath.Dir(destination)
	baseTmp, err := os.CreateTemp(dir, ".deltax-base-*")
	if err != nil {
		return fmt.Errorf("create base staging file: %w", err)
	}
	baseName := baseTmp.Name()
	defer func() {
		_ = baseTmp.Close()
		_ = os.Remove(baseName)
	}()
	baseHash := sha256.New()
	actualBaseSize, err := io.Copy(io.MultiWriter(baseTmp, baseHash), base)
	if err != nil {
		return fmt.Errorf("stage base: %w", err)
	}
	if uint64(actualBaseSize) != sourceSize {
		return fmt.Errorf("wrong base length: patch expects %d bytes, got %d", sourceSize, actualBaseSize)
	}
	if !equalDigest(baseHash, sourceDigest) {
		return errors.New("wrong base digest")
	}
	if err := baseTmp.Sync(); err != nil {
		return fmt.Errorf("sync staged base: %w", err)
	}
	outputTmp, err := os.CreateTemp(dir, ".deltax-output-*")
	if err != nil {
		return fmt.Errorf("create output staging file: %w", err)
	}
	outputName := outputTmp.Name()
	committed := false
	defer func() {
		if !committed {
			_ = outputTmp.Close()
			_ = os.Remove(outputName)
		}
	}()
	outputHash := sha256.New()
	var outputSize uint64
	buffer := make([]byte, 32<<10)
	writeTarget := func(data []byte) error {
		if uint64(len(data)) > ^uint64(0)-outputSize {
			return errors.New("output size overflows uint64")
		}
		newSize := outputSize + uint64(len(data))
		if opts.MaxOutputBytes > 0 && newSize > opts.MaxOutputBytes {
			return fmt.Errorf("output exceeds configured limit of %d bytes", opts.MaxOutputBytes)
		}
		if err := writeAll(outputTmp, data); err != nil {
			return err
		}
		_, _ = outputHash.Write(data)
		outputSize = newSize
		return nil
	}
	for {
		opcode, err := patchReader.ReadByte()
		if err != nil {
			return fmt.Errorf("read patch instruction: %w", err)
		}
		switch opcode {
		case opLiteral:
			var length uint32
			if err := binary.Read(patchReader, binary.BigEndian, &length); err != nil {
				return fmt.Errorf("read literal length: %w", err)
			}
			if length == 0 || length > maxSupportedBlock {
				return fmt.Errorf("invalid literal length %d", length)
			}
			if opts.MaxOutputBytes > 0 && uint64(length) > opts.MaxOutputBytes-outputSize {
				return fmt.Errorf("output exceeds configured limit of %d bytes", opts.MaxOutputBytes)
			}
			remaining := uint64(length)
			for remaining > 0 {
				chunk := uint64(len(buffer))
				if remaining < chunk {
					chunk = remaining
				}
				if _, err := io.ReadFull(patchReader, buffer[:int(chunk)]); err != nil {
					return fmt.Errorf("read literal data: %w", err)
				}
				if err := writeTarget(buffer[:int(chunk)]); err != nil {
					return err
				}
				remaining -= chunk
			}
		case opCopy:
			var offset uint64
			var length uint32
			if err := binary.Read(patchReader, binary.BigEndian, &offset); err != nil {
				return fmt.Errorf("read copy offset: %w", err)
			}
			if err := binary.Read(patchReader, binary.BigEndian, &length); err != nil {
				return fmt.Errorf("read copy length: %w", err)
			}
			if length == 0 || length > maxSupportedBlock {
				return fmt.Errorf("invalid copy length %d", length)
			}
			if offset > sourceSize || uint64(length) > sourceSize-offset {
				return fmt.Errorf("copy range [%d,%d) exceeds source length %d", offset, offset+uint64(length), sourceSize)
			}
			if uint64(length) > ^uint64(0)-outputSize {
				return errors.New("output size overflows uint64")
			}
			if opts.MaxOutputBytes > 0 && uint64(length) > opts.MaxOutputBytes-outputSize {
				return fmt.Errorf("output exceeds configured limit of %d bytes", opts.MaxOutputBytes)
			}
			if err := copyRange(outputTmp, outputHash, baseTmp, offset, uint64(length), buffer); err != nil {
				return err
			}
			outputSize += uint64(length)
		case opEnd:
			var expectedSize uint64
			var expectedDigest [32]byte
			if err := binary.Read(patchReader, binary.BigEndian, &expectedSize); err != nil {
				return fmt.Errorf("read target length: %w", err)
			}
			if _, err := io.ReadFull(patchReader, expectedDigest[:]); err != nil {
				return fmt.Errorf("read target digest: %w", err)
			}
			if err := ensureEOF(patchReader); err != nil {
				return fmt.Errorf("trailing patch data: %w", err)
			}
			if expectedSize != outputSize {
				return fmt.Errorf("target length mismatch: patch says %d bytes, instructions produced %d", expectedSize, outputSize)
			}
			if opts.MaxOutputBytes > 0 && expectedSize > opts.MaxOutputBytes {
				return fmt.Errorf("output exceeds configured limit of %d bytes", opts.MaxOutputBytes)
			}
			if !equalDigest(outputHash, expectedDigest) {
				return errors.New("target digest mismatch")
			}
			if err := outputTmp.Sync(); err != nil {
				return fmt.Errorf("sync target: %w", err)
			}
			if err := outputTmp.Close(); err != nil {
				return fmt.Errorf("close target: %w", err)
			}
			if err := os.Rename(outputName, destination); err != nil {
				return fmt.Errorf("replace destination: %w", err)
			}
			committed = true
			return nil
		default:
			return fmt.Errorf("invalid patch opcode %d", opcode)
		}
	}
}

func copyRange(dst *os.File, h hash.Hash, src *os.File, offset, length uint64, buffer []byte) error {
	if offset > math.MaxInt64 || length > uint64(math.MaxInt64)-offset {
		return errors.New("copy range exceeds file offset limits")
	}
	for length > 0 {
		chunk := uint64(len(buffer))
		if length < chunk {
			chunk = length
		}
		n, err := src.ReadAt(buffer[:int(chunk)], int64(offset))
		if err != nil && err != io.EOF {
			return fmt.Errorf("read copy range: %w", err)
		}
		if n != int(chunk) {
			return io.ErrUnexpectedEOF
		}
		if err := writeAll(dst, buffer[:n]); err != nil {
			return err
		}
		_, _ = h.Write(buffer[:n])
		offset += uint64(n)
		length -= uint64(n)
	}
	return nil
}

func equalDigest(h hash.Hash, expected [32]byte) bool {
	actual := h.Sum(nil)
	if len(actual) != len(expected) {
		return false
	}
	var different byte
	for i := range actual {
		different |= actual[i] ^ expected[i]
	}
	return different == 0
}

func ensureEOF(r io.Reader) error {
	var one [1]byte
	noProgress := 0
	for {
		n, err := r.Read(one[:])
		if n > 0 {
			return errors.New("unexpected trailing bytes")
		}
		if err == io.EOF {
			return nil
		}
		if err != nil {
			return err
		}
		noProgress++
		if noProgress >= 100 {
			return io.ErrNoProgress
		}
	}
}
