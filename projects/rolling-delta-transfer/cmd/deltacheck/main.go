package main

import (
	"bytes"
	"errors"
	"flag"
	"fmt"
	"math/rand"
	"os"
	"path/filepath"

	delta "rolling-delta-transfer"
)

const blockSize = 1024

func main() {
	seed := flag.Int64("seed", 731, "deterministic workload seed")
	cases := flag.Int("cases", 100, "number of generated cases")
	requireEquality := flag.Bool("require-byte-equality", false, "fail unless every applied target exactly matches its input")
	flag.Parse()
	if flag.NArg() != 0 {
		fail("unexpected positional arguments")
	}
	if *cases < 1 {
		fail("--cases must be positive")
	}
	if err := run(*seed, *cases, *requireEquality); err != nil {
		fail("%v", err)
	}
}

func run(seed int64, cases int, requireEquality bool) error {
	rng := rand.New(rand.NewSource(seed))
	temp, err := os.MkdirTemp(".", "deltacheck-")
	if err != nil {
		return fmt.Errorf("create temporary workspace: %w", err)
	}
	defer os.RemoveAll(temp)

	var totalLiteral, totalCopied uint64
	for i := 0; i < cases; i++ {
		kind := i % 4
		base, target := workload(rng, kind)
		signatures, err := delta.GenerateSignatures(bytes.NewReader(base), blockSize)
		if err != nil {
			return fmt.Errorf("case %d generate signatures: %w", i, err)
		}
		var sigBytes bytes.Buffer
		if err := delta.WriteSignatures(&sigBytes, signatures); err != nil {
			return fmt.Errorf("case %d serialize signatures: %w", i, err)
		}
		signatures, err = delta.ReadSignatures(bytes.NewReader(sigBytes.Bytes()), 64<<20)
		if err != nil {
			return fmt.Errorf("case %d read signatures: %w", i, err)
		}

		patchPath := filepath.Join(temp, fmt.Sprintf("case-%03d.patch", i))
		patchFile, err := os.Create(patchPath)
		if err != nil {
			return fmt.Errorf("case %d create patch: %w", i, err)
		}
		stats, encodeErr := delta.EncodeDelta(signatures, bytes.NewReader(target), patchFile, delta.EncodeOptions{
			MaxSignatureMemory:  64 << 20,
			MaxInstructionBytes: 1 << 20,
		})
		closeErr := patchFile.Close()
		if encodeErr != nil {
			return fmt.Errorf("case %d encode patch: %w", i, encodeErr)
		}
		if closeErr != nil {
			return fmt.Errorf("case %d close patch: %w", i, closeErr)
		}
		totalLiteral += stats.LiteralBytes
		totalCopied += stats.CopiedBytes

		basePath := filepath.Join(temp, fmt.Sprintf("case-%03d.base", i))
		if err := os.WriteFile(basePath, base, 0600); err != nil {
			return fmt.Errorf("case %d write base: %w", i, err)
		}
		baseFile, err := os.Open(basePath)
		if err != nil {
			return fmt.Errorf("case %d open base: %w", i, err)
		}
		patchFile, err = os.Open(patchPath)
		if err != nil {
			baseFile.Close()
			return fmt.Errorf("case %d open patch: %w", i, err)
		}
		outputPath := filepath.Join(temp, fmt.Sprintf("case-%03d.out", i))
		applyErr := delta.ApplyPatch(baseFile, patchFile, outputPath, delta.ApplyOptions{MaxOutputBytes: uint64(len(target) + 1)})
		baseCloseErr, patchCloseErr := baseFile.Close(), patchFile.Close()
		if applyErr != nil {
			return fmt.Errorf("case %d apply patch: %w", i, applyErr)
		}
		if baseCloseErr != nil || patchCloseErr != nil {
			return fmt.Errorf("case %d close input: %v %v", i, baseCloseErr, patchCloseErr)
		}
		applied, err := os.ReadFile(outputPath)
		if err != nil {
			return fmt.Errorf("case %d read output: %w", i, err)
		}
		if requireEquality && !bytes.Equal(applied, target) {
			return fmt.Errorf("case %d (%s): applied bytes differ from target", i, workloadName(kind))
		}

		if err := rejectWrongBase(temp, i, base, target, patchPath); err != nil {
			return fmt.Errorf("case %d wrong-base check: %w", i, err)
		}
		if err := rejectCorruptedPatch(temp, i, base, patchPath); err != nil {
			return fmt.Errorf("case %d corrupted-patch check: %w", i, err)
		}
	}
	fmt.Printf("seed=%d cases=%d literal_bytes=%d copied_bytes=%d\n", seed, cases, totalLiteral, totalCopied)
	return nil
}

func rejectWrongBase(temp string, index int, base, target []byte, patchPath string) error {
	wrong := append([]byte(nil), base...)
	wrong[len(wrong)/2] ^= 0x80
	wrongBasePath := filepath.Join(temp, fmt.Sprintf("case-%03d-wrong.base", index))
	if err := os.WriteFile(wrongBasePath, wrong, 0600); err != nil {
		return err
	}
	wrongBase, err := os.Open(wrongBasePath)
	if err != nil {
		return err
	}
	patch, err := os.Open(patchPath)
	if err != nil {
		wrongBase.Close()
		return err
	}
	destination := filepath.Join(temp, fmt.Sprintf("case-%03d-wrong.out", index))
	applyErr := delta.ApplyPatch(wrongBase, patch, destination, delta.ApplyOptions{MaxOutputBytes: uint64(len(target) + 1)})
	wrongBase.Close()
	patch.Close()
	if applyErr == nil {
		return errors.New("patch accepted a base with a different identity")
	}
	return nil
}

func rejectCorruptedPatch(temp string, index int, base []byte, patchPath string) error {
	patch, err := os.ReadFile(patchPath)
	if err != nil {
		return err
	}
	if len(patch) == 0 {
		return errors.New("encoder produced an empty patch")
	}
	patch[len(patch)/2] ^= 0x01
	corruptPath := filepath.Join(temp, fmt.Sprintf("case-%03d-corrupt.patch", index))
	if err := os.WriteFile(corruptPath, patch, 0600); err != nil {
		return err
	}
	basePath := filepath.Join(temp, fmt.Sprintf("case-%03d.base", index))
	baseFile, err := os.Open(basePath)
	if err != nil {
		return err
	}
	patchFile, err := os.Open(corruptPath)
	if err != nil {
		baseFile.Close()
		return err
	}
	destination := filepath.Join(temp, fmt.Sprintf("case-%03d-corrupt.out", index))
	applyErr := delta.ApplyPatch(baseFile, patchFile, destination, delta.ApplyOptions{MaxOutputBytes: uint64(len(base)*2 + 4096)})
	baseFile.Close()
	patchFile.Close()
	if applyErr == nil {
		return errors.New("corrupted patch was accepted")
	}
	return nil
}

func workload(rng *rand.Rand, kind int) ([]byte, []byte) {
	size := 16*blockSize + rng.Intn(17*blockSize)
	base := make([]byte, size)
	_, _ = rng.Read(base)
	switch kind {
	case 0: // Insertion at an unaligned point forces subsequent block matches to shift.
		at := blockSize + rng.Intn(len(base)-2*blockSize)
		insert := make([]byte, 113+rng.Intn(blockSize))
		_, _ = rng.Read(insert)
		return base, join(base[:at], insert, base[at:])
	case 1: // Deletion likewise shifts all following source blocks.
		at := blockSize + rng.Intn(len(base)-3*blockSize)
		end := at + 173 + rng.Intn(blockSize)
		return base, join(base[:at], base[end:])
	case 2: // Rotate by a non-block offset to exercise rolling window matching.
		shift := blockSize/2 + rng.Intn(blockSize)
		return base, join(base[shift:], base[:shift])
	default: // Independent random bytes model a high-entropy target with little reuse.
		target := make([]byte, size)
		_, _ = rng.Read(target)
		return base, target
	}
}

func join(parts ...[]byte) []byte {
	total := 0
	for _, part := range parts {
		total += len(part)
	}
	result := make([]byte, 0, total)
	for _, part := range parts {
		result = append(result, part...)
	}
	return result
}

func workloadName(kind int) string {
	return [...]string{"insertion", "deletion", "shifted-block", "high-entropy"}[kind]
}

func fail(format string, args ...any) {
	fmt.Fprintf(os.Stderr, "deltacheck: "+format+"\n", args...)
	os.Exit(2)
}
